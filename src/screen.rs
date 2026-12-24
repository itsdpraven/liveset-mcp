//! Live's own menus, windows and buttons, by name.
//!
//! Live does not let scripts save, export, freeze or consolidate. But everything on its screen has a
//! name for screen readers, and its menu bar is a real Windows menu. Both can be used while Live stays
//! in the background. For the rest, like context menus, selections and the windows of plug-ins, Live's windows
//! get the messages a mouse and a keyboard would cause. The person's own mouse and keyboard are never touched.

use crate::places::Which;
use anyhow::{Context, Result, anyhow, bail};
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    GetDIBits, ReleaseDC, ScreenToClient, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Controls::{EM_REPLACESEL, EM_SETSEL};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, PWSTR};

const LIVE: &str = "Ableton Live Window Class";
/// Pictures are not wider than this, and places are counted in the pixels of the picture.
const WIDEST: u32 = 1568;
/// More than this on one screen is a mistake in the question, not an answer.
const MOST: usize = 20_000;

pub struct Screen {
    pub process: u32,
    main: HWND,
    ui: IUIAutomation2,
}

#[derive(Debug, Clone)]
pub struct Window {
    handle: HWND,
    pub title: String,
    pub main: bool,
    pub width: i32,
    pub height: i32,
    left: i32,
    top: i32,
}

/// Somewhere on the whole screen, in its own pixels.
pub type Spot = (i32, i32);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Click {
    Left,
    Right,
    Double,
}

#[derive(Debug, Clone)]
pub struct Command {
    /// "Edit > Record Quantization > No Quantization"
    pub path: String,
    pub keys: String,
    pub enabled: bool,
    pub checked: bool,
    id: u32,
}

#[derive(Clone)]
pub struct Item {
    pub depth: usize,
    pub kind: &'static str,
    pub name: String,
    pub id: String,
    pub value: String,
    pub enabled: bool,
    pub on: Option<bool>,
    pub selected: bool,
    pub open: Option<bool>,
    /// Left, top, right and bottom on the whole screen.
    place: (i32, i32, i32, i32),
    /// Scrolled or folded away.
    pub hidden: bool,
    element: IUIAutomationElement,
}

unsafe extern "system" fn collect(h: HWND, to: LPARAM) -> BOOL {
    // SAFETY: `to` is the Vec that `all_windows` passes and that outlives the call to EnumWindows.
    unsafe { (*(to.0 as *mut Vec<HWND>)).push(h) };
    BOOL(1)
}

fn all_windows() -> Vec<HWND> {
    let mut all: Vec<HWND> = vec![];
    // SAFETY: `collect` only runs during this call.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM(&raw mut all as isize)) };
    all.retain(|h| unsafe { IsWindowVisible(*h) }.as_bool());
    all
}

/// The field for the name in Windows' dialogs for saving and for opening a file.
pub const NAME_FIELDS: [i32; 2] = [1001, 1148];

impl Window {
    pub fn is(&self, other: &Window) -> bool {
        self.handle == other.handle
    }

    pub fn asks_for_file(&self) -> bool {
        class(self.handle) == "#32770" && NAME_FIELDS.iter().any(|n| inner(self.handle, "Edit", *n).is_some())
    }
}

/// A control inside a standard Windows dialog, by its class and number.
fn inner(dialog: HWND, kind: &str, number: i32) -> Option<HWND> {
    let mut all: Vec<HWND> = vec![];
    // SAFETY: `collect` only runs during this call.
    let _ = unsafe { EnumChildWindows(Some(dialog), Some(collect), LPARAM(&raw mut all as isize)) };
    // SAFETY: plain queries.
    all.into_iter()
        .find(|h| class(*h) == kind && unsafe { GetDlgCtrlID(*h) == number && IsWindowVisible(*h).as_bool() })
}

fn owner(h: HWND) -> u32 {
    let mut process = 0;
    // SAFETY: plain query with a valid out pointer.
    unsafe { GetWindowThreadProcessId(h, Some(&raw mut process)) };
    process
}

fn words(read: impl Fn(&mut [u16]) -> i32) -> String {
    let mut b = [0u16; 512];
    let n = read(&mut b).clamp(0, 512) as usize;
    String::from_utf16_lossy(&b[..n])
}

fn title(h: HWND) -> String {
    // SAFETY: the buffer carries its own length.
    words(|b| unsafe { GetWindowTextW(h, b) })
}

fn class(h: HWND) -> String {
    // SAFETY: the buffer carries its own length.
    words(|b| unsafe { GetClassNameW(h, b) })
}

/// Left, top, width and height.
fn size(h: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT::default();
    // SAFETY: plain query with a valid out pointer.
    unsafe { GetWindowRect(h, &raw mut r) }.ok()?;
    Some((r.left, r.top, r.right - r.left, r.bottom - r.top))
}

fn enabled(h: HWND) -> bool {
    // SAFETY: plain query.
    unsafe { IsWindowEnabled(h) }.as_bool()
}

fn has_menu(h: HWND) -> bool {
    // SAFETY: plain query.
    !unsafe { GetMenu(h) }.is_invalid()
}

