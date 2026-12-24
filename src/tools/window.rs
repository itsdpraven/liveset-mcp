//! Tools for what only Live's own window can do: menus, dialogs, buttons, saving and exporting.
// Elsewhere the tools only say that they need Windows, so nothing reads their inputs.
#![cfg_attr(not(windows), allow(dead_code))]

use super::{Answer, Server, away};
use crate::bridge::Live;
use crate::places::Which;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{tool, tool_router};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Menu {
    /// The command to choose, like "Edit > Consolidate" or just "Consolidate". Leave out to list commands.
    pub command: Option<String>,
    /// Only list commands with this in their path.
    pub search: Option<String>,
    /// First select this track in the arrangement, for commands about a whole track: "Freeze Track", "Bounce Track in Place".
    pub track: Option<Which>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArrangeTracks {
    /// In the order they should have. A group moves with everything in it.
    pub tracks: Vec<Which>,
    /// Put them in front of this track, and into its group if it is in one.
    pub before: Option<Which>,
    /// Instead: put them together into a new group with this name.
    pub new_group: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum TimeAction {
    /// Make room: everything from there on moves later.
    Insert,
    /// Take the time out: everything behind it moves earlier.
    Delete,
    /// Repeat the part right behind itself.
    Duplicate,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EditTime {
    pub action: TimeAction,
    /// First beat of the part in the arrangement.
    pub from: f64,
    /// How many beats.
    pub beats: f64,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Look {
    /// Title or number of one of Live's windows. The newest dialog, or else the main window, if left out.
    pub window: Option<Which>,
    /// Only this part of the window and what is in it, like "Mixer" or "Track Headers".
    pub inside: Option<String>,
    /// Only things with this in their name or value.
    pub search: Option<String>,
    /// Also give a picture of the window.
    pub picture: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Name of the button, switch, field, slider or row as `screen` shows it.
    pub name: String,
    /// The part of the window it is in, when several things have that name.
    pub inside: Option<String>,
    /// Which one, counted from 1, when several things have that name.
    pub nth: Option<usize>,
    /// Write this into the field, set the slider to it, or choose it from the menu. Without it, the thing is pressed.
    pub value: Option<String>,
    /// For switches: press only if it is not already like this.
    pub on: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Press {
    /// Done one after the other.
    pub steps: Vec<Step>,
    /// Title or number of one of Live's windows. The newest dialog, or else the main window, if left out.
    pub window: Option<Which>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OpenSet {
    /// Full path of a set (.als). Leave out for a new, empty set.
    pub file: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Save {
    /// Save under a new name: full path ending in .als. From then on Live works in that file. A set that has never been saved needs this or `copy`.
    pub as_file: Option<PathBuf>,
    /// Write a copy to this full path ending in .als and keep working in the open one. Good as a safety copy before big changes.
    pub copy: Option<PathBuf>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Export {
    /// Full path of the file to write, ending in .wav, .aif, .flac or .mp3. With several tracks Live adds their names to it.
    pub file: PathBuf,
    /// First beat in the arrangement. The whole arrangement if left out.
    pub from: Option<f64>,
    /// How many beats.
    pub beats: Option<f64>,
    /// "Main" (the finished mix, also when left out), "All Individual Tracks", "Selected Tracks Only", or the name of one track.
    pub what: Option<String>,
    /// 16, 24 or 32. 24 if left out.
    pub bits: Option<u8>,
    /// 44100, 48000, 88200, 96000 ... As the set plays if left out.
    pub sample_rate: Option<u32>,
    /// Also write an MP3 (320 kbit/s) next to it.
    pub mp3: Option<bool>,
    /// Make the loudest peak exactly 0 dB. Leave off for a mastered song.
    pub normalize: Option<bool>,
    /// Let echoes and reverbs from the end sound at the start, for loops.
    pub as_loop: Option<bool>,
    /// For single tracks: send them through the return tracks and the effects on the main track.
    pub with_main_effects: Option<bool>,
    /// Write over a file that is already there.
    pub replace: Option<bool>,
}

#[tool_router(router = window_tools, vis = "pub(super)")]
impl Server {
    #[tool(
        description = "Live's menu bar: every command it has, also the ones scripts cannot normally reach (Consolidate, Split, Freeze Track, Bounce, Slice to New MIDI Track, Separate Stems, Quantize ...). Works on what is selected in Live. Answers with the windows that are open afterwards.",
        annotations(destructive_hint = true)
    )]
    async fn menu(&self, Parameters(p): Parameters<Menu>) -> Answer {
        if self.read_only && p.command.is_some() {
            return Err("liveset-mcp was started with --read-only, so it does not choose menu commands".into());
        }
        away(move || work::menu(&p)).await
    }

    #[tool(
        description = "What Live's window shows: buttons, switches, fields and lists by name, for example of an open dialog, and a picture if wanted. `press` uses the same names. The main window has hundreds of things, so name a part of it or search.",
        annotations(read_only_hint = true)
    )]
    async fn screen(&self, Parameters(p): Parameters<Look>) -> Result<CallToolResult, String> {
        let (text, picture) = tokio::task::spawn_blocking(move || work::look(&p))
            .await
            .map_err(|e| format!("internal error: {e}"))?
            .map_err(|e| format!("{e:#}"))?;
        let mut out = vec![ContentBlock::text(text)];
        out.extend(picture.map(|p| ContentBlock::image(p, "image/png")));
        Ok(CallToolResult::success(out))
    }

    #[tool(
        description = "Press buttons, flip switches, fill in fields and choose from menus in Live's window or its dialogs, by the names `screen` shows. Several steps at once, like filling in a dialog.",
        annotations(destructive_hint = true)
    )]
    async fn press(&self, Parameters(p): Parameters<Press>) -> Answer {
        if self.read_only {
            return Err("liveset-mcp was started with --read-only, so it does not press anything".into());
        }
        away(move || work::press(&p)).await
    }

    #[tool(
        description = "Insert, delete or repeat a stretch of time in the whole arrangement: all tracks with their clips and automation, and the sections, move along.",
        annotations(destructive_hint = true)
    )]
    async fn edit_time(&self, Parameters(p): Parameters<EditTime>) -> Answer {
        self.live(move |live| {
            live.may_change()?;
            work::edit_time(live, &p)
        })
        .await
    }

    #[tool(
        description = "Move tracks to another place, into a group, or together into a new group. They keep their clips, devices and automation, and what listens to them (sidechains) is connected again.",
        annotations(destructive_hint = true)
    )]
    async fn arrange_tracks(&self, Parameters(p): Parameters<ArrangeTracks>) -> Answer {
        self.live(move |live| {
            live.may_change()?;
            work::arrange_tracks(live, &p)
        })
        .await
    }

    #[tool(
        description = "Save the open set, save it under a new name, or write a copy. Ask the person before saving over their file.",
        annotations(destructive_hint = true)
    )]
    async fn save(&self, Parameters(p): Parameters<Save>) -> Answer {
        self.live(move |live| {
            live.may_change()?;
            work::save(live, &p)
        })
        .await
    }

    #[tool(
        description = "Open another set, or start a new one. Refuses while the open set has unsaved changes.",
        annotations(destructive_hint = true)
    )]
    async fn open_set(&self, Parameters(p): Parameters<OpenSet>) -> Answer {
        if self.read_only {
            return Err("liveset-mcp was started with --read-only, so it does not open sets".into());
        }
        away(move || work::open_set(&p)).await
    }

    #[tool(
        description = "Export audio with Live's own export, at full quality and faster than it plays: the finished mix, every track as its own file, or one track; WAV, AIFF, FLAC or MP3. Answers with the files and how loud they are.",
        annotations(destructive_hint = true)
    )]
    async fn export(&self, Parameters(p): Parameters<Export>) -> Answer {
        self.live(move |live| {
            live.may_change()?;
            work::export(live, &p)
        })
        .await
    }
}

