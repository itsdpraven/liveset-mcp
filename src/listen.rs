//! Letting the assistant hear: tracks are recorded inside Live, silently, and measured.
//!
//! Live's export window cannot be operated by a script. Instead this adds temporary audio
//! tracks that take their input from the tracks in question, records them in session slots
//! while the arrangement plays with the main volume down, and removes them again.

use crate::bridge::{Live, call, set};
use crate::ears::Sound;
use crate::places::{Track, tracks};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

pub struct Wish {
    pub tracks: Vec<Track>,
    pub from: f64,
    pub beats: f64,
    /// Keep the recordings here instead of throwing them away after measuring.
    pub folder: Option<PathBuf>,
    pub audible: bool,
}

/// Only tracks with this name are ever removed again.
const NAME: &str = "liveset-mcp listening ";
const MAIN: &str = "song/master_track/mixer_device/volume";

pub fn listen(live: &mut Live, wish: &Wish) -> Result<Value> {
    if wish.tracks.is_empty() {
        bail!("name at least one track");
    }
    if let Some(f) = &wish.folder {
        std::fs::create_dir_all(f).with_context(|| format!("cannot make the folder {}", f.display()))?;
    }
    let song = live.fields(
        "song",
        &[
            "current_song_time",
            "start_time",
            "clip_trigger_quantization",
            "loop",
            "is_playing",
            "record_mode",
        ],
    )?;
    if song["is_playing"] == true {
        bail!("Live is playing. Stop it first (someone may be listening).");
    }
    // The tempo at that place: it may change on the way. Live needs a moment to get there.
    live.op(set("song", "current_song_time", wish.from))?;
    sleep(Duration::from_millis(200));
    let tempo = live.get("song/tempo")?.as_f64().unwrap_or(120.0);
    // Playing starts a bit earlier: echoes and reverbs fill up, and the recordings have time to start.
    let start = (wish.from - (1.8 * tempo / 60.0).max(4.0)).max(0.0);
    let volume = live.get(&format!("{MAIN}/value"))?;
    let everyone = tracks(live)?;
    let first = everyone.iter().filter(|t| t.path.starts_with("song/tracks/")).count();
    let mine: Vec<String> = (0..wish.tracks.len()).map(|i| format!("song/tracks/{}", first + i)).collect();

    let result = record(live, wish, &everyone, &mine, first, start);

    // Put everything back, also when something went wrong on the way.
    let mut back = vec![call("song", "stop_playing", json!([]))];
    let there = live.list("song/tracks", &["name"])?;
    let temporary = |i: &usize| there[*i]["name"].as_str().is_some_and(|n| n.starts_with(NAME));
    back.extend(
        (first..there.len())
            .rev()
            .filter(temporary)
            .map(|i| call("song", "delete_track", json!([i]))),
    );
    back.push(set("song", "clip_trigger_quantization", song["clip_trigger_quantization"].clone()));
    back.push(set("song", "loop", song["loop"].clone()));
    back.push(set("song", "start_time", song["start_time"].clone()));
    back.push(set("song", "current_song_time", song["current_song_time"].clone()));
    back.push(set(MAIN, "value", volume));
    live.ops(back)
        .context("could not put the set back the way it was; use Live's undo")?;
    let files = result?;

    // Live lets go of the files once the tracks are gone.
    let seconds = wish.beats * 60.0 / tempo;
    let one = |track: &Track, (file, begun): &(PathBuf, f64)| -> Result<Value> {
        let lead = (wish.from - begun).max(0.0) * 60.0 / tempo;
        let kept = match &wish.folder {
            Some(f) => f.join(format!("{}.wav", safe(&track.name))),
            None => std::env::temp_dir().join(format!("liveset-mcp-{}-{}.wav", std::process::id(), safe(&track.name))),
        };
        take(file, &kept)?;
        let heard = Sound::read(&kept, lead, Some(lead + seconds));
        if wish.folder.is_none() {
            let _ = std::fs::remove_file(&kept);
        }
        let heard = heard?;
        if wish.folder.is_some() {
            crate::ears::cut(&kept, lead, lead + seconds)?;
        }
        let mut shown = heard.measure()?.show();
        if wish.folder.is_some() {
            shown["file"] = json!(kept);
        }
        Ok(shown)
    };
    // A few at a time: measuring is quick work for several cores, but a long song takes memory.
    let workers = std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(1, 6));
    let mut out = Map::new();
    let all: Vec<(&Track, &(PathBuf, f64))> = wish.tracks.iter().zip(&files).collect();
    for group in all.chunks(workers) {
        let measured: Vec<Result<Value>> = std::thread::scope(|s| {
            let running: Vec<_> = group.iter().map(|&(t, f)| s.spawn(|| one(t, f))).collect();
            running
                .into_iter()
                .map(|r| r.join().unwrap_or_else(|_| bail!("measuring failed")))
                .collect()
        });
        for ((track, _), m) in group.iter().zip(measured) {
            out.insert(track.name.clone(), m?);
        }
    }
    Ok(json!({"from beat": wish.from, "beats": wish.beats, "tracks": out}))
}

