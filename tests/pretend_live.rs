//! The whole program against a pretend Live: a small server that speaks the bridge's language.
//! The real thing needs a running Live, which no build machine has.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};

const SECRET: &str = "a secret only this test knows";

struct Pretend {
    session: std::path::PathBuf,
    heard: Arc<Mutex<Vec<Value>>>,
}

impl Pretend {
    fn start(name: &str) -> Self {
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let session = std::env::temp_dir().join(format!("liveset-mcp-test-{name}-{}.json", std::process::id()));
        std::fs::write(
            &session,
            json!({"port": server.local_addr().unwrap().port(), "secret": SECRET}).to_string(),
        )
        .unwrap();
        let heard = Arc::new(Mutex::new(vec![]));
        let log = heard.clone();
        std::thread::spawn(move || {
            for client in server.incoming().flatten() {
                let mut lines = BufReader::new(client.try_clone().unwrap()).lines();
                let mut client = client;
                if lines.next().and_then(Result::ok).as_deref() != Some(SECRET) {
                    continue;
                }
                for line in lines.map_while(Result::ok) {
                    let request: Value = serde_json::from_str(&line).unwrap();
                    log.lock().unwrap().push(request.clone());
                    let answer = match request["ops"].as_array() {
                        Some(ops) => ops.iter().map(reply).collect::<Result<Vec<_>, _>>().map(Value::from),
                        None => reply(&request),
                    };
                    let answer = answer.map_or_else(|e| json!({"error": e}), |r| json!({"result": r}));
                    writeln!(client, "{answer}").unwrap();
                }
            }
        });
        Self { session, heard }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_liveset-mcp"))
            .args(args)
            .env("LIVESET_MCP_SESSION", &self.session)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    fn call(&self, tool: &str, args: Value) -> Result<Value, String> {
        let out = self.run(&["call", tool, &args.to_string()]);
        if out.status.success() {
            Ok(serde_json::from_slice(&out.stdout).unwrap())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
        }
    }

    /// Everything that was asked to change.
    fn changes(&self) -> Vec<Value> {
        let all = self.heard.lock().unwrap();
        all.iter()
            .flat_map(|r| r["ops"].as_array().cloned().unwrap_or_else(|| vec![r.clone()]))
            .filter(|o| !["get", "list", "text", "notes", "hello"].contains(&o["op"].as_str().unwrap()))
            .collect()
    }
}

impl Drop for Pretend {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.session);
    }
}

/// A volume knob: 0 to 1, shown from -60 to +6 dB, on a curve the program is not told about.
fn volume_text(v: f64) -> String {
    if v == 0.0 {
        "-inf dB".into()
    } else {
        format!("{:.1} dB", 6.0 - 66.0 * (1.0 - v).powf(1.5))
    }
}

fn reply(o: &Value) -> Result<Value, String> {
    let path = o["path"].as_str().unwrap_or_default();
    Ok(match (o["op"].as_str().unwrap(), path) {
        ("hello", _) => json!({"bridge": "0.1.0", "live": "12.4.0"}),
        ("list", "song/tracks") => json!([{"name": "Kick"}, {"name": "Bass"}]),
        ("list", "song/return_tracks") => json!([{"name": "A-Reverb"}]),
        ("get", "song/master_track/name") => json!("Main"),
        ("list", "song/tracks/1/arrangement_clips") => json!([{"name": "Verse"}, {"name": "Drop"}]),
        ("notes", "song/tracks/1/arrangement_clips/1") => json!([[42, 0.0, 0.5, 100.0, false, 1.0], [60, 1.0, 1.0, 80.0, false, 0.5]]),
        ("get", "song/tracks/1/arrangement_clips/1") => json!({"name": "Drop", "is_midi_clip": true, "length": 8.0}),
        ("get", "song/tracks/0/mixer_device/volume") => {
            json!({"name": "Track Volume", "min": 0.0, "max": 1.0, "value": 0.85, "value_items": null, "@text": "0.0 dB"})
        }
        ("text", "song/tracks/0/mixer_device/volume") => o["values"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| volume_text(v.as_f64().unwrap()))
            .collect(),
        ("list", "song/tracks/0/mixer_device/sends") => json!([]),
        ("get", "song/tracks/0") => json!({"name": "Kick"}),
        ("set" | "call" | "add_notes" | "remove_notes", _) => json!(true),
        (op, path) => return Err(format!("the pretend Live does not know {op} {path}")),
    })
}