/// Chooses a menu command for the clip in a slot, and then sets switches and presses buttons in the dialog it opens.
pub(super) fn on_clip(
    live: &mut Live,
    track: &str,
    slot: usize,
    command: &str,
    dialog: &[(&str, Option<bool>)],
) -> anyhow::Result<serde_json::Value> {
    live.may_change()?;
    work::on_clip(live, track, slot, command, dialog)
}

/// Chooses from a menu in the view of a clip.
pub(super) fn clip_menu(live: &mut Live, track: &str, clip: &str, menu: &str, value: &str) -> anyhow::Result<()> {
    live.may_change()?;
    work::clip_menu(live, track, clip, menu, value)
}

#[cfg(not(windows))]
mod work {
    use super::*;
    use anyhow::{Result, bail};
    use serde_json::Value;

    const NOT_YET: &str = "using Live's own window works on Windows only so far";

    pub fn menu(_: &Menu) -> Result<Value> {
        bail!(NOT_YET)
    }
    pub fn open_set(_: &OpenSet) -> Result<Value> {
        bail!(NOT_YET)
    }
    pub fn arrange_tracks(_: &mut Live, _: &ArrangeTracks) -> Result<Value> {
        bail!(NOT_YET)
    }
    pub fn on_clip(_: &mut Live, _: &str, _: usize, _: &str, _: &[(&str, Option<bool>)]) -> Result<Value> {
        bail!(NOT_YET)
    }
    pub fn clip_menu(_: &mut Live, _: &str, _: &str, _: &str, _: &str) -> Result<()> {
        bail!(NOT_YET)
    }
    pub fn edit_time(_: &mut Live, _: &EditTime) -> Result<Value> {
        bail!(NOT_YET)
    }
    pub fn look(_: &Look) -> Result<(String, Option<String>)> {
        bail!(NOT_YET)
    }
    pub fn press(_: &Press) -> Result<Value> {
        bail!(NOT_YET)
    }
    pub fn save(_: &mut Live, _: &Save) -> Result<Value> {
        bail!(NOT_YET)
    }
    pub fn export(_: &mut Live, _: &Export) -> Result<Value> {
        bail!(NOT_YET)
    }
}

#[cfg(windows)]
mod work {
    use super::*;
    use crate::bridge::{self, call, set};
    use crate::ears::Sound;
    use crate::places::{text, track};
    use crate::screen::{Item, NAME_FIELDS, Screen, Window, below, by_id, find, is_question};
    use crate::tools::edit::loop_at;
    use anyhow::{Context, Result, bail};
    use base64::Engine;
    use serde_json::{Value, json};
    use std::path::Path;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    const LINES: usize = 400;

    fn open() -> Result<Screen> {
        Screen::open(bridge::process())
    }

    /// The window that is waiting for an answer, or else the main one.
    fn front(s: &Screen, which: Option<&Which>) -> Result<Window> {
        match (which, s.dialog()) {
            (None, Some(w)) => Ok(w),
            _ => s.window(which),
        }
    }

    fn windows(s: &Screen) -> Value {
        let dialog = s.dialog();
        s.windows()
            .iter()
            .map(|w| {
                if !dialog.as_ref().is_some_and(|d| d.is(w)) {
                    json!(w.title)
                } else {
                    json!({"dialog": w.title, "size": [w.width, w.height], "says": words(s, w)})
                }
            })
            .collect()
    }

    /// The first texts and buttons of a dialog.
    fn words(s: &Screen, w: &Window) -> Vec<String> {
        s.items(w)
            .unwrap_or_default()
            .iter()
            .filter(|i| i.depth > 0 && !i.name.trim().is_empty())
            .map(Item::show)
            .take(12)
            .collect()
    }

    /// What Live does next: waits until its window answers and nothing new has appeared for a moment.
    fn after(s: &Screen) -> Value {
        let start = Instant::now();
        let mut seen = s.windows().len();
        let mut since = Instant::now();
        while start.elapsed() < Duration::from_secs(6) && since.elapsed() < Duration::from_millis(500) {
            sleep(Duration::from_millis(100));
            let ready = s.settle(Duration::from_secs(4));
            let now = s.windows().len();
            if !ready || now != seen {
                (seen, since) = (now, Instant::now());
            }
        }
        windows(s)
    }

