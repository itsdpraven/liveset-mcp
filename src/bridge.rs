//! The connection to the small script that runs inside Live (bridge/__init__.py).
//!
//! JSON lines over a socket on this computer. Every tool call opens its own connection:
//! that costs next to nothing and means a restarted Live never leaves a stale one behind.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// The script itself travels inside the program, so `liveset-mcp install` needs no download.
pub const SCRIPT: &str = include_str!("../bridge/__init__.py");

const NOT_THERE: &str = "Ableton Live is not reachable. Start Live, and in Live's Settings under \
Tempo & MIDI (Link, Tempo & MIDI in older versions) choose LivesetMCP as a Control Surface. If it \
is not in that list, run `liveset-mcp install` and restart Live.";

/// Operations of the script that change nothing.
const READS: [&str; 9] = ["hello", "get", "list", "dir", "manual", "notes", "text", "curve", "job"];

fn changes(op: &Value) -> bool {
    !op["op"].as_str().is_some_and(|o| READS.contains(&o))
}

pub fn session_file() -> Result<PathBuf> {
    if let Some(p) = std::env::var_os("LIVESET_MCP_SESSION") {
        return Ok(p.into());
    }
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA is not set")?)
    } else {
        PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join("Library/Application Support")
    };
    Ok(base.join("liveset-mcp").join("session.json"))
}

/// The process number of the Live whose script answers.
#[cfg(windows)]
pub fn process() -> Option<u32> {
    let text = std::fs::read_to_string(session_file().ok()?).ok()?;
    serde_json::from_str::<Value>(&text).ok()?["pid"].as_u64()?.try_into().ok()
}

/// Live switches its window off while a dialog is open, so that nobody changes the set behind it. A script still could,
/// and Live crashes when, for example, a track disappears that the export window shows.
#[cfg(windows)]
fn dialog_open(process: Option<u32>) -> bool {
    process.is_some_and(crate::screen::dialog_open)
}
#[cfg(not(windows))]
fn dialog_open(_: Option<u32>) -> bool {
    false
}

/// The message box Live is showing, if there is one and this system can look.
fn notice() -> Option<String> {
    #[cfg(windows)]
    return crate::screen::Screen::open(process()).ok()?.notice();
    #[cfg(not(windows))]
    None
}

pub struct Live {
    out: TcpStream,
    back: BufReader<TcpStream>,
    read_only: bool,
    process: Option<u32>,
}

impl Live {
    pub fn connect(read_only: bool) -> Result<Self> {
        let text = std::fs::read_to_string(session_file()?).map_err(|_| anyhow!(NOT_THERE))?;
        let s: Value = serde_json::from_str(&text).context("the session file is damaged")?;
        let port = s["port"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
            .context("the session file has no port")?;
        let secret = s["secret"].as_str().context("the session file has no secret")?;
        let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut out = TcpStream::connect_timeout(&to, Duration::from_secs(3)).map_err(|_| anyhow!(NOT_THERE))?;
        out.set_nodelay(true)?;
        out.write_all(format!("{secret}\n").as_bytes())?;
        let back = BufReader::new(out.try_clone()?);
        let process = s["pid"].as_u64().and_then(|p| p.try_into().ok());
        Ok(Self {
            out,
            back,
            read_only,
            process,
        })
    }

    /// Live stops answering while a notice is open or a set loads. A question is answered at once or not
    /// at all; a change (loading a big instrument, say) may take a while.
    fn ask(&mut self, request: Value, patience: u64) -> Result<Value> {
        // In short turns, to notice when Live shows a message and waits for somebody to answer it.
        // On Windows the limit belongs to the handle, so it has to be set on the one that reads.
        self.back.get_ref().set_read_timeout(Some(Duration::from_secs(2)))?;
        let start = Instant::now();
        self.out
            .write_all(format!("{request}\n").as_bytes())
            .context("Live closed the connection")?;
        let mut line = vec![];
        loop {
            match self.back.read_until(b'\n', &mut line) {
                Ok(_) if line.ends_with(b"\n") => break,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if let Some(says) = notice() {
                        bail!("Live is showing a message and waits for an answer: {says}. Answer it with `press`, then try again.");
                    }
                    if start.elapsed().as_secs() >= patience {
                        bail!(
                            "Live did not answer within {patience} seconds. It is probably showing a message that someone has to click away, or loading a set."
                        );
                    }
                }
                _ => bail!("Live closed the connection. If Live was just restarted, try again."),
            }
        }
        let mut answer: Value = serde_json::from_slice(&line).context("Live sent something unreadable")?;
        match answer.get("error").and_then(Value::as_str) {
            Some(e) => bail!("{e}"),
            None => Ok(answer["result"].take()),
        }
    }

    fn allowed(&self, op: &Value) -> Result<()> {
        if self.read_only && changes(op) {
            bail!("liveset-mcp was started with --read-only, so it does not change anything in Live");
        }
        // Answering a dialog is the one change that needs it to be open.
        if changes(op) && op["path"] != "app" && dialog_open(self.process) {
            let what = notice().map(|n| format!(": {n}")).unwrap_or_default();
            bail!(
                "a dialog is open in Live{what}. Finish or cancel it first (`screen` shows it, `press` uses it); changes behind it can crash Live"
            );
        }
        Ok(())
    }

    /// For work that goes around the script inside Live.
    pub fn may_change(&self) -> Result<()> {
        self.allowed(&Value::Null)
    }

    pub fn op(&mut self, op: Value) -> Result<Value> {
        self.allowed(&op)?;
        let patience = if changes(&op) { 90 } else { 12 };
        self.ask(op, patience)
    }

    /// Several operations at once. They happen in the same moment and are one step in Live's undo history.
    pub fn ops(&mut self, ops: Vec<Value>) -> Result<Vec<Value>> {
        if ops.is_empty() {
            return Ok(vec![]);
        }
        ops.iter().try_for_each(|o| self.allowed(o))?;
        let patience = if ops.iter().any(changes) { 90 } else { 12 };
        match self.ask(json!({ "ops": ops }), patience)? {
            Value::Array(v) => Ok(v),
            _ => bail!("Live sent something unexpected"),
        }
    }

    pub fn get(&mut self, path: &str) -> Result<Value> {
        self.op(json!({"op": "get", "path": path}))
    }

    pub fn fields(&mut self, path: &str, fields: &[&str]) -> Result<Value> {
        self.op(json!({"op": "get", "path": path, "fields": fields}))
    }

    /// The same fields for every item of a list.
    pub fn list(&mut self, path: &str, fields: &[&str]) -> Result<Vec<Value>> {
        match self.op(json!({"op": "list", "path": path, "fields": fields}))? {
            Value::Array(v) => Ok(v),
            _ => bail!("{path} is not a list"),
        }
    }
}

pub fn set(path: impl AsRef<str>, field: &str, value: impl Into<Value>) -> Value {
    json!({"op": "set", "path": path.as_ref(), "field": field, "value": value.into()})
}

pub fn call(path: impl AsRef<str>, method: &str, args: Value) -> Value {
    json!({"op": "call", "path": path.as_ref(), "method": method, "args": args})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_silent_live_does_not_block_forever() {
        let server = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let out = TcpStream::connect(server.local_addr().unwrap()).unwrap();
        let _silent = server.accept().unwrap();
        let back = BufReader::new(out.try_clone().unwrap());
        let mut live = Live {
            out,
            back,
            read_only: false,
            process: None,
        };
        let start = Instant::now();
        assert!(live.ask(json!({"op": "hello"}), 1).is_err());
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