#[test]
fn a_volume_in_decibels_finds_the_right_knob_position() {
    let live = Pretend::start("volume");
    live.call("mixer", json!({"track": "kick", "volume_db": -6.0})).unwrap();
    let set = &live.changes()[0];
    assert_eq!(
        (&set["path"], &set["field"]),
        (&json!("song/tracks/0/mixer_device/volume"), &json!("value"))
    );
    assert_eq!(volume_text(set["value"].as_f64().unwrap()), "-6.0 dB");
}

#[test]
fn notes_are_read_and_written_by_name() {
    let live = Pretend::start("notes");
    let got = live.call("read_notes", json!({"track": "Bass", "clip": "Drop"})).unwrap();
    assert_eq!(
        got["notes"],
        json!([["F#1", 0.0, 0.5, 100.0], ["C3", 1.0, 1.0, 80.0, {"probability": 0.5}]])
    );
    let done = live
        .call(
            "write_notes",
            json!({"track": 2, "clip": 2, "replace": [0, 4], "notes": [{"pitch": "A1", "start": 0, "length": 1}]}),
        )
        .unwrap();
    assert_eq!(done, json!({"added": 1, "removed": 2}));
    let changes = live.changes();
    assert_eq!(changes[0]["op"], "remove_notes");
    assert_eq!(changes[1]["notes"], json!([[45, 0.0, 1.0, 100.0, false, 1.0]]));
}

#[test]
fn mistakes_come_back_as_helpful_errors() {
    let live = Pretend::start("mistakes");
    assert!(
        live.call("read_notes", json!({"track": "Trumpet", "clip": 1}))
            .unwrap_err()
            .contains("there is: Kick, Bass")
    );
    assert!(
        live.call("read_notes", json!({"trak": "Bass", "clip": 1}))
            .unwrap_err()
            .contains("trak")
    );
    assert!(
        live.call("mixer", json!({"track": "Kick", "volume_db": 40}))
            .unwrap_err()
            .contains("only goes from")
    );
    assert!(live.changes().is_empty());
}

#[test]
fn read_only_means_read_only() {
    let live = Pretend::start("readonly");
    assert!(
        live.run(&["--read-only", "call", "read_notes", r#"{"track":"Bass","clip":"Drop"}"#])
            .status
            .success()
    );
    for (tool, args) in [
        ("mixer", r#"{"track":"Kick","mute":true}"#),
        ("change", r#"{"changes":[{"path":"song","method":"undo"}]}"#),
        ("delete_track", r#"{"track":"Kick"}"#),
    ] {
        let out = live.run(&["--read-only", "call", tool, args]);
        assert!(
            !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("--read-only"),
            "{tool}"
        );
    }
    assert!(live.changes().is_empty());
}

#[test]
fn without_live_it_says_what_to_do() {
    let out = Command::new(env!("CARGO_BIN_EXE_liveset-mcp"))
        .args(["call", "overview"])
        .env("LIVESET_MCP_SESSION", "no such file")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Control Surface"));
}

#[test]
fn it_speaks_mcp_over_standard_input() {
    let live = Pretend::start("mcp");
    let mut p = Command::new(env!("CARGO_BIN_EXE_liveset-mcp"))
        .env("LIVESET_MCP_SESSION", &live.session)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = p.stdin.take().unwrap();
    let mut from = BufReader::new(p.stdout.take().unwrap()).lines();
    let mut ask = |m: Value, answer: bool| -> Value {
        writeln!(to, "{m}").unwrap();
        if answer {
            serde_json::from_str(&from.next().unwrap().unwrap()).unwrap()
        } else {
            Value::Null
        }
    };
    let hello = ask(
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
        true,
    );
    assert_eq!(hello["result"]["serverInfo"]["name"], "liveset-mcp");
    assert!(hello["result"]["instructions"].as_str().unwrap().contains("overview"));
    ask(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), false);
    let tools = ask(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), true);
    let tools = tools["result"]["tools"].as_array().unwrap();
    assert!(tools.len() >= 24);
    assert!(
        tools
            .iter()
            .all(|t| t["description"].as_str().is_some_and(|d| d.len() > 10) && t["inputSchema"]["type"] == "object")
    );
    let r = ask(
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "read_notes", "arguments": {"track": "Bass", "clip": 2}}}),
        true,
    );
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("F#1"));
    drop(ask);
    drop(to);
    assert!(p.wait().unwrap().success());
}