    /// Selects a track the way a click on its title bar does. What a script selects is not enough for the menu
    /// while a stretch of time is selected as well: that would win.
    fn select(s: &Screen, live: &mut Live, path: &str, first: bool) -> Result<()> {
        if first {
            end_time_selection(s, live)?;
        }
        live.op(json!({"op": "set", "path": "song/view", "field": "selected_track", "value": {"path": path}}))?;
        sleep(Duration::from_millis(100));
        if live.get("song/view/selected_track/name")? != live.get(&format!("{path}/name"))? {
            bail!("Live did not select that track");
        }
        Ok(())
    }

    fn end_time_selection(s: &Screen, live: &mut Live) -> Result<()> {
        live.ops(vec![
            call("app/view", "show_view", json!(["Arranger"])),
            call("app/view", "focus_view", json!(["Arranger"])),
        ])?;
        sleep(Duration::from_millis(100));
        let main = s.windows().into_iter().find(|w| w.main).context("Live has no window")?;
        let items = s.items(&main)?;
        // A click on any title bar ends the selection of time; after that the script can select. Finding the
        // title bar of the track itself would be a trap: Live numbers them by group.
        let bar =
            by_id(&items, "ArrangementView.MainTrack.TitleBar").or_else(|e| items.iter().find(|i| i.id.ends_with(".TitleBar")).ok_or(e));
        let bar = bar.context("Live's arrangement shows no tracks")?;
        s.with_focus(|| bar.select())?;
        sleep(Duration::from_millis(100));
        Ok(())
    }

    /// Names in order. Live puts numbers in front of the names nobody chose, and they change with the order.
    fn order(live: &mut Live) -> Result<Vec<String>> {
        let bare = |n: &str| {
            n.trim_start_matches(|c: char| c.is_ascii_digit())
                .trim_start_matches([' ', '-'])
                .to_owned()
        };
        Ok(live
            .list("song/tracks", &["name"])?
            .iter()
            .map(|t| bare(&text(&t["name"])))
            .collect())
    }

    fn count(live: &mut Live) -> Result<usize> {
        Ok(live.list("song/tracks", &["name"])?.len())
    }

    /// Everything that listens to this track, as operations that connect it again. Cutting a track breaks them.
    fn listeners(live: &mut Live, name: &str) -> Result<Vec<Value>> {
        let mut out = vec![];
        for (list, tracks) in [
            ("song/tracks", live.list("song/tracks", LISTENS)?),
            ("song/return_tracks", live.list("song/return_tracks", LISTENS)?),
        ] {
            for (i, t) in tracks.iter().enumerate() {
                let mut note = |path: String, kind: &Value, channel: &Value| {
                    if kind == name {
                        out.push(json!({"path": path, "channel": channel}));
                    }
                };
                note(format!("{list}/{i}"), &t[LISTENS[0]], &t[LISTENS[1]]);
                for (d, kind) in t[LISTENS[2]].as_array().into_iter().flatten().enumerate() {
                    note(format!("{list}/{i}/devices/{d}"), kind, &t[LISTENS[3]][d]);
                }
            }
        }
        Ok(out)
    }
    const LISTENS: &[&str] = &[
        "input_routing_type",
        "input_routing_channel",
        "devices[].input_routing_type",
        "devices[].input_routing_channel",
    ];

    /// Where the track at `i` is after the one at `from` (with the ones in it, if it is a group) has moved to `to`.
    pub(super) fn moved(i: usize, from: usize, many: usize, to: usize) -> usize {
        if (from..from + many).contains(&i) {
            return to + i - from;
        }
        let i = if i > from { i - many } else { i };
        if i >= to { i + many } else { i }
    }

    /// Cuts a track and pastes it in front of another. Returns how many tracks moved and where to.
    fn move_one(s: &Screen, live: &mut Live, from: usize, before: usize, first: bool) -> Result<(usize, usize)> {
        let was = order(live)?;
        let name = text(&live.get(&format!("song/tracks/{from}/name"))?);
        let ears = listeners(live, &name)?;
        select(s, live, &format!("song/tracks/{from}"), first)?;
        s.choose_keys("Ctrl+X")?;
        s.settle(Duration::from_secs(20));
        let rest = order(live)?;
        let many = was.len() - rest.len().min(was.len());
        let mut wanted = was.clone();
        let cut: Vec<String> = wanted.drain(from..(from + many).min(was.len())).collect();
        if many == 0 {
            bail!("Live did not cut {name:?}");
        }
        let undo = |live: &mut Live| live.op(json!({"op": "history", "method": "undo"}));
        if rest != wanted {
            undo(live)?;
            bail!("Live cut something else than {name:?}, so that was undone");
        }
        let to = if before > from { before.saturating_sub(many) } else { before };
        wanted.splice(to..to, cut);
        let pasted = select(s, live, &format!("song/tracks/{to}"), false).and_then(|()| s.choose_keys("Ctrl+V"));
        s.settle(Duration::from_secs(20));
        if order(live)? != wanted {
            if pasted.is_ok() {
                undo(live)?;
            }
            undo(live)?;
            bail!("Live did not put {name:?} where it should go, so it was put back");
        }
        let now = text(&live.get(&format!("song/tracks/{to}/name"))?);
        for e in ears {
            let path = text(&e["path"]);
            let Some((list, rest)) = path
                .strip_prefix("song/tracks/")
                .map(|r| ("song/tracks/", r))
                .or_else(|| path.strip_prefix("song/return_tracks/").map(|r| ("song/return_tracks/", r)))
            else {
                continue;
            };
            let (i, rest) = rest.split_once('/').map_or((rest, String::new()), |(i, r)| (i, format!("/{r}")));
            let i: usize = i.parse()?;
            let i = if list == "song/tracks/" { moved(i, from, many, to) } else { i };
            for (field, v) in [("input_routing_type", json!(now)), ("input_routing_channel", e["channel"].clone())] {
                live.op(json!({"op": "route", "path": format!("{list}{i}{rest}"), "field": field, "name": v}))
                    .with_context(|| format!("something listened to {name:?} and could not be connected again"))?;
            }
        }
        Ok((many, to))
    }