impl Screen {
    /// `process` says which Live, when the script inside Live is reachable. Otherwise there must be only one.
    pub fn open(process: Option<u32>) -> Result<Self> {
        // Sizes and pictures in real pixels, also on enlarged screens. Fails harmlessly the second time.
        // SAFETY: only changes how this process sees window sizes.
        let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let all: Vec<HWND> = all_windows().into_iter().filter(|h| class(*h) == LIVE).collect();
        let mut lives: Vec<u32> = all.iter().map(|h| owner(*h)).collect();
        lives.sort_unstable();
        lives.dedup();
        let process = match (process.filter(|p| lives.contains(p)), &lives[..]) {
            (Some(p), _) => p,
            (None, [one]) => *one,
            (None, []) => bail!("there is no window of Ableton Live on this screen"),
            _ => bail!("more than one Live is open; close one, or choose LivesetMCP as a Control Surface in the one to use"),
        };
        // While Live starts there is no window with a menu yet, only a picture and maybe a question.
        let area = |h: &HWND| size(*h).map_or(0, |(_, _, w, h)| w * h);
        let main = all
            .into_iter()
            .filter(|h| owner(*h) == process)
            .max_by_key(|h| (has_menu(*h), !title(*h).is_empty(), area(h)))
            .context("Live has no window")?;
        // SAFETY: COM is started on this thread before it is used; starting it twice does no harm.
        let ui = unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let ui: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).context("Windows' accessibility service is not available")?;
            // Otherwise every press first tries to bring Live to the front: that takes the focus away from what the
            // person is doing, and two seconds.
            ui.SetAutoSetFocus(false)?;
            ui
        };
        Ok(Self { process, main, ui })
    }

    /// The main window first, then dialogs and floating windows, the newest first.
    pub fn windows(&self) -> Vec<Window> {
        let mut all: Vec<Window> = all_windows()
            .into_iter()
            .filter(|h| owner(*h) == self.process)
            .filter_map(|h| {
                let (left, top, width, height) = size(h)?;
                (width > 20 && height > 20).then(|| Window {
                    handle: h,
                    title: title(h),
                    main: h == self.main,
                    width,
                    height,
                    left,
                    top,
                })
            })
            .collect();
        all.sort_by_key(|w| !w.main);
        all
    }

    /// The dialog, question or open menu that has to be dealt with before anything else. The window of a plug-in is
    /// none: Live switches its main window off while a dialog is open, and only then.
    pub fn dialog(&self) -> Option<Window> {
        let off = !enabled(self.main);
        // Live's second window has a menu bar of its own; dialogs and menus have none.
        let extra: Vec<Window> = self.windows().into_iter().filter(|w| !w.main && !has_menu(w.handle)).collect();
        let own = |w: &&Window| [LIVE, "#32770"].contains(&class(w.handle).as_str());
        if off {
            // One dialog can open another; the first is switched off too then.
            let waiting = extra.iter().filter(own).find(|w| enabled(w.handle));
            return waiting.or_else(|| extra.iter().find(own)).cloned();
        }
        // Menus that open inside the window have no title.
        extra.into_iter().find(|w| class(w.handle) == LIVE && w.title.is_empty())
    }

    pub fn window(&self, which: Option<&Which>) -> Result<Window> {
        let mut all = self.windows();
        let names: Vec<String> = all.iter().map(|w| w.title.clone()).collect();
        let i = match which {
            None => 0,
            Some(w) => w.find("window", &names)?,
        };
        if all.is_empty() {
            bail!("Live's window is gone");
        }
        Ok(all.swap_remove(i))
    }

    /// Waits until Live's window answers again.
    pub fn settle(&self, most: Duration) -> bool {
        let start = Instant::now();
        loop {
            // SAFETY: WM_NULL does nothing but tell whether the window reads its messages.
            let fine = unsafe { SendMessageTimeoutW(self.main, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 500, None) };
            if fine.0 != 0 {
                return true;
            }
            if start.elapsed() > most {
                return false;
            }
            sleep(Duration::from_millis(100));
        }
    }

    /// For selecting things: that only counts for Live when the focus inside its window goes along. It takes two
    /// seconds, because Windows also tries to bring the window to the front, which it does not allow us.
    pub fn with_focus<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        // SAFETY: only a setting of our own automation client.
        unsafe { self.ui.SetAutoSetFocus(true) }?;
        let done = work();
        // SAFETY: as above.
        unsafe { self.ui.SetAutoSetFocus(false) }?;
        done
    }

    /// The text and the buttons of a box with a question.
    pub fn notice(&self) -> Option<String> {
        self.dialog().iter().find_map(|w| {
            let items = self
                .items(w)
                .ok()
                .filter(|i| is_question(i) && i.iter().all(|i| i.kind != "progress"))?;
            let of = |kind: &str| {
                items
                    .iter()
                    .filter(|i| i.kind == kind && i.name != "Close" && !i.name.is_empty())
                    .map(|i| format!("{:?}", i.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            Some(format!("{} (buttons: {})", of("text"), of("button")))
        })
    }

    /// Every command of the menu bar. Live fills in what is possible at the moment when a menu opens, so each
    /// menu is told that it opens. The numbers change whenever Live rebuilds its menu: never keep them.
    pub fn commands(&self) -> Result<Vec<Command>> {
        if !self.settle(Duration::from_secs(5)) {
            bail!("Live is busy");
        }
        let mut out = vec![];
        // SAFETY: plain query.
        let bar = unsafe { GetMenu(self.main) };
        self.menu(bar, "", 0, &mut out);
        if out.is_empty() {
            bail!("Live's menu could not be read");
        }
        Ok(out)
    }

    fn menu(&self, menu: HMENU, before: &str, depth: usize, out: &mut Vec<Command>) {
        // SAFETY: menus are shared between programs, and a wrong handle only gives an error.
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        for i in 0..u32::try_from(count).unwrap_or(0) {
            let mut text = [0u16; 512];
            let mut info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_STRING | MIIM_STATE | MIIM_ID | MIIM_SUBMENU | MIIM_FTYPE,
                dwTypeData: PWSTR(text.as_mut_ptr()),
                cch: text.len() as u32,
                ..Default::default()
            };
            // SAFETY: the structure says how long its text buffer is.
            if unsafe { GetMenuItemInfoW(menu, i, true, &raw mut info) }.is_err() || info.fType.contains(MFT_SEPARATOR) {
                continue;
            }
            let label = String::from_utf16_lossy(&text[..(info.cch as usize).min(text.len())]);
            let (name, keys) = label.split_once('\t').unwrap_or((&label, ""));
            let path = format!("{before}{}", name.replace('&', "").trim());
            if !info.hSubMenu.is_invalid() {
                if depth < 4 {
                    // SAFETY: tells Live's window that this menu is about to open, with a time limit.
                    unsafe {
                        SendMessageTimeoutW(
                            self.main,
                            WM_INITMENUPOPUP,
                            WPARAM(info.hSubMenu.0 as usize),
                            LPARAM(i as isize),
                            SMTO_ABORTIFHUNG,
                            2000,
                            None,
                        )
                    };
                    self.menu(info.hSubMenu, &format!("{path} > "), depth + 1, out);
                }
            } else if !name.trim().is_empty() {
                out.push(Command {
                    path,
                    keys: keys.trim().to_owned(),
                    enabled: (info.fState.0 & MFS_DISABLED.0) == 0,
                    checked: (info.fState.0 & MFS_CHECKED.0) != 0,
                    id: info.wID,
                });
            }
        }
    }

    /// Chooses a menu command, looked up at this very moment.
    pub fn choose(&self, wanted: &str) -> Result<Command> {
        let all = self.commands()?;
        self.run(pick(&all, wanted)?)
    }

    /// By its shortcut, which is the same in every language Live speaks.
    pub fn choose_keys(&self, keys: &str) -> Result<Command> {
        let all = self.commands()?;
        self.run(
            all.iter()
                .find(|c| c.keys == keys)
                .with_context(|| format!("Live's menus have no command with {keys}"))?,
        )
    }

    /// The command right below the one with this shortcut.
    pub fn choose_below(&self, keys: &str) -> Result<Command> {
        let all = self.commands()?;
        let i = all
            .iter()
            .position(|c| c.keys == keys)
            .with_context(|| format!("Live's menus have no command with {keys}"))?;
        self.run(all.get(i + 1).context("that is the last command")?)
    }

    fn run(&self, c: &Command) -> Result<Command> {
        if !c.enabled {
            bail!("{:?} is grey right now: it needs something else to be selected or open", c.path);
        }
        // SAFETY: the number was read from the menu a moment ago; Live handles it like a click.
        unsafe { PostMessageW(Some(self.main), WM_COMMAND, WPARAM(c.id as usize), LPARAM(0)) }.context("Live did not take the command")?;
        Ok(c.clone())
    }

    /// Fills in Windows' own dialog for choosing a file. Its parts have the same numbers in every language.
    pub fn name_file(&self, file: &Path) -> Result<()> {
        let start = Instant::now();
        let dialog = loop {
            if let Some(w) = self.windows().into_iter().find(Window::asks_for_file) {
                break w;
            }
            if start.elapsed() > Duration::from_secs(10) {
                bail!("Live did not ask for a file");
            }
            sleep(Duration::from_millis(100));
        };
        sleep(Duration::from_millis(300));
        let button = inner(dialog.handle, "Button", 1).context("the file dialog looks different from what was expected")?;
        self.type_name(&dialog, &file.to_string_lossy())?;
        // SAFETY: a click for exactly this button.
        unsafe { PostMessageW(Some(button), BM_CLICK, WPARAM(0), LPARAM(0)) }?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            // SAFETY: plain query.
            if !unsafe { IsWindow(Some(dialog.handle)) }.as_bool() {
                return Ok(());
            }
            sleep(Duration::from_millis(100));
        }
        bail!("the file dialog is still open; look at it with `screen`")
    }

    /// Types into the name field of a file dialog.
    pub fn type_name(&self, dialog: &Window, name: &str) -> Result<()> {
        // One number when saving, another when opening.
        let field = NAME_FIELDS.iter().find_map(|n| inner(dialog.handle, "Edit", *n));
        let field = field.context("the file dialog has no field for the name")?;
        let wanted = name.replace('/', "\\");
        let typed: Vec<u16> = wanted.encode_utf16().chain([0]).collect();
        let mut back = [0u16; 1024];
        // SAFETY: standard messages of Windows' text fields; both buffers outlive the calls.
        let n = unsafe {
            // Select everything and type over it. Text that is only set goes unnoticed, and Live would
            // save under its own suggestion, wherever the dialog happens to be.
            SendMessageW(field, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
            SendMessageW(field, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(typed.as_ptr() as isize)));
            SendMessageW(
                field,
                WM_GETTEXT,
                Some(WPARAM(back.len())),
                Some(LPARAM(back.as_mut_ptr() as isize)),
            )
        };
        if String::from_utf16_lossy(&back[..(n.0.max(0) as usize).min(back.len())]) != wanted {
            bail!("the file dialog did not take the name");
        }
        Ok(())
    }

    /// Whether the open set has changes that are not saved: Live marks them with a star in the title.
    pub fn unsaved(&self) -> bool {
        self.windows().iter().any(|w| w.main && w.title.contains("* - "))
    }

    /// Presses a button of a question box. There, Live only moves the focus to the button when it is asked to
    /// press it; Enter does the rest. The key goes to that window alone, not to whatever is in front.
    pub fn answer(&self, window: &Window, button: &Item) -> Result<()> {
        self.with_focus(|| button.press())?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_millis(600) {
            // SAFETY: plain query.
            if !unsafe { IsWindow(Some(window.handle)) }.as_bool() {
                return Ok(());
            }
            sleep(Duration::from_millis(50));
        }
        // SAFETY: COM call on an element of a window; if it is gone it gives an error.
        if !unsafe { button.element.CurrentHasKeyboardFocus() }.is_ok_and(|b| b.as_bool()) {
            bail!("{:?} did not react", button.name);
        }
        // SAFETY: a key press and release for exactly this window.
        unsafe {
            let scan = (MapVirtualKeyW(u32::from(VK_RETURN.0), MAPVK_VK_TO_VSC) << 16) as isize;
            PostMessageW(Some(window.handle), WM_KEYDOWN, WPARAM(VK_RETURN.0 as usize), LPARAM(1 | scan))?;
            PostMessageW(
                Some(window.handle),
                WM_KEYUP,
                WPARAM(VK_RETURN.0 as usize),
                LPARAM(1 | scan | 0xC000_0000),
            )?;
        }
        Ok(())
    }

    /// The window inside a window that is at this spot: plug-ins draw into one of their own.
    fn below(window: &Window, spot: Spot) -> HWND {
        let mut h = window.handle;
        loop {
            // SAFETY: only questions about windows; if one is gone they say so.
            let inner = unsafe { ChildWindowFromPointEx(h, inside(h, spot), CWP_SKIPINVISIBLE | CWP_SKIPDISABLED) };
            if inner.is_invalid() || inner == h {
                return h;
            }
            h = inner;
        }
    }

    /// Does something while keys like Shift count as held down, for Live only.
    fn holding<T>(&self, window: &Window, hold: &[VIRTUAL_KEY], work: impl FnOnce() -> Result<T>) -> Result<T> {
        if hold.is_empty() {
            return work();
        }
        // SAFETY: two threads share their key state for a moment; everything is undone below.
        unsafe {
            let (us, them) = (GetCurrentThreadId(), GetWindowThreadProcessId(window.handle, None));
            let _ = PeekMessageW(&mut MSG::default(), None, 0, 0, PM_NOREMOVE); // gives this thread a key state
            AttachThreadInput(us, them, true)
                .ok()
                .context("Live does not take keys right now")?;
            let mut keys = [0u8; 256];
            let done = GetKeyboardState(&mut keys)
                .and_then(|()| {
                    let mut held = keys;
                    hold.iter().for_each(|k| held[k.0 as usize] = 0x80);
                    SetKeyboardState(&held)
                })
                .map_err(Into::into)
                .and_then(|()| work());
            sleep(Duration::from_millis(60));
            self.settle(Duration::from_secs(4));
            hold.iter().for_each(|k| keys[k.0 as usize] = 0);
            let _ = SetKeyboardState(&keys);
            let _ = AttachThreadInput(us, them, false);
            done
        }
    }

    /// Waits while the person is clicking or typing in Live: two at once in the same window go wrong for both.
    pub fn wait_for_person(&self) -> Result<()> {
        let start = Instant::now();
        loop {
            let mut last = LASTINPUTINFO {
                cbSize: size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            // SAFETY: plain queries; no window in front has no owner.
            let (front, idle) = unsafe {
                let known = GetLastInputInfo(&raw mut last).as_bool();
                let idle = known.then(|| GetTickCount().wrapping_sub(last.dwTime));
                (owner(GetForegroundWindow()), idle)
            };
            if front != self.process || idle.is_none_or(|ms| ms > 1500) {
                return Ok(());
            }
            if start.elapsed() > Duration::from_secs(25) {
                bail!("somebody is working in Live's window right now; try again when they pause");
            }
            sleep(Duration::from_millis(200));
        }
    }

    /// A click, or with `to` a drag.
    pub fn mouse(&self, window: &Window, from: Spot, to: Option<Spot>, click: Click, hold: &str) -> Result<()> {
        let held = chord(hold)?;
        let to_window = Self::below(window, from);
        let mut buttons = held.iter().fold(0, |b, k| {
            b | match *k {
                VK_SHIFT => 4,
                VK_CONTROL => 8,
                _ => 0,
            }
        });
        let send = |message: u32, buttons: usize, at: Spot| -> Result<()> {
            let p = inside(to_window, at);
            // SAFETY: a message to a window of Live's; it gets what a mouse would send.
            unsafe { PostMessageW(Some(to_window), message, WPARAM(buttons), pair(p.x, p.y)) }
                .context("the window did not take the click")?;
            sleep(Duration::from_millis(15));
            Ok(())
        };
        let (down, up, button) = match click {
            Click::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, 2),
            _ => (WM_LBUTTONDOWN, WM_LBUTTONUP, 1),
        };
        self.holding(window, &held, || {
            send(WM_MOUSEMOVE, buttons, from)?;
            sleep(Duration::from_millis(40));
            send(down, buttons | button, from)?;
            sleep(Duration::from_millis(40));
            if let Some(to) = to {
                buttons |= button;
                for n in 1..=12 {
                    send(
                        WM_MOUSEMOVE,
                        buttons,
                        (from.0 + (to.0 - from.0) * n / 12, from.1 + (to.1 - from.1) * n / 12),
                    )?;
                }
                buttons &= !button;
            }
            send(up, buttons, to.unwrap_or(from))?;
            if click == Click::Double {
                send(WM_LBUTTONDBLCLK, buttons | button, from)?;
                send(up, buttons, from)?;
            }
            Ok(())
        })
    }

    /// Turns the wheel: notches up, or down if negative.
    pub fn wheel(&self, window: &Window, at: Spot, notches: i32, hold: &str) -> Result<()> {
        let to = Self::below(window, at);
        self.holding(window, &chord(hold)?, || {
            for _ in 0..notches.abs().min(100) {
                let turn = (120 * notches.signum()) as u32 as usize & 0xffff;
                // SAFETY: as in `mouse`.
                unsafe { PostMessageW(Some(to), WM_MOUSEWHEEL, WPARAM(turn << 16), pair(at.0, at.1)) }?;
                sleep(Duration::from_millis(15));
            }
            Ok(())
        })
    }

    /// Presses keys one after the other: "Right Right Shift+Left Escape".
    pub fn keys(&self, window: &Window, keys: &str) -> Result<()> {
        let all = keys.split_whitespace().map(chord).collect::<Result<Vec<_>>>()?;
        all.into_iter().try_for_each(|c| self.strike(window, c))
    }

    /// Types a text with the keys that make it on this person's keyboard.
    pub fn type_text(&self, window: &Window, text: &str) -> Result<()> {
        for c in text.chars() {
            // SAFETY: only a question about the keyboard.
            let k = u16::try_from(u32::from(c)).map_or(-1, |c| unsafe { VkKeyScanW(c) }) as u16;
            if k == u16::MAX {
                bail!("this keyboard has no key for {c:?}");
            }
            let mut chord: Vec<VIRTUAL_KEY> = vec![];
            for (bit, key) in [(1, VK_SHIFT), (2, VK_CONTROL), (4, VK_MENU)] {
                if (k >> 8) & bit != 0 {
                    chord.push(key);
                }
            }
            chord.push(VIRTUAL_KEY(k & 0xff));
            self.strike(window, chord)?;
        }
        Ok(())
    }

    /// One key, the last of these, while the others are held.
    fn strike(&self, window: &Window, mut chord: Vec<VIRTUAL_KEY>) -> Result<()> {
        // SAFETY: only a question; a field in a plug-in's window has the keyboard itself.
        let to = unsafe {
            let mut info = GUITHREADINFO {
                cbSize: size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            let known = GetGUIThreadInfo(GetWindowThreadProcessId(window.handle, None), &mut info).is_ok();
            if known && IsChild(window.handle, info.hwndFocus).as_bool() {
                info.hwndFocus
            } else {
                window.handle
            }
        };
        let key = chord.pop().context("which key?")?;
        let alt = chord.contains(&VK_MENU) && !chord.contains(&VK_CONTROL);
        let (down, up) = if alt {
            (WM_SYSKEYDOWN, WM_SYSKEYUP)
        } else {
            (WM_KEYDOWN, WM_KEYUP)
        };
        let extended = [
            VK_LEFT, VK_RIGHT, VK_UP, VK_DOWN, VK_HOME, VK_END, VK_PRIOR, VK_NEXT, VK_DELETE, VK_INSERT,
        ]
        .contains(&key);
        self.holding(window, &chord, || {
            // SAFETY: as in `mouse`.
            unsafe {
                let scan = MapVirtualKeyW(u32::from(key.0), MAPVK_VK_TO_VSC);
                let more = (scan << 16) | (u32::from(extended) << 24) | (u32::from(alt) << 29) | 1;
                PostMessageW(Some(to), down, WPARAM(key.0.into()), LPARAM(more as i32 as isize))?;
                sleep(Duration::from_millis(20));
                // The key may have closed that window, then nobody misses this.
                let _ = PostMessageW(Some(to), up, WPARAM(key.0.into()), LPARAM((more | 0xC000_0000) as i32 as isize));
            }
            Ok(())
        })?;
        sleep(Duration::from_millis(20));
        self.settle(Duration::from_secs(4));
        Ok(())
    }

    /// What is on a window, as a screen reader would find it.
    pub fn items(&self, window: &Window) -> Result<Vec<Item>> {
        // SAFETY: COM calls on interfaces that live as long as `self`.
        unsafe {
            let cache = self.ui.CreateCacheRequest()?;
            for p in [
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ControlTypePropertyId,
                UIA_IsEnabledPropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_ValueValuePropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
                UIA_IsTogglePatternAvailablePropertyId,
                UIA_IsExpandCollapsePatternAvailablePropertyId,
            ] {
                cache.AddProperty(p)?;
            }
            cache.SetTreeScope(TreeScope_Subtree)?;
            cache.SetTreeFilter(&self.ui.RawViewCondition()?)?;
            let root = self
                .ui
                .ElementFromHandleBuildCache(window.handle, &cache)
                .context("Live's window could not be read")?;
            let mut out = vec![];
            walk(&root, 0, &mut out);
            Ok(out)
        }
    }

    /// A PNG of a window, also when others cover it.
    pub fn picture(&self, window: &Window) -> Result<(Vec<u8>, u32, u32)> {
        let (w, h) = (window.width, window.height);
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        // SAFETY: every object made here is released below; the buffer has exactly w * h * 4 bytes.
        let lines = unsafe {
            let screen = GetDC(None);
            let (dc, map) = (CreateCompatibleDC(Some(screen)), CreateCompatibleBitmap(screen, w, h));
            let before = SelectObject(dc, map.into());
            let done = PrintWindow(window.handle, dc, PRINT_WINDOW_FLAGS(2)); // 2: also what the graphics card draws
            SelectObject(dc, before);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let lines = if done.as_bool() {
                GetDIBits(
                    dc,
                    map,
                    0,
                    h as u32,
                    Some(pixels.as_mut_ptr().cast()),
                    &raw mut info,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            };
            let _ = DeleteObject(map.into());
            let _ = DeleteDC(dc);
            ReleaseDC(None, screen);
            lines
        };
        if lines != h {
            bail!("Windows gave no picture of that window (is it minimised?)");
        }
        let (w, h) = (w as u32, h as u32);
        let (rgb, w, h) = shrink(&pixels, w, h, WIDEST);
        let mut png = vec![];
        let mut e = png::Encoder::new(&mut png, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        let mut out = e.write_header()?;
        out.write_image_data(&rgb)?;
        out.finish()?;
        Ok((png, w, h))
    }
}

/// A spot on the screen as this window counts it.
fn inside(h: HWND, spot: Spot) -> POINT {
    let mut p = POINT { x: spot.0, y: spot.1 };
    // SAFETY: only arithmetic with the place of a window.
    let _ = unsafe { ScreenToClient(h, &mut p) };
    p
}

fn pair(x: i32, y: i32) -> LPARAM {
    LPARAM((((y as u32 & 0xffff) << 16) | (x as u32 & 0xffff)) as i32 as isize)
}

/// "Ctrl+Shift+Left" as keys, the one that is pressed last.
fn chord(text: &str) -> Result<Vec<VIRTUAL_KEY>> {
    let one = |name: &str| -> Result<VIRTUAL_KEY> {
        let low = name.to_lowercase();
        Ok(match low.as_str() {
            "ctrl" | "control" => VK_CONTROL,
            "shift" => VK_SHIFT,
            "alt" => VK_MENU,
            "left" => VK_LEFT,
            "right" => VK_RIGHT,
            "up" => VK_UP,
            "down" => VK_DOWN,
            "enter" | "return" => VK_RETURN,
            "escape" | "esc" => VK_ESCAPE,
            "tab" => VK_TAB,
            "space" => VK_SPACE,
            "delete" | "del" => VK_DELETE,
            "backspace" => VK_BACK,
            "home" => VK_HOME,
            "end" => VK_END,
            "pageup" => VK_PRIOR,
            "pagedown" => VK_NEXT,
            "insert" => VK_INSERT,
            "plus" => VK_OEM_PLUS,
            "minus" | "-" => VK_OEM_MINUS,
            "comma" | "," => VK_OEM_COMMA,
            "period" | "." => VK_OEM_PERIOD,
            _ => match (low.as_bytes(), low.strip_prefix('f').and_then(|n| n.parse::<u16>().ok())) {
                ([c @ (b'a'..=b'z' | b'0'..=b'9')], _) => VIRTUAL_KEY(u16::from(c.to_ascii_uppercase())),
                (_, Some(n @ 1..=12)) => VIRTUAL_KEY(VK_F1.0 + n - 1),
                _ => bail!("there is no key {name:?}; like: Q, 1, F9, Left, Enter, Escape, Space, Delete, Ctrl+Shift+Left"),
            },
        })
    };
    text.split('+').map(str::trim).filter(|k| !k.is_empty()).map(one).collect()
}

/// Blue-green-red-x to red-green-blue, made smaller by averaging when it is wider than asked.
fn shrink(from: &[u8], w: u32, h: u32, widest: u32) -> (Vec<u8>, u32, u32) {
    let (nw, nh) = if w > widest { (widest, (h * widest / w).max(1)) } else { (w, h) };
    let mut out = Vec::with_capacity((nw * nh * 3) as usize);
    for y in 0..nh {
        let (y0, y1) = (y * h / nh, ((y + 1) * h).div_ceil(nh).min(h));
        for x in 0..nw {
            let (x0, x1) = (x * w / nw, ((x + 1) * w).div_ceil(nw).min(w));
            let mut sum = [0u32; 3];
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let i = ((sy * w + sx) * 4) as usize;
                    for (s, c) in sum.iter_mut().zip([2, 1, 0]) {
                        *s += u32::from(from[i + c]);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)).max(1);
            out.extend(sum.map(|s| (s / n) as u8));
        }
    }
    (out, nw, nh)
}

/// By full path, by the last part, or by a part of the name, as long as only one fits.
pub fn pick<'a>(all: &'a [Command], wanted: &str) -> Result<&'a Command> {
    let clean = |s: &str| s.trim().trim_end_matches(['.', '…']).to_lowercase();
    let last = |c: &Command| clean(c.path.rsplit(" > ").next().unwrap_or_default());
    let want = clean(wanted);
    for fits in [
        &(|c: &Command| clean(&c.path) == want) as &dyn Fn(&Command) -> bool,
        &|c| last(c) == want,
        &|c| !want.is_empty() && clean(&c.path).contains(&want),
    ] {
        let hits: Vec<&Command> = all.iter().filter(|c| fits(c)).collect();
        match hits[..] {
            [] => {}
            [one] => return Ok(one),
            _ => bail!(
                "{wanted:?} could be: {}",
                hits.iter().take(12).map(|c| c.path.as_str()).collect::<Vec<_>>().join("; ")
            ),
        }
    }
    bail!("Live's menus have no {wanted:?}")
}