/// Plays from `start` on. Returns the recordings and the beats at which they begin.
fn record(live: &mut Live, wish: &Wish, everyone: &[Track], mine: &[String], first: usize, start: f64) -> Result<Vec<(PathBuf, f64)>> {
    let add = |(i, path): (usize, &String)| {
        [
            call("song", "create_audio_track", json!([-1])),
            set(path, "name", format!("{NAME}{}", i + 1)),
        ]
    };
    live.ops(mine.iter().enumerate().flat_map(add).collect())?;
    if live.list("song/tracks", &["name"])?.len() != first + mine.len() {
        bail!("Live did not add the temporary tracks (Live Intro and Lite allow only a few)");
    }
    let (mut setup, mut channels) = (vec![], vec![]);
    for (path, track) in mine.iter().zip(&wish.tracks) {
        let nth = everyone
            .iter()
            .take_while(|t| t.path != track.path)
            .filter(|t| t.name == track.name)
            .count();
        let channel = if track.path == "song/master_track" {
            "Post FX"
        } else {
            "Post Mixer"
        };
        setup.extend([
            json!({"op": "route", "path": path, "field": "input_routing_type", "name": track.name, "nth": nth}),
            set(path, "current_monitoring_state", 2),
            set(path, "arm", true),
        ]);
        channels.push(json!({"op": "route", "path": path, "field": "input_routing_channel", "name": channel}));
    }
    if !wish.audible {
        setup.push(json!({"op": "set", "path": MAIN, "field": "value", "value": 0.0}));
    }
    // continue_playing would go on from where Live last stopped, whatever current_song_time says;
    // start_playing starts exactly at start_time.
    setup.extend([
        set("song", "loop", false),
        set("song", "back_to_arranger", false),
        set("song", "clip_trigger_quantization", 0),
        set("song", "start_time", start),
        set("song", "current_song_time", start),
    ]);
    live.ops(setup)?;
    // A new input's channels appear a moment after it is chosen.
    let asked = Instant::now();
    while let Err(e) = live.ops(channels.clone()) {
        if asked.elapsed() > Duration::from_secs(3) {
            return Err(e);
        }
        sleep(Duration::from_millis(100));
    }
    let fire = mine.iter().map(|p| call(format!("{p}/clip_slots/0"), "fire", json!([])));
    let play = call("song", "start_playing", json!([]));
    if start > 0.0 {
        live.op(play)?;
        sleep(Duration::from_millis(150));
        live.ops(fire.collect())?;
    } else {
        // Live needs a moment to connect new tracks and is silent until then. Further into the
        // song the extra bar covers that; at the very start there is nothing before it.
        sleep(Duration::from_millis(1500));
        // Play first: firing a slot while Live is stopped would start it wherever it stopped last.
        live.ops(std::iter::once(play).chain(fire).collect())?;
    }
    let until = wish.from + wish.beats + 0.5;
    // Where in the song they really begin: how far the song is, less how far they are.
    let asked = Instant::now();
    let begun =
        loop {
            let mut ops = vec![json!({"op": "get", "path": "song", "fields": ["current_song_time"]})];
            ops.extend(mine.iter().map(
                |p| json!({"op": "get", "path": format!("{p}/clip_slots/0"), "fields": ["clip.is_recording", "clip.playing_position"]}),
            ));
            let now = live.ops(ops)?;
            let song = now[0]["current_song_time"].as_f64().context("Live did not say where it is")?;
            let all: Option<Vec<f64>> = now[1..]
                .iter()
                .map(|c| {
                    c["clip.playing_position"]
                        .as_f64()
                        .filter(|p| *p > 0.0 && c["clip.is_recording"] == true)
                        .map(|p| song - p)
                })
                .collect();
            if let Some(all) = all {
                break all;
            }
            if asked.elapsed() > Duration::from_secs(4) {
                bail!("Live did not start recording, so nothing was measured");
            }
            sleep(Duration::from_millis(30));
        };
    // At the very start of a song they may be a hair late.
    if let Some(b) = begun.iter().find(|b| !(start - 0.01..=wish.from + 0.05).contains(*b)) {
        bail!(
            "Live started recording at beat {b:.2} instead of before {:.2}, so nothing was measured",
            wish.from
        );
    }
    let (mut last, mut moved) = (f64::MIN, Instant::now());
    loop {
        let now = live.get("song/current_song_time")?.as_f64().unwrap_or(0.0);
        if now >= until {
            break;
        }
        if now != last {
            (last, moved) = (now, Instant::now());
        } else if moved.elapsed() > Duration::from_secs(5) {
            bail!("playback stopped at beat {now:.1}, before the end of the part");
        }
        sleep(Duration::from_millis(100));
    }
    live.op(call("song", "stop_playing", json!([])))?;
    let start = Instant::now();
    loop {
        sleep(Duration::from_millis(200));
        let slots = live.ops(
            mine.iter()
                .map(|p| json!({"op": "get", "path": format!("{p}/clip_slots/0"), "fields": ["clip.file_path", "clip.is_recording"]}))
                .collect(),
        )?;
        let done: Option<Vec<PathBuf>> = slots
            .iter()
            .map(|s| {
                (s["clip.is_recording"] == false)
                    .then(|| s["clip.file_path"].as_str().map(PathBuf::from))
                    .flatten()
            })
            .collect();
        match done {
            Some(files) => return Ok(files.into_iter().zip(begun).collect()),
            None if start.elapsed() > Duration::from_secs(15) => bail!("Live did not finish the recordings"),
            None => {}
        }
    }
}

/// Moves a recording once Live has let go of it, with the little analysis file Live puts beside it.
fn take(from: &Path, to: &Path) -> Result<()> {
    let start = Instant::now();
    while let Err(e) = std::fs::copy(from, to) {
        if start.elapsed() > Duration::from_secs(15) {
            return Err(e).with_context(|| format!("cannot read the recording {}", from.display()));
        }
        sleep(Duration::from_millis(150));
    }
    // This is our own recording; Live may still be looking at it for a moment.
    let mut beside = from.as_os_str().to_owned();
    beside.push(".asd");
    for file in [from.to_owned(), beside.into()] {
        for _ in 0..20 {
            if !file.exists() || std::fs::remove_file(&file).is_ok() {
                break;
            }
            sleep(Duration::from_millis(150));
        }
    }
    Ok(())
}

fn safe(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() || " -_+()".contains(c) { c } else { '_' })
        .collect();
    s.trim().to_owned()
}