    pub fn arrange_tracks(live: &mut Live, p: &ArrangeTracks) -> Result<Value> {
        let s = open()?;
        quiet(&s)?;
        if live.get("song/is_playing")? == true {
            bail!("Live is playing; stop it first");
        }
        let mut number = |w: &Which| -> Result<usize> {
            let t = track(live, w)?;
            t.path
                .strip_prefix("song/tracks/")
                .with_context(|| format!("{:?} is not a normal track", t.name))?
                .parse()
                .context("no such track")
        };
        let mut at = p.tracks.iter().map(&mut number).collect::<Result<Vec<_>>>()?;
        let mut target = match (&p.before, &p.new_group) {
            (Some(w), None) => number(w)?,
            (None, Some(name)) => {
                // Live's menu can only be given one track. So the last one makes the group and the others move in.
                let last = at.pop().context("which tracks?")?;
                let had = count(live)?;
                select(&s, live, &format!("song/tracks/{last}"), true)?;
                s.choose_keys("Ctrl+G")?;
                s.settle(Duration::from_secs(10));
                if count(live)? != had + 1 {
                    bail!("Live did not make a group");
                }
                live.op(set(format!("song/tracks/{last}"), "name", name.clone()))?;
                for i in at.iter_mut().filter(|i| **i >= last) {
                    *i += 1;
                }
                last + 1
            }
            _ => bail!("give either before or new_group"),
        };
        if at.contains(&target) {
            bail!("a track cannot go in front of itself");
        }
        for n in 0..at.len() {
            let (from, before) = (at[n], target);
            let (many, to) = move_one(&s, live, from, before, n == 0 && p.new_group.is_none())?;
            for i in at.iter_mut() {
                *i = moved(*i, from, many, to);
            }
            target = to + many;
        }
        let now = live.list("song/tracks", &["name", "group_track.name"])?;
        Ok(json!({"tracks now": now.iter().enumerate().map(|(i, t)| {
            if t["group_track.name"].is_null() { json!([i + 1, t["name"]]) } else { json!([i + 1, t["name"], format!("in {}", text(&t["group_track.name"]))]) }
        }).collect::<Vec<_>>()}))
    }

    fn new_windows(s: &Screen, before: &[Window]) -> Vec<Window> {
        let mut all = s.windows();
        all.retain(|w| !before.iter().any(|b| b.is(w)));
        all
    }

    /// Freezing, bouncing and the like show a progress bar in a window of their own.
    fn wait_for_progress(s: &Screen, before: &[Window]) -> Value {
        let start = Instant::now();
        loop {
            let now = after(s);
            let busy = new_windows(s, before)
                .iter()
                .any(|w| s.items(w).is_ok_and(|i| i.iter().any(|i| i.kind == "progress")));
            if !busy || start.elapsed() > Duration::from_secs(1200) {
                return now;
            }
            sleep(Duration::from_millis(300));
        }
    }

    pub fn edit_time(live: &mut Live, p: &EditTime) -> Result<Value> {
        let s = open()?;
        quiet(&s)?;
        let old = live.fields(
            "song",
            &["loop_start", "loop_length", "is_playing", "last_event_time", "song_length"],
        )?;
        if old["is_playing"] == true {
            bail!("Live is playing; stop it first");
        }
        live.ops(vec![
            call("app/view", "show_view", json!(["Arranger"])),
            call("app/view", "focus_view", json!(["Arranger"])),
        ])?;
        // For inserting: empty time from behind the end, put in where it is wanted. Live only selects within the song,
        // so a clip on a track of our own makes it longer for a moment if need be.
        let behind = (old["last_event_time"].as_f64().unwrap_or(0.0) / 4.0).ceil() * 4.0 + 64.0;
        let longer = matches!(p.action, TimeAction::Insert) && behind + p.beats >= old["song_length"].as_f64().unwrap_or(0.0);
        let helper = count(live)?;
        if longer {
            live.op(call("song", "create_midi_track", json!([-1])))?;
            live.op(call(
                format!("song/tracks/{helper}"),
                "create_midi_clip",
                json!([behind + p.beats + 16.0, 4.0]),
            ))?;
        }
        let mut select = |from: f64| -> Result<()> {
            loop_at(live, from, p.beats)?;
            s.choose_keys("Ctrl+Shift+L").map(|_| ())
        };
        let mut work = || -> Result<f64> {
            Ok(match p.action {
                TimeAction::Delete => {
                    select(p.from)?;
                    s.choose_keys("Ctrl+Shift+Del")?;
                    -p.beats
                }
                TimeAction::Duplicate => {
                    select(p.from)?;
                    s.choose_keys("Ctrl+Shift+D")?;
                    p.beats
                }
                TimeAction::Insert => {
                    select(behind)?;
                    s.choose_keys("Ctrl+Shift+C")?;
                    select(p.from)?;
                    s.choose_keys("Ctrl+Shift+V")?;
                    p.beats
                }
            })
        };
        let moved = work();
        s.settle(Duration::from_secs(20));
        if longer {
            live.op(call("song", "delete_track", json!([helper])))?;
        }
        if moved.is_err() {
            loop_at(
                live,
                old["loop_start"].as_f64().unwrap_or(0.0),
                old["loop_length"].as_f64().unwrap_or(4.0),
            )?;
        }
        let moved = moved?;
        let start = old["loop_start"].as_f64().unwrap_or(0.0);
        let start = if start >= p.from { (start + moved).max(0.0) } else { start };
        loop_at(live, start, old["loop_length"].as_f64().unwrap_or(4.0))?;
        let end = live.get("song/last_event_time")?;
        Ok(json!({"arrangement ended at": old["last_event_time"], "ends now at": end}))
    }