#[allow(non_upper_case_globals)] // Windows' own spelling
fn kind(id: UIA_CONTROLTYPE_ID) -> &'static str {
    match id {
        UIA_ButtonControlTypeId => "button",
        UIA_CheckBoxControlTypeId => "switch",
        UIA_RadioButtonControlTypeId => "choice",
        UIA_ComboBoxControlTypeId => "menu",
        UIA_EditControlTypeId => "field",
        UIA_SliderControlTypeId => "slider",
        UIA_SpinnerControlTypeId => "number",
        UIA_ListControlTypeId | UIA_TreeControlTypeId | UIA_DataGridControlTypeId | UIA_TableControlTypeId => "list",
        UIA_ListItemControlTypeId | UIA_TreeItemControlTypeId | UIA_DataItemControlTypeId => "row",
        UIA_MenuItemControlTypeId => "menu item",
        UIA_TabItemControlTypeId => "tab",
        UIA_TextControlTypeId => "text",
        UIA_WindowControlTypeId => "window",
        UIA_ProgressBarControlTypeId => "progress",
        _ => "group",
    }
}

/// SAFETY: only called with elements whose whole subtree is cached.
unsafe fn walk(e: &IUIAutomationElement, depth: usize, out: &mut Vec<Item>) {
    unsafe {
        let text = |p: UIA_PROPERTY_ID| {
            e.GetCachedPropertyValue(p)
                .ok()
                .and_then(|v| BSTR::try_from(&v).ok())
                .map(|b| b.display().to_string())
                .unwrap_or_default()
        };
        let truth = |p: UIA_PROPERTY_ID| {
            e.GetCachedPropertyValue(p)
                .ok()
                .and_then(|v| bool::try_from(&v).ok())
                .unwrap_or(false)
        };
        let number = |p: UIA_PROPERTY_ID| e.GetCachedPropertyValue(p).ok().and_then(|v| i32::try_from(&v).ok());
        out.push(Item {
            depth,
            kind: e.CachedControlType().map_or("group", kind),
            name: text(UIA_NamePropertyId),
            id: text(UIA_AutomationIdPropertyId),
            value: text(UIA_ValueValuePropertyId),
            enabled: truth(UIA_IsEnabledPropertyId),
            on: truth(UIA_IsTogglePatternAvailablePropertyId).then(|| number(UIA_ToggleToggleStatePropertyId) == Some(ToggleState_On.0)),
            selected: truth(UIA_SelectionItemIsSelectedPropertyId),
            open: truth(UIA_IsExpandCollapsePatternAvailablePropertyId)
                .then(|| number(UIA_ExpandCollapseExpandCollapseStatePropertyId))
                .flatten()
                .filter(|s| *s != ExpandCollapseState_LeafNode.0)
                .map(|s| s == ExpandCollapseState_Expanded.0),
            place: e
                .CachedBoundingRectangle()
                .map_or((0, 0, 0, 0), |r| (r.left, r.top, r.right, r.bottom)),
            hidden: truth(UIA_IsOffscreenPropertyId),
            element: e.clone(),
        });
        if let Ok(kids) = e.GetCachedChildren() {
            for i in 0..kids.Length().unwrap_or(0) {
                if out.len() >= MOST {
                    return;
                }
                if let Ok(k) = kids.GetElement(i) {
                    walk(&k, depth + 1, out);
                }
            }
        }
    }
}