    pub fn open_set(p: &OpenSet) -> Result<Value> {
        let s = open()?;
        quiet(&s)?;
        if let Some(f) = &p.file
            && !(f.is_absolute() && f.is_file() && f.extension().is_some_and(|e| e.eq_ignore_ascii_case("als")))
        {
            bail!("there is no set {}", f.display());
        }
        if s.unsaved() {
            bail!("the open set has changes that are not saved; `save` it first, or ask the person");
        }
        let before = std::fs::read(bridge::session_file()?).ok();
        s.choose_keys(if p.file.is_some() { "Ctrl+O" } else { "Ctrl+N" })?;
        if let Some(f) = &p.file {
            s.name_file(f)?;
        }
        // With another set Live starts the script anew, and with it comes a new session file.
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(120) {
            sleep(Duration::from_millis(300));
            if let Some(says) = s.notice() {
                bail!("Live asks: {says}. Answer it with `press`.");
            }
            if std::fs::read(bridge::session_file()?)
                .ok()
                .is_some_and(|now| Some(&now) != before.as_ref())
                && let Ok(set) = Live::connect(true).and_then(|mut l| l.fields("song", &["name", "file_path", "tempo", "song_length"]))
            {
                return Ok(json!({"opened": set}));
            }
        }
        bail!("the set is still loading; look with `screen`")
    }

    pub fn menu(p: &Menu) -> Result<Value> {
        let s = open()?;
        let Some(c) = &p.command else {
            let want = p.search.as_deref().unwrap_or_default().to_lowercase();
            let all = s.commands()?;
            let shown = all.iter().filter(|c| c.path.to_lowercase().contains(&want)).map(|c| {
                let mut t = c.path.clone();
                for (yes, more) in [
                    (!c.keys.is_empty(), format!("  [{}]", c.keys)),
                    (c.checked, " (on)".into()),
                    (!c.enabled, " (grey)".into()),
                ] {
                    if yes {
                        t.push_str(&more);
                    }
                }
                t
            });
            return Ok(json!({"commands": shown.collect::<Vec<_>>()}));
        };
        quiet(&s)?;
        let before = s.windows();
        if let Some(w) = &p.track {
            let mut live = Live::connect(false)?;
            let t = track(&mut live, w)?;
            select(&s, &mut live, &t.path, true)?;
        }
        let c = s.choose(c)?;
        Ok(json!({"chose": c.path, "windows": wait_for_progress(&s, &before)}))
    }

    pub fn clip_menu(live: &mut Live, track: &str, clip: &str, menu: &str, value: &str) -> Result<()> {
        let s = open()?;
        quiet(&s)?;
        let pick = |field: &str, path: &str| json!({"op": "set", "path": "song/view", "field": field, "value": {"path": path}});
        live.ops(vec![
            pick("selected_track", track),
            pick("detail_clip", clip),
            call("app/view", "show_view", json!(["Detail/Clip"])),
        ])?;
        sleep(Duration::from_millis(400));
        let step = Step {
            name: menu.into(),
            inside: None,
            nth: None,
            value: Some(value.into()),
            on: None,
        };
        one(&s, None, &step, &mut vec![])
    }

    pub fn on_clip(live: &mut Live, track: &str, slot: usize, command: &str, dialog: &[(&str, Option<bool>)]) -> Result<Value> {
        let s = open()?;
        quiet(&s)?;
        let was = live.get("app/view/focused_document_view")?;
        let place = format!("{track}/clip_slots/{slot}");
        let pick = |field: &str, path: &str| json!({"op": "set", "path": "song/view", "field": field, "value": {"path": path}});
        live.ops(vec![
            pick("selected_track", track),
            call("app/view", "show_view", json!(["Session"])),
            pick("highlighted_clip_slot", &place),
            call("app/view", "focus_view", json!(["Session"])),
        ])?;
        sleep(Duration::from_millis(300));
        let before = s.windows();
        let work = || -> Result<Value> {
            s.choose(command)?;
            after(&s);
            for (name, on) in dialog {
                let step = Step {
                    name: (*name).into(),
                    inside: None,
                    nth: None,
                    value: None,
                    on: *on,
                };
                if let Err(e) = one(&s, None, &step, &mut vec![]) {
                    if let Some(w) = s.dialog() {
                        let all = s.items(&w)?;
                        let _ = find(&all, "Cancel", None, 0, &["button"]).and_then(|i| i.press());
                    }
                    return Err(e.context(format!("in the dialog of {command:?}")));
                }
            }
            Ok(wait_for_progress(&s, &before))
        };
        let done = work();
        if was == "Arranger" && s.dialog().is_none() {
            live.op(call("app/view", "focus_view", json!(["Arranger"])))?;
        }
        done
    }

    pub fn look(p: &Look) -> Result<(String, Option<String>)> {
        let s = open()?;
        let w = front(&s, p.window.as_ref())?;
        let all = s.items(&w)?;
        let part = match &p.inside {
            None => &all[..],
            Some(i) => below(&all, i)?,
        };
        let want = p.search.as_deref().unwrap_or_default().to_lowercase();
        let top = part.first().map_or(0, |i| i.depth);
        let mut lines = vec![];
        let mut hidden = 0;
        for i in part {
            // Nameless groups only make the list longer.
            let something = !i.name.trim().is_empty() || !i.value.is_empty();
            if !something || !(i.name.to_lowercase().contains(&want) || i.value.to_lowercase().contains(&want)) {
                continue;
            }
            if lines.len() == LINES {
                hidden += 1;
                continue;
            }
            lines.push(format!(
                "{}{}",
                "  ".repeat(if want.is_empty() { i.depth - top } else { 0 }),
                i.show()
            ));
        }
        let mut text = format!("window {:?}\n{}", w.title, lines.join("\n"));
        if hidden > 0 {
            text.push_str(&format!("\n... and {hidden} more; use `inside` or `search`"));
        }
        let others: Vec<String> = s
            .windows()
            .iter()
            .filter(|o| o.title != w.title)
            .map(|o| format!("{:?}", o.title))
            .collect();
        if !others.is_empty() {
            text.push_str(&format!("\nother windows: {}", others.join(", ")));
        }
        let picture = match p.picture {
            Some(true) => Some(base64::engine::general_purpose::STANDARD.encode(s.picture(&w, 1568)?.0)),
            _ => None,
        };
        Ok((text, picture))
    }

    pub fn press(p: &Press) -> Result<Value> {
        let s = open()?;
        let mut done = vec![];
        for (n, step) in p.steps.iter().enumerate() {
            one(&s, p.window.as_ref(), step, &mut done)
                .map_err(|e| e.context(format!("step {} of {} did not work ({} done before)", n + 1, p.steps.len(), n)))?;
        }
        Ok(json!({"done": done, "windows": after(&s)}))
    }

    fn one(s: &Screen, which: Option<&Which>, step: &Step, done: &mut Vec<String>) -> Result<()> {
        let w = front(s, which)?;
        let all = s.items(&w)?;
        let kinds: &[&str] = match (&step.value, step.on) {
            (Some(_), _) => &["field", "slider", "number", "menu"],
            (None, Some(_)) => &["switch", "button"],
            _ => &[],
        };
        let mut i = find(&all, &step.name, step.inside.as_deref(), step.nth.unwrap_or(0), kinds);
        if i.is_err() && step.value.is_some() && step.nth.is_none() {
            // A menu one can also type in shows up twice; the field is the one that takes any text.
            i = find(&all, &step.name, step.inside.as_deref(), 0, &["field"]).or(i);
        }
        let i = i?;
        match (&step.value, step.on) {
            (Some(v), _) if i.kind == "menu" => {
                if i.value.eq_ignore_ascii_case(v) {
                    done.push(format!("{} was already {v}", i.name));
                    return Ok(());
                }
                choose(s, i, v)?;
                done.push(format!("{} = {v}", i.name));
            }
            (Some(v), _) if w.asks_for_file() && NAME_FIELDS.iter().any(|n| i.id == n.to_string()) => {
                s.type_name(&w, v)?;
                done.push(format!("{} = {v}", i.name));
            }
            (Some(v), _) => {
                i.write(v)?;
                done.push(format!("{} = {}", i.name, i.current_value().unwrap_or_else(|| v.clone())));
            }
            // In some dialogs the switches are buttons that say On or Off.
            (None, Some(on)) => match i.on.or(match i.value.to_lowercase().as_str() {
                "on" => Some(true),
                "off" => Some(false),
                _ => None,
            }) {
                None => bail!("{:?} is not a switch", i.name),
                Some(now) if now == on => done.push(format!("{} was already {}", i.name, if on { "on" } else { "off" })),
                Some(_) => {
                    i.press()?;
                    done.push(format!("{} {}", i.name, if on { "on" } else { "off" }));
                }
            },
            (None, None) if !w.main && is_question(&all) => {
                s.answer(&w, i)?;
                done.push(format!("answered {:?}", i.name));
            }
            (None, None) if i.kind == "row" => done.push(format!("{} {:?}", s.with_focus(|| i.press())?, i.name)),
            (None, None) => done.push(format!("{} {:?}", i.press()?, i.name)),
        }
        sleep(Duration::from_millis(60));
        s.settle(Duration::from_secs(4));
        Ok(())
    }

    /// Opens a menu and chooses from it. Live shows the entries in a window of their own, and answers nobody while it
    /// is open, so it is closed again if the entry is not there.
    fn choose(s: &Screen, menu: &Item, wanted: &str) -> Result<()> {
        let before = s.windows();
        menu.expand(true)?;
        let start = Instant::now();
        let mut known: Vec<String> = vec![];
        while known.is_empty() && start.elapsed() < Duration::from_secs(3) {
            sleep(Duration::from_millis(100));
            for w in &new_windows(s, &before) {
                let entries = s.items(w)?;
                let entries: Vec<&Item> = entries.iter().filter(|i| ["menu item", "row"].contains(&i.kind)).collect();
                if let Some(i) = entries.iter().find(|i| i.name.trim().eq_ignore_ascii_case(wanted.trim())) {
                    i.press()?;
                    return Ok(());
                }
                known.extend(entries.iter().map(|i| i.name.clone()));
            }
        }
        let _ = menu.expand(false);
        s.settle(Duration::from_secs(2));
        bail!("{:?} has no {wanted:?}; it has: {}", menu.name, known.join(", "))
    }

    /// Nothing may be written over by accident, and Windows' own question about it would be in the way.
    fn free(file: &Path, ends: &[&str]) -> Result<()> {
        usable(file, ends)?;
        if file.exists() {
            bail!("{} is already there", file.display());
        }
        Ok(())
    }

    /// The files that are already there and that an export would write over. Live only asks about the first of these.
    pub fn in_the_way(file: &Path, mp3: bool, several: bool) -> Result<Vec<PathBuf>> {
        let lower = |f: &Path| f.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let end = file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let stem = file.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
        let ends = if mp3 { vec![end, "mp3".to_owned()] } else { vec![end] };
        let mut found: Vec<PathBuf> = std::fs::read_dir(file.parent().context("that path has no folder")?)?
            .flatten()
            .map(|e| e.path())
            .filter(|f| {
                let name = lower(f);
                // Several tracks: Live puts a space and the name of the track behind the name of the file.
                ends.iter()
                    .filter_map(|e| name.strip_suffix(&format!(".{e}")))
                    .any(|n| n == stem || several && n.starts_with(&format!("{stem} ")))
            })
            .collect();
        found.sort();
        Ok(found)
    }