pub fn by_id<'a>(items: &'a [Item], id: &str) -> Result<&'a Item> {
    items
        .iter()
        .find(|i| i.id == id)
        .with_context(|| format!("Live's window looks different from what was expected ({id} is missing)"))
}

/// A box with a question and a few buttons, and nothing to fill in.
pub fn is_question(items: &[Item]) -> bool {
    let buttons = items.iter().filter(|i| i.kind == "button" && i.name != "Close").count();
    (1..=4).contains(&buttons)
        && !items
            .iter()
            .any(|i| ["slider", "number", "field", "menu", "switch", "choice", "list", "row"].contains(&i.kind))
}

/// One of the items by name, by a part of its name, or by its id; `inside` narrows it down to what is below another item.
pub fn find<'a>(items: &'a [Item], name: &str, inside: Option<&str>, nth: usize, kinds: &[&str]) -> Result<&'a Item> {
    let within = match inside {
        None => items,
        Some(i) => below(items, i)?,
    };
    let low = name.trim().to_lowercase();
    for fits in [
        &(|i: &Item| i.name == name.trim() || i.id == name.trim()) as &dyn Fn(&Item) -> bool,
        &|i| i.name.to_lowercase() == low,
        &|i| !low.is_empty() && i.name.to_lowercase().contains(&low),
    ] {
        let mut hits: Vec<&Item> = within
            .iter()
            .filter(|i| (kinds.is_empty() || kinds.contains(&i.kind)) && fits(i))
            .collect();
        // Live shows many rows twice: the row and its only cell, with the same name.
        let double: Vec<bool> = hits
            .iter()
            .enumerate()
            .map(|(n, i)| n > 0 && hits[n - 1].name == i.name && i.depth == hits[n - 1].depth + 1)
            .collect();
        let mut keep = double.iter();
        hits.retain(|_| !keep.next().unwrap());
        if hits.is_empty() {
            continue;
        }
        if hits.len() > 1 && nth == 0 {
            bail!(
                "{} things are called {name:?}: {}. Say `inside` or `nth`.",
                hits.len(),
                hits.iter()
                    .take(12)
                    .enumerate()
                    .map(|(n, i)| format!("{}. {} {:?}", n + 1, i.kind, i.name))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        return hits
            .get(nth.max(1) - 1)
            .copied()
            .ok_or_else(|| anyhow!("only {} things are called {name:?}", hits.len()));
    }
    bail!(
        "there is no {name:?} on this window{}",
        inside.map(|i| format!(" inside {i:?}")).unwrap_or_default()
    )
}

/// An item with everything below it. A track's title and its controls have the same name; the one with more in it is meant.
pub fn below<'a>(items: &'a [Item], name: &str) -> Result<&'a [Item]> {
    let part = |start: usize| {
        let depth = items[start].depth;
        let more = items[start + 1..].iter().take_while(|i| i.depth > depth).count();
        &items[start..=start + more]
    };
    let top = find(items, name, None, 1, &[])?;
    let twins = (0..items.len()).filter(|i| items[*i].name == top.name).map(part);
    let first = items.iter().position(|i| std::ptr::eq(i, top)).unwrap_or(0);
    Ok(twins
        .max_by_key(|t| (t.len(), std::cmp::Reverse(t[0].depth)))
        .unwrap_or(part(first)))
}