    fn usable(file: &Path, ends: &[&str]) -> Result<()> {
        let end = file.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !file.is_absolute() || !ends.contains(&end.as_str()) {
            bail!(
                "give a full path that ends in {}",
                ends.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", ")
            );
        }
        let folder = file.parent().context("that path has no folder")?;
        if !folder.is_dir() {
            bail!("there is no folder {}", folder.display());
        }
        Ok(())
    }

    fn quiet(s: &Screen) -> Result<()> {
        match s.dialog() {
            Some(w) => bail!("a dialog is open: {}. Answer it first with `press`.", json!(words(s, &w))),
            None => Ok(()),
        }
    }

    pub fn save(live: &mut Live, p: &Save) -> Result<Value> {
        let s = open()?;
        quiet(&s)?;
        let now = live.get("song/file_path")?.as_str().unwrap_or_default().to_owned();
        let to = match (&p.as_file, &p.copy) {
            (Some(_), Some(_)) => bail!("give either as_file or copy"),
            (Some(f), None) => {
                free(f, &["als"])?;
                s.choose_keys("Ctrl+Shift+S")?;
                f.clone()
            }
            (None, Some(f)) => {
                free(f, &["als"])?;
                s.choose_below("Ctrl+Shift+S")?;
                f.clone()
            }
            (None, None) if now.is_empty() => bail!("this set has never been saved; give as_file"),
            (None, None) => {
                // Live does not write the file when nothing has changed.
                if !s.unsaved() {
                    return Ok(json!({"saved": now, "note": "nothing had changed since it was last saved"}));
                }
                s.choose_keys("Ctrl+S")?;
                let start = Instant::now();
                while s.unsaved() {
                    if start.elapsed() > Duration::from_secs(20) || s.dialog().is_some() {
                        return Ok(json!({"saved": false, "windows": windows(&s)}));
                    }
                    sleep(Duration::from_millis(100));
                }
                return Ok(json!({"saved": now}));
            }
        };
        s.name_file(&to)?;
        let left = after(&s);
        // Live puts a set that is saved outside a project into a new project folder of the same name.
        let name = to.file_name().unwrap_or_default();
        let inside = to
            .with_file_name(format!("{} Project", to.file_stem().unwrap_or_default().to_string_lossy()))
            .join(name);
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            if let Some(f) = [&to, &inside].into_iter().find(|f| f.is_file()) {
                return Ok(json!({"saved": f}));
            }
            sleep(Duration::from_millis(200));
        }
        Ok(json!({"saved": false, "windows": left}))
    }

    /// Flips one of the export dialog's switches to where it should be. They are buttons that say On or Off.
    fn switch(items: &[Item], id: &str, on: bool) -> Result<()> {
        let i = by_id(items, id)?;
        if i.enabled && i.value.eq_ignore_ascii_case("on") != on {
            i.press()?;
            sleep(Duration::from_millis(80));
        }
        Ok(())
    }

    fn pick(s: &Screen, w: &Window, id: &str, wanted: &str) -> Result<()> {
        let items = s.items(w)?;
        let i = by_id(&items, id)?;
        if !i.value.eq_ignore_ascii_case(wanted) {
            choose(s, i, wanted)?;
            sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    fn what(p: &Export) -> &str {
        match p.what.as_deref().unwrap_or("Main") {
            w if ["all", "all tracks", "every track"].contains(&w.to_lowercase().as_str()) => "All Individual Tracks",
            w => w,
        }
    }

    pub fn export(live: &mut Live, p: &Export) -> Result<Value> {
        let s = open()?;
        quiet(&s)?;
        usable(&p.file, &["wav", "aif", "aiff", "flac", "mp3"])?;
        let several = ["all individual tracks", "selected tracks only"].contains(&what(p).to_lowercase().as_str());
        let old = in_the_way(&p.file, p.mp3 == Some(true), several)?;
        if !old.is_empty() && p.replace != Some(true) {
            let names: Vec<String> = old.iter().map(|f| f.display().to_string()).collect();
            bail!(
                "already there, and would be written over: {}. Choose another name, or say replace.",
                names.join(", ")
            );
        }
        let folder = p.file.parent().context("that path has no folder")?;
        let end = p.file.extension().unwrap_or_default().to_string_lossy().to_lowercase();
        let song = live.fields("song", &["loop_start", "loop_length", "loop", "song_length", "is_playing"])?;
        if song["is_playing"] == true {
            bail!("Live is playing. Stop it first (someone may be listening).");
        }
        // Live exports the selected time, and its menu can select the loop.
        let from = p.from.unwrap_or(0.0);
        let beats = match p.beats {
            Some(b) => b,
            None => last_beat(live)? - from,
        };
        if from < 0.0 || beats <= 0.0 {
            bail!("from must be 0 or more and beats above 0");
        }
        live.ops(vec![
            set("song", "loop_start", 0.0),
            set("song", "loop_length", beats),
            set("song", "loop_start", from),
        ])?;
        let before = s.windows();
        let opened = s
            .choose("Navigate > Arrangement View")
            .or_else(|_| s.choose_keys("Alt+2"))
            .and_then(|_| {
                s.settle(Duration::from_secs(3));
                s.choose_keys("Ctrl+Shift+L")?;
                s.settle(Duration::from_secs(3));
                s.choose_keys("Ctrl+Shift+R")
            });
        let done = opened.and_then(|_| fill_in(&s, p, &end));
        let start = Instant::now();
        // Live shows its progress in a window of its own and answers nobody until it is done.
        while done.is_ok() && start.elapsed() < Duration::from_secs(3600) {
            sleep(Duration::from_millis(300));
            if s.settle(Duration::from_secs(2)) && new_windows(&s, &before).is_empty() {
                break;
            }
            if let Some(w) = s.dialog() {
                let items = s.items(&w).unwrap_or_default();
                if is_question(&items) && !items.iter().any(|i| i.kind == "progress") && start.elapsed() > Duration::from_secs(3) {
                    return Ok(json!({"exported": false, "windows": windows(&s)}));
                }
            }
        }
        let back = vec![
            set("song", "loop_start", 0.0),
            set("song", "loop_length", song["loop_length"].clone()),
            set("song", "loop_start", song["loop_start"].clone()),
        ];
        let restored = live.ops(back);
        done?;
        restored?;
        let stem = p.file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let since = start.elapsed() + Duration::from_secs(30);
        let mut files: Vec<PathBuf> = std::fs::read_dir(folder)?
            .flatten()
            .map(|e| e.path())
            .filter(|f| f.file_stem().is_some_and(|n| n.to_string_lossy().starts_with(&stem)) && !f.extension().is_some_and(|e| e == "asd"))
            .filter(|f| {
                f.metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|age| age < since)
            })
            .collect();
        files.sort();
        if files.is_empty() {
            bail!("Live finished, but there is no new file in {}", folder.display());
        }
        let shown: Vec<Value> = files
            .iter()
            .map(|f| {
                let mut v = json!({"file": f});
                if f.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"))
                    && let Ok(m) = Sound::read(f, 0.0, None).and_then(|s| s.measure())
                {
                    v["sound"] = m.show();
                }
                v
            })
            .collect();
        Ok(json!({"exported": shown, "from beat": from, "beats": beats}))
    }

    /// Where the last clip ends.
    fn last_beat(live: &mut Live) -> Result<f64> {
        let tracks = live.list("song/tracks", &["arrangement_clips[].end_time"])?;
        let ends = tracks
            .iter()
            .filter_map(|t| t["arrangement_clips[].end_time"].as_array())
            .flatten()
            .filter_map(Value::as_f64);
        let last = ends.fold(0.0, f64::max);
        if last <= 0.0 {
            bail!("the arrangement is empty");
        }
        Ok(last)
    }

    fn fill_in(s: &Screen, p: &Export, end: &str) -> Result<()> {
        const SETUP: &str = "Base.FileTypeOptionsBox.FileTypeOptionsCardView.";
        let start = Instant::now();
        let w = loop {
            if let Some(w) = s.dialog()
                && s.items(&w).is_ok_and(|i| by_id(&i, "Base.RenderedTrack").is_ok())
            {
                break w;
            }
            if start.elapsed() > Duration::from_secs(10) {
                bail!("Live did not open its export window");
            }
            sleep(Duration::from_millis(100));
        };
        let set_up = || -> Result<()> {
            pick(s, &w, "Base.RenderedTrack", what(p))?;
            if let Some(r) = p.sample_rate {
                pick(s, &w, "Base.SampleRateBox.SampleRate", &r.to_string())?;
            }
            let only_mp3 = end == "mp3";
            let items = s.items(&w)?;
            switch(&items, "Base.EncodePcmBox.EncodePcm", !only_mp3)?;
            switch(&items, "Base.EncodeMp3Box.EncodeMp3", only_mp3 || p.mp3 == Some(true))?;
            switch(&items, "Base.NormalizeBox.Normalize", p.normalize.unwrap_or(false))?;
            switch(&items, "Base.RenderAsLoopBox.RenderAsLoop", p.as_loop.unwrap_or(false))?;
            switch(&items, "Base.RenderStemsBox.RenderStems", p.with_main_effects.unwrap_or(false))?;
            switch(&items, "Base.ConvertToMonoBox.ConvertToMono", false)?;
            switch(&items, "Base.AnalysisFileBox.CreateAnalysisFile", false)?;
            if !only_mp3 {
                let kind = match end {
                    "wav" => "WAV",
                    "flac" => "FLAC",
                    _ => "AIFF",
                };
                pick(s, &w, "Base.FileTypeBox.FileType", kind)?;
                pick(s, &w, &format!("{SETUP}BitDepthBox.BitDepth"), &p.bits.unwrap_or(24).to_string())?;
            }
            // Live's own button has no number: it is the last but one, before Cancel.
            let items = s.items(&w)?;
            let buttons: Vec<&Item> = items.iter().filter(|i| i.kind == "button").collect();
            buttons
                .iter()
                .rev()
                .nth(1)
                .context("the export window has no button to start")?
                .press()?;
            if p.file.exists() {
                // Only now, when everything else has worked. Windows would ask about it.
                std::fs::remove_file(&p.file).with_context(|| format!("cannot replace {}", p.file.display()))?;
            }
            s.name_file(&p.file)
        };
        set_up().inspect_err(|_| {
            // Do not leave the window open: Live would answer nobody.
            if let Some(w) = s.dialog()
                && let Ok(items) = s.items(&w)
                && let Some(b) = items.iter().rev().find(|i| i.kind == "button" && i.name == "Cancel")
            {
                let _ = b.press();
            }
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::work::{in_the_way, moved};

    #[test]
    fn tracks_are_followed_when_one_moves() {
        let after = |order: &[&str], from, many, to| {
            let mut now = vec![""; order.len()];
            for (i, t) in order.iter().enumerate() {
                now[moved(i, from, many, to)] = t;
            }
            now.join("")
        };
        assert_eq!(after(&["a", "b", "c", "d"], 0, 1, 2), "bcad");
        assert_eq!(after(&["a", "b", "c", "d"], 3, 1, 0), "dabc");
        assert_eq!(after(&["a", "G", "x", "d"], 1, 2, 0), "Gxad", "a group with one track in it");
        assert_eq!(after(&["G", "x", "c", "d"], 0, 2, 1), "cGxd");
    }
    #[test]
    fn an_export_sees_every_file_it_would_write_over() {
        let folder = std::env::temp_dir().join(format!("liveset-mcp test {}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["Song.wav", "Song Bass.wav", "Song.mp3", "Songs.wav", "Song Bass.txt", "Other.wav"] {
            std::fs::write(folder.join(name), "").unwrap();
        }
        let names = |file: &str, mp3, several| -> Vec<String> {
            let found = in_the_way(&folder.join(file), mp3, several).unwrap();
            found
                .iter()
                .map(|f| f.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        };
        let seen = (
            names("song.wav", false, false),
            names("song.wav", true, true),
            names("New.wav", true, true),
        );
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(seen.0, ["Song.wav"]);
        assert_eq!(seen.1, ["Song Bass.wav", "Song.mp3", "Song.wav"]);
        assert!(seen.2.is_empty());
    }
}