impl Window {
    /// Where a place in the picture of this window is on the screen.
    pub fn spot(&self, [x, y]: [i32; 2]) -> Result<Spot> {
        let k = self.scale();
        let (dx, dy) = ((f64::from(x) / k).round() as i32, (f64::from(y) / k).round() as i32);
        if !(0..self.width).contains(&dx) || !(0..self.height).contains(&dy) {
            bail!(
                "[{x}, {y}] is not on the window; its picture is {} x {}",
                (f64::from(self.width) * k) as i32,
                (f64::from(self.height) * k) as i32
            );
        }
        Ok((self.left + dx, self.top + dy))
    }

    fn scale(&self) -> f64 {
        (f64::from(WIDEST) / f64::from(self.width)).min(1.0)
    }

    /// Left, top, width and height of something in the picture of this window.
    pub fn place(&self, i: &Item) -> [i32; 4] {
        let k = self.scale();
        let (l, t, r, b) = i.place;
        [l - self.left, t - self.top, r - l, b - t].map(|n| (f64::from(n) * k).round() as i32)
    }
}

impl Item {
    /// The middle of what can be seen of it.
    pub fn middle(&self, w: &Window) -> Result<Spot> {
        let (l, t, r, b) = self.corners(w)?;
        Ok(((l + r) / 2, (t + b) / 2))
    }

    /// Left, top, right and bottom on the screen, as far as it is on the window.
    pub fn corners(&self, w: &Window) -> Result<(i32, i32, i32, i32)> {
        let (l, t, r, b) = self.place;
        let (l, t, r, b) = (l.max(w.left), t.max(w.top), r.min(w.left + w.width), b.min(w.top + w.height));
        if self.hidden || r - l < 2 || b - t < 2 {
            bail!(
                "{:?} cannot be seen right now; scroll or open the part of the window it is in",
                self.name
            );
        }
        Ok((l, t, r, b))
    }

    /// As one line of text.
    pub fn show(&self) -> String {
        let mut s = format!("{} {:?}", self.kind, self.name);
        if !self.value.is_empty() && self.value != self.name {
            s.push_str(&format!(" = {:?}", self.value));
        }
        for (yes, word) in [
            (self.on == Some(true), " (on)"),
            (self.on == Some(false), " (off)"),
            (self.selected, " (selected)"),
            (self.open == Some(true), " (open)"),
            (self.open == Some(false), " (closed)"),
            (!self.enabled, " (grey)"),
        ] {
            if yes {
                s.push_str(word);
            }
        }
        s
    }

    /// What a click would do: press, switch, open or select.
    pub fn press(&self) -> Result<&'static str> {
        if !self.enabled {
            bail!("{:?} is grey right now", self.name);
        }
        // SAFETY: COM calls on an element of a window; if it is gone they give an error.
        unsafe {
            if let Ok(p) = self.element.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) {
                p.Invoke().context("Live did not take the press")?;
                return Ok("pressed");
            }
            if let Ok(p) = self.element.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) {
                p.Toggle().context("Live did not take the press")?;
                return Ok("switched");
            }
            if let Ok(p) = self
                .element
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                && (self.kind == "menu" || self.kind == "menu item" && self.open == Some(false))
            {
                p.Expand().context("Live did not open it")?;
                return Ok("opened");
            }
            if let Ok(p) = self
                .element
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            {
                p.Select().context("Live did not select it")?;
                return Ok("selected");
            }
        }
        bail!("a {} cannot be pressed", self.kind)
    }

    /// Selects it, as a click would.
    pub fn select(&self) -> Result<()> {
        // SAFETY: as in `press`.
        unsafe {
            self.element
                .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                .map_err(|_| anyhow!("{:?} cannot be selected", self.name))?
                .Select()
                .context("Live did not select it")
        }
    }

    pub fn expand(&self, open: bool) -> Result<()> {
        // SAFETY: as in `press`.
        unsafe {
            let p = self
                .element
                .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                .map_err(|_| anyhow!("{:?} cannot be opened or closed", self.name))?;
            if open { p.Expand()? } else { p.Collapse()? }
        }
        Ok(())
    }

    /// A number of which Live does not say from where to where it goes. Such a one cannot be set, only typed into.
    pub fn without_range(&self) -> bool {
        // SAFETY: as in `press`.
        ["slider", "number"].contains(&self.kind)
            && unsafe {
                self.element
                    .GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
                    .and_then(|p| Ok(p.CurrentMinimum()?.is_nan() || p.CurrentMaximum()?.is_nan()))
                    .unwrap_or(false)
            }
    }

    /// Writes into a field, or sets a slider or number.
    ///
    /// Live crashes when a slider is given text or a field a number, so what goes where is decided here
    /// and not tried out.
    pub fn write(&self, text: &str) -> Result<()> {
        if !self.enabled {
            bail!("{:?} is grey right now", self.name);
        }
        // SAFETY: as in `press`.
        unsafe {
            match self.kind {
                "slider" | "number" => {
                    let n: f64 = text
                        .trim()
                        .parse()
                        .map_err(|_| anyhow!("{:?} takes a plain number, not {text:?}", self.name))?;
                    let p = self
                        .element
                        .GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
                        .map_err(|_| anyhow!("{:?} does not take a value", self.name))?;
                    let (min, max) = (p.CurrentMinimum()?, p.CurrentMaximum()?);
                    if !(min..=max).contains(&n) {
                        bail!("{:?} goes from {min} to {max}", self.name);
                    }
                    p.SetValue(n).context("Live did not take the number")
                }
                "field" => {
                    let p = self
                        .element
                        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                        .map_err(|_| anyhow!("{:?} does not take a value", self.name))?;
                    p.SetValue(&BSTR::from(text)).context("Live did not take the text")
                }
                other => bail!("a {other} does not take a value"),
            }
        }
    }

    pub fn bottom(&self) -> i32 {
        self.place.3
    }

    /// Its upper edge on the screen, also when it is scrolled away.
    pub fn top(&self) -> i32 {
        self.place.1
    }

    pub fn current_value(&self) -> Option<String> {
        // SAFETY: as in `press`.
        unsafe {
            let p = self
                .element
                .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                .ok()?;
            Some(p.CurrentValue().ok()?.display().to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(path: &str) -> Command {
        Command {
            path: path.into(),
            keys: String::new(),
            enabled: true,
            checked: false,
            id: 0,
        }
    }

    #[test]
    fn keys_are_written_like_on_a_menu() {
        assert_eq!(chord("Ctrl+Shift+Left").unwrap(), [VK_CONTROL, VK_SHIFT, VK_LEFT]);
        assert_eq!(chord("q").unwrap(), [VIRTUAL_KEY(u16::from(b'Q'))]);
        assert_eq!(chord("F11").unwrap(), [VK_F11]);
        assert_eq!(chord("").unwrap(), []);
        assert!(chord("Hyper+Q").is_err() && chord("F13").is_err());
    }

    #[test]
    fn places_are_counted_in_the_picture() {
        let w = Window {
            handle: HWND::default(),
            title: String::new(),
            main: true,
            width: 3136,
            height: 1000,
            left: -8,
            top: 100,
        };
        assert_eq!(w.spot([100, 50]).unwrap(), (192, 200), "the picture is half as wide as the window");
        assert!(w.spot([1568, 0]).is_err() && w.spot([-1, 0]).is_err());
    }

    #[test]
    fn commands_are_found_like_a_person_would() {
        let all: Vec<Command> = [
            "File > Save Live Set",
            "File > Save Live Set As...",
            "File > Save a Copy...",
            "View > Zoom > Zoom In",
            "View > Browser",
            "Navigate > Browser",
        ]
        .map(command)
        .to_vec();
        let name = |w: &str| pick(&all, w).map(|c| c.path.clone()).map_err(|e| e.to_string());
        assert_eq!(name("save live set").unwrap(), "File > Save Live Set");
        assert_eq!(name("Save Live Set As").unwrap(), "File > Save Live Set As...");
        assert_eq!(name("a copy").unwrap(), "File > Save a Copy...");
        assert_eq!(name("view > browser").unwrap(), "View > Browser");
        assert!(name("Browser").unwrap_err().contains("Navigate > Browser"));
        assert!(name("Make coffee").is_err());
        assert!(name("").is_err());
    }

    #[test]
    fn pictures_get_smaller_and_red_stays_red() {
        let red = [0u8, 0, 200, 0].repeat(8 * 4);
        let (rgb, w, h) = shrink(&red, 8, 4, 4);
        assert_eq!((w, h, rgb.len()), (4, 2, 24));
        assert!(rgb.chunks(3).all(|p| p == [200, 0, 0]));
        assert_eq!(shrink(&red, 8, 4, 100).1, 8);
    }
}
