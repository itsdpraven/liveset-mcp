//! Tools that change what is already there: clips, notes, tracks, devices and the song itself.

use super::{Answer, Pitch, Server, Setting, brief, position};
use crate::bridge::{Live, call, set};
use crate::places::{Track, Which, clip, device, knob, slot, text, track};
use crate::{knob as display, pitch};
use anyhow::{Context, Result, bail};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

/// In the order Live counts them.
const LAUNCH: [&str; 15] = [
    "global", "none", "8 bars", "4 bars", "2 bars", "1 bar", "1/2", "1/2T", "1/4", "1/4T", "1/8", "1/8T", "1/16", "1/16T", "1/32",
];
const GRID: [&str; 9] = ["none", "1/4", "1/8", "1/8T", "1/8+T", "1/16", "1/16T", "1/16+T", "1/32"];
const WARP: [&str; 7] = ["beats", "tones", "texture", "repitch", "complex", "rex", "complex pro"];
const MODES: [&str; 4] = ["trigger", "gate", "toggle", "repeat"];
const MONITOR: [&str; 3] = ["in", "auto", "off"];
const PLAYBACK: [&str; 3] = ["classic", "one-shot", "slicing"];
const SLICES: [&str; 4] = ["transients", "beats", "regions", "manual"];

fn choice(what: &str, wanted: &str, all: &[&str]) -> Result<usize> {
    let tidy = |s: &str| s.to_lowercase().replace(['_', ' '], "");
    all.iter()
        .position(|c| tidy(c) == tidy(wanted))
        .with_context(|| format!("{what} is one of: {}", all.join(", ")))
}

fn named(all: &[&str], v: &Value) -> Value {
    v.as_u64().and_then(|i| all.get(i as usize)).map_or(Value::Null, |n| json!(n))
}

fn color(t: &str) -> Result<u32> {
    let t = t.trim().trim_start_matches('#');
    if t.len() != 6 {
        bail!("a color is written like \"#ff8800\"");
    }
    u32::from_str_radix(t, 16).context("a color is written like \"#ff8800\"")
}

fn hex(v: &Value) -> Value {
    v.as_u64().map_or(Value::Null, |c| json!(format!("#{c:06x}")))
}

fn signature(t: &str) -> Result<(u32, u32)> {
    let parts = t
        .split_once('/')
        .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)));
    parts
        .filter(|(a, b)| (1..=99).contains(a) && [1, 2, 4, 8, 16].contains(b))
        .context("a time signature is written like \"3/4\"")
}

/// A start and an end. Live refuses a start behind the old end, so the order matters.
fn range(path: &str, fields: [&str; 2], now: &Value, [from, to]: [f64; 2]) -> Result<[Value; 2]> {
    if to <= from {
        bail!("a range is [start, end], and the end has to be later");
    }
    let (first, last) = (set(path, fields[0], from), set(path, fields[1], to));
    Ok(if now[fields[1]].as_f64().is_some_and(|end| from >= end) {
        [last, first]
    } else {
        [first, last]
    })
}

fn key(path: &str, key: Option<&str>, scale: Option<&str>) -> Result<Vec<Value>> {
    let mut ops = vec![];
    if let Some(k) = key {
        let note = pitch::number(&format!("{}3", k.trim())).context("a key is written like C, F# or Bb")?;
        ops.push(set(path, "root_note", note.rem_euclid(12)));
    }
    ops.extend(scale.map(|s| set(path, "scale_name", s)));
    Ok(ops)
}

fn scale_text(v: &Value) -> String {
    let note = pitch::name(v["root_note"].as_i64().unwrap_or(0) + 60);
    format!("{} {}", note.trim_end_matches(|c: char| c.is_ascii_digit()), text(&v["scale_name"]))
}

/// Waits for something in Live that takes a while and gives its result.
fn finish(live: &mut Live, seconds: f64) -> Result<Value> {
    let start = std::time::Instant::now();
    loop {
        let mut job = live.op(json!({"op": "job"}))?;
        if job["running"] != true {
            return Ok(job["result"].take());
        }
        if start.elapsed().as_secs_f64() > seconds {
            bail!("Live is taking longer than expected; it is at beat {}", job["at"]);
        }
        sleep(Duration::from_millis(100));
    }
}

/// Values of knobs in the arrangement: for every beat, [value, text] of every knob.
fn curve(live: &mut Live, knobs: &[&str], times: &[f64]) -> Result<Value> {
    live.op(json!({"op": "curve", "knobs": knobs, "times": times}))?;
    finish(live, times.len() as f64 * 0.5 + 10.0)
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Quantize {
    /// 1/4, 1/8, 1/8T, 1/8+T, 1/16, 1/16T, 1/16+T or 1/32. T means triplets.
    grid: String,
    /// How far notes move towards the grid, 0 to 1. 1 if left out.
    amount: Option<f64>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WarpMarkers {
    /// [[second in the sound file, beat in the clip], ...]
    add: Option<Vec<[f64; 2]>>,
    /// [[beat where the marker is, beats to move it by], ...]
    shift: Option<Vec<[f64; 2]>>,
    /// Beats of the markers to remove.
    remove: Option<Vec<f64>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditClip {
    track: Which,
    /// Clip number or name in the arrangement (see `track`), or "slot 1" for a session clip.
    clip: Which,
    name: Option<String>,
    /// Like "#ff8800"; Live takes the closest color it has.
    color: Option<String>,
    muted: Option<bool>,
    /// Play it backwards, sound or notes (on Windows). Once more turns it back.
    reverse: Option<bool>,
    looping: Option<bool>,
    /// [start, end] in beats inside the clip. For a clip that does not loop this is the part that plays.
    r#loop: Option<[f64; 2]>,
    /// Start and end marker in beats inside the clip.
    markers: Option<[f64; 2]>,
    signature: Option<String>,
    /// Root note of its scale: C, C#, D ... B.
    key: Option<String>,
    /// Live's name of the scale: Major, Minor, Dorian ...
    scale: Option<String>,
    /// Audio: decibels as Live shows them.
    gain_db: Option<f64>,
    /// Audio: semitones, -48 to 48.
    transpose: Option<i32>,
    /// Audio: cents, -50 to 49.
    detune: Option<f64>,
    /// Audio: follow the song's tempo.
    warping: Option<bool>,
    /// Audio: beats, tones, texture, repitch, complex or complex pro.
    warp_mode: Option<String>,
    warp_markers: Option<WarpMarkers>,
    /// Session: trigger, gate, toggle or repeat.
    launch_mode: Option<String>,
    /// Session: global, none, "8 bars" ... "1 bar", 1/2, 1/4, 1/8, 1/16, 1/32, with T for triplets.
    launch_quantization: Option<String>,
    legato: Option<bool>,
    /// Name or number of a groove in the set's groove pool; "" for none (on Windows).
    groove: Option<Which>,
    quantize: Option<Quantize>,
    /// Make the loop twice as long and repeat what is in it.
    double_loop: Option<bool>,
    /// Throw away what lies outside the loop or the markers.
    crop: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ArrangeClip {
    track: Which,
    /// Clip number or name in the arrangement, or "slot 1" (only for copy_to and copy_to_slot).
    clip: Which,
    /// Cut it at these beats of the arrangement.
    split_at: Option<Vec<f64>>,
    /// Trim it to this [start, end] of the arrangement.
    keep: Option<[f64; 2]>,
    /// Cut this [start, end] of the arrangement out of it.
    cut_out: Option<[f64; 2]>,
    /// Move it so that it starts at this beat.
    move_to: Option<f64>,
    /// Put copies at these beats.
    copy_to: Option<Vec<f64>>,
    /// Put a copy into this slot, counted from 1. From the arrangement it comes without its automation.
    copy_to_slot: Option<usize>,
    /// With move_to, copy_to or copy_to_slot: onto this track.
    to_track: Option<Which>,
    /// Audio clips (on Windows): let it fade in over this many beats.
    fade_in: Option<f64>,
    /// Let it fade out over this many beats.
    fade_out: Option<f64>,
    /// Blend it into the clip that follows without a gap, over this many beats around the cut.
    crossfade: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditNotes {
    track: Which,
    /// Clip number or name in the arrangement, or "slot 1" for a session clip.
    clip: Which,
    /// Only notes that start at this beat of the clip or later.
    from: Option<f64>,
    /// Only notes that start before this beat of the clip.
    to: Option<f64>,
    /// Only these pitches, like ["C1", "D1"].
    pitches: Option<Vec<Pitch>>,
    /// Semitones up or down.
    transpose: Option<i64>,
    /// Beats later or earlier.
    shift: Option<f64>,
    /// Move the starts onto a grid of this many beats: 0.25 is a sixteenth.
    snap: Option<f64>,
    /// Shift every start and velocity a little at random: beats, for example 0.01.
    loosen: Option<f64>,
    /// Beats.
    length: Option<f64>,
    /// Multiply the lengths by this.
    length_times: Option<f64>,
    velocity: Option<f64>,
    /// Multiply the velocities by this.
    velocity_times: Option<f64>,
    /// How much Live varies the velocity each time it plays, -127 to 127.
    velocity_range: Option<f64>,
    /// Chance that a note plays, 0 to 1.
    probability: Option<f64>,
    mute: Option<bool>,
    delete: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditTrack {
    track: Which,
    color: Option<String>,
    /// Make a copy right after it; the other changes then go to the copy.
    duplicate: Option<bool>,
    /// in, auto or off.
    monitor: Option<String>,
    /// What it listens to, in Live's words: "Ext. In", "All Ins", "No Input", or a track name.
    input: Option<String>,
    /// Second menu of the input: "Post FX", "Ch. 1", "1/2" ...
    input_channel: Option<String>,
    /// Where it goes: "Main", "Sends Only", or the name of a group or track.
    output: Option<String>,
    output_channel: Option<String>,
    /// Close or open a group.
    folded: Option<bool>,
    /// Add an empty take lane.
    add_take_lane: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditDevice {
    track: Which,
    /// Device name or number. Inside a rack: "Drum Rack > Kick > Simpler".
    device: Which,
    on: Option<bool>,
    rename: Option<String>,
    /// New position in the chain, counted from 1.
    position: Option<usize>,
    /// Move it to this track. Its automation in the arrangement does not travel along.
    to_track: Option<Which>,
    duplicate: Option<bool>,
    /// Plug-ins: name or number of one of the plug-in's own presets.
    preset: Option<Which>,
    /// Compressor: listen to this track (sidechain) ...
    sidechain: Option<String>,
    /// ... at this point: "Pre FX", "Post FX" or "Post Mixer".
    sidechain_tap: Option<String>,
    /// Racks: how many macro knobs are shown, 1 to 16. Live changes the number in pairs.
    macros: Option<usize>,
    /// Racks: roll the dice for all macros.
    randomize: Option<bool>,
    /// Racks: remember the macros as a new variation.
    store_variation: Option<bool>,
    /// Racks: go to this variation, counted from 1.
    variation: Option<usize>,
    /// Racks: add an empty chain with this name.
    add_chain: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditChain {
    track: Which,
    /// The rack: name or number.
    device: Which,
    /// Name or number of the chain (for a drum rack: of the pad's sound).
    chain: Which,
    name: Option<String>,
    color: Option<String>,
    volume_db: Option<f64>,
    /// -50 left to 50 right.
    pan: Option<f64>,
    mute: Option<bool>,
    solo: Option<bool>,
    /// Drum racks: the note that plays it.
    note: Option<Pitch>,
    /// Drum racks: the note its instrument gets.
    sends_note: Option<Pitch>,
    /// Drum racks: chains with the same number (1 to 16) cut each other off; 0 for none.
    choke: Option<u8>,
    /// Put this device of Live into the chain, like "Simpler".
    add_device: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EditSample {
    track: Which,
    /// The Simpler: name or number, or "Drum Rack > Kick > Simpler".
    device: Which,
    /// Load this sound file (full path).
    file: Option<PathBuf>,
    /// classic, one-shot or slicing.
    mode: Option<String>,
    /// [start, end] of the part that is used, in seconds.
    part: Option<[f64; 2]>,
    gain_db: Option<f64>,
    voices: Option<u8>,
    warping: Option<bool>,
    warp_mode: Option<String>,
    /// Stretch the part to this many beats.
    warp_to_beats: Option<f64>,
    /// transients, beats, regions or manual.
    slice_by: Option<String>,
    /// For transients, 0 to 1.
    sensitivity: Option<f64>,
    /// For regions: how many.
    regions: Option<usize>,
    /// Add slices at these seconds.
    add_slices: Option<Vec<f64>>,
    reverse: Option<bool>,
    /// Throw away everything outside the part.
    crop: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Section {
    name: String,
    beat: f64,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Sections {
    add: Option<Vec<Section>>,
    /// {"old name": "new name"}
    rename: Option<std::collections::BTreeMap<String, String>>,
    /// Names or numbers.
    delete: Option<Vec<Which>>,
    /// Move the play position to this one.
    go_to: Option<Which>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Song {
    /// Like "4/4".
    signature: Option<String>,
    /// Change to that signature from this beat of the arrangement on, instead of at the start (on Windows).
    signature_from: Option<f64>,
    /// Root note of the scale: C, C#, D ... B.
    key: Option<String>,
    /// Live's name of the scale: Major, Minor, Dorian ...
    scale: Option<String>,
    /// Also give this key and scale to every clip that is already there: each clip has its own.
    for_all_clips: Option<bool>,
    /// Show and use the scale.
    scale_on: Option<bool>,
    metronome: Option<bool>,
    /// When session clips start: none, "8 bars" ... "1 bar", 1/2, 1/4, 1/8, 1/16, 1/32.
    launch_quantization: Option<String>,
    /// Straighten notes while recording: none, 1/4, 1/8, 1/8T, 1/8+T, 1/16, 1/16T, 1/16+T, 1/32.
    record_quantization: Option<String>,
    /// 0 to 1, for quantizing.
    swing: Option<f64>,
    /// How strongly grooves work, 0 to 1.3.
    groove: Option<f64>,
    /// Only record inside the loop.
    punch_in: Option<bool>,
    punch_out: Option<bool>,
    /// Ableton Link.
    link: Option<bool>,
    /// Let the arrangement and its automation take over again after something was changed by hand or launched.
    back_to_arrangement: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum SceneAction {
    Add,
    Duplicate,
    Delete,
    /// Make a scene of the clips that are playing.
    Capture,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Scenes {
    action: Option<SceneAction>,
    /// Name or number of the scene to change. `add` puts the new one after it, or at the end.
    scene: Option<Which>,
    name: Option<String>,
    color: Option<String>,
    /// Tempo the scene switches to; 0 for none.
    tempo: Option<f64>,
    /// Time signature the scene switches to; "" for none.
    signature: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Launch {
    /// Start all clips of this scene: name or number.
    scene: Option<Which>,
    /// With slot: start this clip. Alone with stop: stop this track.
    track: Option<Which>,
    /// Counted from 1.
    slot: Option<usize>,
    /// Stop clips instead: of the track, or all.
    stop: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
enum Recording {
    Start,
    Stop,
    /// Turn what was just played on a keyboard without recording into a clip.
    Capture,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Record {
    action: Recording,
    /// Record into session slots instead of the arrangement.
    session: Option<bool>,
    /// Beat in the arrangement to start from.
    at: Option<f64>,
    /// Arm exactly these tracks first.
    tracks: Option<Vec<Which>>,
    /// Session: stop by itself after this many beats.
    beats: Option<f64>,
    /// Record knob movements too.
    automation: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Point {
    /// Beat: in the arrangement, or with `slot` inside the clip.
    at: f64,
    /// Text means what Live shows ("-6 dB"), a bare number means Live's internal value.
    value: Setting,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Step {
    start: f64,
    length: f64,
    value: Setting,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Automation {
    track: Which,
    /// Device name or number. Leave out for the track's own controls.
    device: Option<Which>,
    /// Knob name, or "volume", "pan", "mute", the name of a return track, and on the main track "tempo" or "crossfader".
    knob: String,
    /// Corners of the curve, with straight lines between them. Two points at the same beat make a jump.
    /// What was there between the first and the last point is replaced; outside of them the knob does what it did before.
    points: Option<Vec<Point>>,
    /// Instead of points: values that are held for a while.
    steps: Option<Vec<Step>>,
    /// Write into the session clip in this slot (counted from 1) instead of the arrangement. No points and no steps remove it.
    slot: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReadAutomation {
    track: Which,
    device: Option<Which>,
    /// As in `automation`.
    knob: String,
    from: f64,
    to: f64,
    /// Read a value every so many beats. A sixteenth of the range if left out.
    every: Option<f64>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Show {
    /// arrangement, session, clip, devices or browser.
    view: Option<String>,
    track: Option<Which>,
    /// Needs a track.
    device: Option<Which>,
    /// Needs a track.
    clip: Option<Which>,
    scene: Option<Which>,
}

fn clip_state(live: &mut Live, path: &str) -> Result<Value> {
    let c = live.fields(
        path,
        &[
            "name",
            "color",
            "muted",
            "looping",
            "loop_start",
            "loop_end",
            "start_marker",
            "end_marker",
            "start_time",
            "end_time",
            "signature_numerator",
            "signature_denominator",
            "is_audio_clip",
            "is_arrangement_clip",
            "gain_display_string",
            "pitch_coarse",
            "pitch_fine",
            "warping",
            "warp_mode",
            "launch_mode",
            "launch_quantization",
            "legato",
            "root_note",
            "scale_name",
            "scale_mode",
            "has_groove",
            "groove.name",
            "warp_markers[].beat_time",
            "warp_markers[].sample_time",
        ],
    )?;
    let (audio, placed) = (c["is_audio_clip"] == true, c["is_arrangement_clip"] == true);
    let mut out = json!({
        "name": c["name"], "color": hex(&c["color"]), "muted": c["muted"], "looping": c["looping"], "loop": [c["loop_start"], c["loop_end"]],
        "markers": [c["start_marker"], c["end_marker"]], "signature": format!("{}/{}", c["signature_numerator"], c["signature_denominator"]), "groove": if c["has_groove"] == true { c["groove.name"].clone() } else { Value::Null },
    });
    if c["scale_mode"] == true {
        out["scale"] = json!(scale_text(&c));
    }
    if placed {
        out["in the arrangement"] = json!([c["start_time"], c["end_time"]]);
    } else {
        out["launch"] = json!({"mode": named(&MODES, &c["launch_mode"]), "quantization": named(&LAUNCH, &c["launch_quantization"]), "legato": c["legato"]});
    }
    if audio {
        out["audio"] = json!({"gain": c["gain_display_string"], "transpose": c["pitch_coarse"], "detune": c["pitch_fine"], "warping": c["warping"], "warp mode": named(&WARP, &c["warp_mode"])});
        if let (Some(b), Some(s)) = (c["warp_markers[].beat_time"].as_array(), c["warp_markers[].sample_time"].as_array())
            && c["warping"] == true
        {
            // Live keeps one more behind the end that nobody sees.
            let shown = b.iter().zip(s).take(b.len().saturating_sub(1).max(1)).take(64);
            out["warp markers [second, beat]"] = shown.map(|(b, s)| json!([s, b])).collect();
        }
    }
    Ok(brief(out))
}

/// What `edit_notes` makes of one note. `dice` gives numbers from -1 to 1.
fn change_note(p: &EditNotes, n: &Value, dice: &mut dyn FnMut() -> f64) -> Value {
    let was = |f: &str| n[f].as_f64().unwrap_or(0.0);
    let mut start = was("start_time") + p.shift.unwrap_or(0.0);
    if let Some(grid) = p.snap {
        start = (start / grid).round() * grid;
    }
    let mut velocity = p.velocity.unwrap_or(was("velocity")) * p.velocity_times.unwrap_or(1.0);
    if let Some(by) = p.loosen {
        start = (start + dice() * by).max(0.0);
        velocity += dice() * 6.0;
    }
    let mut out = json!({
        "note_id": n["note_id"],
        "pitch": n["pitch"].as_i64().unwrap_or(60) + p.transpose.unwrap_or(0),
        "start_time": start,
        "duration": (p.length.unwrap_or(was("duration")) * p.length_times.unwrap_or(1.0)).max(0.001),
        "velocity": velocity.clamp(1.0, 127.0),
    });
    for (field, v) in [("probability", p.probability), ("velocity_deviation", p.velocity_range)] {
        if let Some(v) = v {
            out[field] = json!(v);
        }
    }
    if let Some(m) = p.mute {
        out["mute"] = json!(m);
    }
    out
}

/// The height of a line through points, as the script inside Live draws it.
fn height(points: &[(f64, f64)], beat: f64) -> f64 {
    let after = points.iter().position(|p| p.0 > beat);
    match after {
        Some(0) | None if points.is_empty() => 0.0,
        Some(0) => points[0].1,
        None => points[points.len() - 1].1,
        Some(i) => {
            let (a, b) = (points[i - 1], points[i]);
            a.1 + (b.1 - a.1) * (beat - a.0) / (b.0 - a.0)
        }
    }
}

/// An audio track needs a sound file to hold a clip, so it gets a second of silence.
fn silence() -> Result<PathBuf> {
    let file = std::env::temp_dir().join("liveset-mcp silence.wav");
    if !file.is_file() {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 44100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut w = hound::WavWriter::create(&file, spec)?;
        for _ in 0..44100 {
            w.write_sample(0i16)?;
        }
        w.finalize()?;
    }
    Ok(file)
}

fn scene(live: &mut Live, which: &Which) -> Result<usize> {
    let names: Vec<String> = live.list("song/scenes", &["name"])?.iter().map(|s| text(&s["name"])).collect();
    which.find("scene", &names)
}

fn chain_path(live: &mut Live, t: &Track, rack: &Which, chain: &Which) -> Result<String> {
    let path = device(live, t, rack)?;
    let names: Vec<String> = live
        .list(&format!("{path}/chains"), &["name"])
        .context("that device is not a rack")?
        .iter()
        .map(|c| text(&c["name"]))
        .collect();
    Ok(format!("{path}/chains/{}", chain.find("chain", &names)?))
}

pub(super) fn db(live: &mut Live, path: &str, v: f64) -> Result<Value> {
    let v = if v <= -70.0 {
        live.fields(path, &["min"])?["min"].as_f64().unwrap_or(0.0)
    } else {
        display::value_for(live, path, &format!("{v} dB"))?
    };
    Ok(set(path, "value", v))
}

#[tool_router(router = edit_tools, vis = "pub(super)")]
impl Server {
    #[tool(
        description = "See and change everything about a clip: name, color, mute, loop, markers, gain, pitch, warping and warp markers, launch settings, groove, quantize, crop. Only with track and clip it changes nothing and shows it all.",
        annotations(destructive_hint = true)
    )]
    async fn edit_clip(&self, Parameters(p): Parameters<EditClip>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let path = clip(live, &t, &p.clip)?;
            let now = live.fields(&path, &["loop_start", "loop_end", "start_marker", "end_marker"])?;
            let mut ops = vec![];
            ops.extend(p.name.map(|n| set(&path, "name", n)));
            if let Some(c) = &p.color {
                ops.push(set(&path, "color", color(c)?));
            }
            for (field, v) in [
                ("muted", p.muted),
                ("looping", p.looping),
                ("warping", p.warping),
                ("legato", p.legato),
            ] {
                ops.extend(v.map(|v| set(&path, field, v)));
            }
            if let Some(r) = p.markers {
                ops.extend(range(&path, ["start_marker", "end_marker"], &now, r)?);
            }
            if let Some(r) = p.r#loop {
                ops.extend(range(&path, ["loop_start", "loop_end"], &now, r)?);
            }
            if let Some(s) = &p.signature {
                let (a, b) = signature(s)?;
                ops.extend([set(&path, "signature_numerator", a), set(&path, "signature_denominator", b)]);
            }
            ops.extend(key(&path, p.key.as_deref(), p.scale.as_deref())?);
            ops.extend(p.gain_db.map(|v| json!({"op": "gain", "path": path, "db": v})));
            ops.extend(p.transpose.map(|v| set(&path, "pitch_coarse", v)));
            ops.extend(p.detune.map(|v| set(&path, "pitch_fine", v)));
            if let Some(m) = &p.warp_mode {
                ops.push(set(&path, "warp_mode", choice("warp_mode", m, &WARP)?));
            }
            let w = p.warp_markers.unwrap_or_default();
            for [second, beat] in w.add.into_iter().flatten() {
                ops.push(call(
                    &path,
                    "add_warp_marker",
                    json!([{"new": "Clip.WarpMarker", "with": {"sample_time": second, "beat_time": beat}}]),
                ));
            }
            ops.extend(w.shift.into_iter().flatten().map(|m| call(&path, "move_warp_marker", json!(m))));
            ops.extend(
                w.remove
                    .into_iter()
                    .flatten()
                    .map(|b| call(&path, "remove_warp_marker", json!([b]))),
            );
            if let Some(m) = &p.launch_mode {
                ops.push(set(&path, "launch_mode", choice("launch_mode", m, &MODES)?));
            }
            if let Some(q) = &p.launch_quantization {
                ops.push(set(&path, "launch_quantization", choice("launch_quantization", q, &LAUNCH)?));
            }
            let no_groove = matches!(&p.groove, Some(Which::Name(n)) if n.is_empty());
            if let Some(g) = p.groove.as_ref().filter(|_| !no_groove) {
                let pool: Vec<String> = live
                    .list("song/groove_pool/grooves", &["name"])?
                    .iter()
                    .map(|g| text(&g["name"]))
                    .collect();
                ops.push(set(
                    &path,
                    "groove",
                    json!({"path": format!("song/groove_pool/grooves/{}", g.find("groove", &pool)?)}),
                ));
            }
            if no_groove && live.get(&format!("{path}/has_groove"))? == true {
                // Scripts can only give a clip another groove, not take it away.
                super::window::clip_menu(live, &t.path, &path, "Clip Groove", Some("None"))?;
            }
            if let Some(q) = &p.quantize {
                let grid = choice("grid", &q.grid, &GRID)?;
                ops.push(call(&path, "quantize", json!([grid, q.amount.unwrap_or(1.0)])));
            }
            for (method, v) in [("duplicate_loop", p.double_loop), ("crop", p.crop)] {
                if v == Some(true) {
                    ops.push(call(&path, method, json!([])));
                }
            }
            live.ops(ops)?;
            if p.reverse == Some(true) {
                let file = |live: &mut Live| live.get(&format!("{path}/file_path")).unwrap_or(Value::Null);
                let before = file(live);
                super::window::clip_menu(live, &t.path, &path, "Reverse", None)?;
                // For sound Live writes a new file with the sound backwards, or goes back to the one it had.
                let start = Instant::now();
                while !before.is_null() && file(live) == before {
                    if start.elapsed() > Duration::from_secs(20) {
                        bail!("Live did not reverse the clip");
                    }
                    sleep(Duration::from_millis(100));
                }
            }
            clip_state(live, &path)
        })
        .await
    }

    #[tool(
        description = "Cut, trim, move and copy clips in the arrangement, also onto another track. All positions are beats of the arrangement. What lies under a moved clip gets covered.",
        annotations(destructive_hint = true)
    )]
    async fn arrange_clip(&self, Parameters(p): Parameters<ArrangeClip>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let path = clip(live, &t, &p.clip)?;
            let to = p.to_track.as_ref().map(|t| track(live, t)).transpose()?;
            let target = to.as_ref().unwrap_or(&t).clone();
            if let Some(n) = p.copy_to_slot {
                let to = format!("{}/clip_slots/{}", target.path, position(n)?);
                live.op(match slot(&p.clip)? {
                    Some(from) => call(format!("{}/clip_slots/{from}", t.path), "duplicate_clip_to", json!([{"path": to}])),
                    None => json!({"op": "to_slot", "path": path, "to": to}),
                })?;
                return Ok(json!({"copied to": {"track": target.name, "slot": n}}));
            }
            if slot(&p.clip)?.is_some() {
                let at = p.copy_to.context("a session clip can only be copied: copy_to or copy_to_slot")?;
                live.ops(at.iter().map(|b| call(&target.path, "duplicate_clip_to_arrangement", json!([{"path": path}, b]))).collect())?;
                return Ok(json!({"copied to beats": at}));
            }
            let c = live.fields(&path, &["start_time", "end_time"])?;
            let (start, end) = (c["start_time"].as_f64().unwrap_or(0.0), c["end_time"].as_f64().unwrap_or(0.0));
            if p.fade_in.is_some() || p.fade_out.is_some() || p.crossfade.is_some() {
                if p.split_at.is_some() || p.keep.is_some() || p.cut_out.is_some() || p.move_to.is_some() || p.copy_to.is_some() {
                    bail!("fades go on their own: first cut or move, then fade");
                }
                if live.get(&format!("{path}/is_audio_clip"))? != true {
                    bail!("only audio clips have fades");
                }
                let next = live.list(&format!("{}/arrangement_clips", t.path), &["start_time"])?;
                if p.crossfade.is_some() && !next.iter().any(|c| (c["start_time"].as_f64().unwrap_or(-1.0) - end).abs() < 1e-3) {
                    bail!("no clip starts at {end}, where this one ends, so there is nothing to blend into");
                }
                let f = super::window::Fades { start, end, fade_in: p.fade_in, fade_out: p.fade_out, into_next: p.crossfade };
                super::window::fades(live, &t.path, &f)?;
                return Ok(json!({"fades": {"in": p.fade_in, "out": p.fade_out, "crossfade": p.crossfade}, "clip": [start, end]}));
            }
            let same = |a: f64, b: f64| json!([a, b, a]);
            let (take, go) = match (p.split_at, p.keep, p.cut_out, p.move_to, p.copy_to) {
                (Some(mut at), None, None, None, None) => {
                    at.retain(|b| *b > start && *b < end);
                    at.sort_by(f64::total_cmp);
                    if at.is_empty() {
                        bail!("the clip goes from {start} to {end}; there is nothing to cut there");
                    }
                    let edges: Vec<f64> = [start].into_iter().chain(at).chain([end]).collect();
                    (edges.windows(2).map(|e| same(e[0], e[1])).collect(), true)
                }
                (None, Some([a, b]), None, None, None) => (vec![same(a.max(start), b.min(end))], true),
                (None, None, Some([a, b]), None, None) => {
                    let rest = [(start, a.min(end)), (b.max(start), end)];
                    (rest.iter().filter(|(a, b)| b - a > 1e-4).map(|(a, b)| same(*a, *b)).collect(), true)
                }
                (None, None, None, Some(at), None) => (vec![json!([start, end, at])], true),
                (None, None, None, None, Some(at)) => (at.iter().map(|b| json!([start, end, b])).collect::<Vec<_>>(), false),
                _ => bail!("give exactly one of split_at, keep, cut_out, move_to, copy_to and copy_to_slot, or fades"),
            };
            live.op(json!({"op": "pieces", "path": path, "to": target.path, "take": take, "move": go}))?;
            let clips = live.list(&format!("{}/arrangement_clips", target.path), &["name", "start_time", "end_time"])?;
            Ok(json!({"track": target.name, "clips": clips.iter().map(|c| json!([c["name"], c["start_time"], c["end_time"]])).collect::<Vec<_>>()}))
        })
        .await
    }

    #[tool(
        description = "Change notes that are already in a MIDI clip: transpose, move, snap to a grid, loosen, lengths, velocities, chance, mute or delete; all of them, a range of beats, or certain pitches.",
        annotations(destructive_hint = true)
    )]
    async fn edit_notes(&self, Parameters(p): Parameters<EditNotes>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let path = clip(live, &t, &p.clip)?;
            if p.snap.is_some_and(|g| g <= 0.0) {
                bail!("snap needs a grid above 0 beats");
            }
            let only = p.pitches.iter().flatten().map(Pitch::number).collect::<Result<Vec<_>>>()?;
            let from = p.from.unwrap_or(-1e5);
            let all =
                live.op(json!({"op": "notes", "path": path, "whole": true, "from_time": from, "time_span": p.to.unwrap_or(1e6) - from}))?;
            let mine: Vec<&Value> = all
                .as_array()
                .into_iter()
                .flatten()
                .filter(|n| only.is_empty() || only.iter().any(|w| n["pitch"] == *w))
                .collect();
            if mine.is_empty() {
                bail!("no notes there");
            }
            if p.delete == Some(true) {
                let ids: Vec<&Value> = mine.iter().map(|n| &n["note_id"]).collect();
                live.op(call(&path, "remove_notes_by_id", json!([{"tuple": ids}])))?;
                return Ok(json!({"deleted": ids.len()}));
            }
            // A small random generator is enough to make notes sound less stiff.
            let mut seed = mine.len() as u64 ^ 0x9E37_79B9_7F4A_7C15;
            let mut dice = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed >> 11) as f64 / (1u64 << 52) as f64 - 1.0
            };
            let changed: Vec<Value> = mine.iter().map(|n| change_note(&p, n, &mut dice)).collect();
            if let Some(n) = changed
                .iter()
                .find(|n| !(0..=127).contains(&n["pitch"].as_i64().unwrap_or(-1)) || n["start_time"].as_f64() < Some(-1e5))
            {
                bail!("a note would end up at pitch {}", n["pitch"]);
            }
            live.op(json!({"op": "change_notes", "path": path, "notes": changed}))?;
            let show = |n: &Value| {
                json!([
                    pitch::name(n["pitch"].as_i64().unwrap_or(0)),
                    n["start_time"],
                    n["duration"],
                    n["velocity"]
                ])
            };
            Ok(json!({"changed": changed.len(), "first ones now": changed.iter().take(8).map(show).collect::<Vec<_>>()}))
        })
        .await
    }

    #[tool(
        description = "Color, copy, monitoring, inputs and outputs, folding and take lanes of a track. Only with a track it shows them, with the choices. Volume and the like are in `mixer`. To freeze or bounce it, use `menu` with `track`; to move or group tracks, `arrange_tracks`.",
        annotations(destructive_hint = false)
    )]
    async fn edit_track(&self, Parameters(p): Parameters<EditTrack>) -> Answer {
        self.live(move |live| {
            let mut t = track(live, &p.track)?;
            if p.duplicate == Some(true) {
                let i: usize = t.path.strip_prefix("song/tracks/").context("only normal tracks can be copied")?.parse()?;
                let before = live.list("song/tracks", &["name"])?.len();
                live.op(call("song", "duplicate_track", json!([i])))?;
                let after = live.list("song/tracks", &["name"])?;
                // A group is copied with everything in it, and the copy comes right behind.
                let at = i + (after.len() - before);
                t = Track { name: text(&after[at]["name"]), path: format!("song/tracks/{at}") };
            }
            let mut ops = vec![];
            if let Some(c) = &p.color {
                ops.push(set(&t.path, "color", color(c)?));
            }
            if let Some(m) = &p.monitor {
                ops.push(set(&t.path, "current_monitoring_state", choice("monitor", m, &MONITOR)?));
            }
            ops.extend(p.folded.map(|f| set(&t.path, "fold_state", i32::from(f))));
            if p.add_take_lane == Some(true) {
                ops.push(call(&t.path, "create_take_lane", json!([])));
            }
            live.ops(ops)?;
            // The second menu depends on the first, so one after the other.
            for (field, v) in [("input_routing_type", &p.input), ("input_routing_channel", &p.input_channel), ("output_routing_type", &p.output), ("output_routing_channel", &p.output_channel)] {
                if let Some(name) = v {
                    live.op(json!({"op": "route", "path": t.path, "field": field, "name": name}))?;
                }
            }
            let s = live.fields(&t.path, &["name", "color", "current_monitoring_state", "input_routing_type", "input_routing_channel", "output_routing_type", "output_routing_channel", "available_input_routing_types", "available_output_routing_types", "fold_state", "is_foldable", "is_frozen", "take_lanes[].name"])?;
            Ok(brief(json!({
                "name": s["name"], "color": hex(&s["color"]), "monitor": named(&MONITOR, &s["current_monitoring_state"]),
                "input": [s["input_routing_type"], s["input_routing_channel"]], "output": [s["output_routing_type"], s["output_routing_channel"]],
                "inputs to choose from": s["available_input_routing_types"], "outputs to choose from": s["available_output_routing_types"],
                "folded": s["is_foldable"] == true && s["fold_state"] == 1, "frozen": s["is_frozen"], "take lanes": s["take_lanes[].name"],
            })))
        })
        .await
    }

    #[tool(
        description = "Switch a device on or off, move, copy or rename it, choose a plug-in's preset, set a compressor's sidechain, and work with the macros, variations and chains of a rack. Knobs are in `set_knobs`.",
        annotations(destructive_hint = false)
    )]
    async fn edit_device(&self, Parameters(p): Parameters<EditDevice>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let mut path = device(live, &t, &p.device)?;
            let mut ops = vec![];
            ops.extend(p.rename.map(|n| set(&path, "name", n)));
            ops.extend(p.on.map(|on| set(format!("{path}/parameters/0"), "value", if on { 1.0 } else { 0.0 })));
            if let Some(w) = &p.preset {
                let names: Vec<String> = live.get(&format!("{path}/presets")).context("only plug-ins have presets here; for Live's devices use `load`")?.as_array().into_iter().flatten().map(text).collect();
                ops.push(set(&path, "selected_preset_index", w.find("preset", &names)?));
            }
            if let Some(n) = p.macros {
                // Live adds and removes them in pairs, so look after every step.
                let mut now = live.get(&format!("{path}/visible_macro_count")).context("only racks have macros")?.as_u64().unwrap_or(8) as usize;
                let method = if n > now { "add_macro" } else { "remove_macro" };
                while (n > now) == (method == "add_macro") && n != now && (1..=16).contains(&n) {
                    live.op(call(&path, method, json!([])))?;
                    now = live.get(&format!("{path}/visible_macro_count"))?.as_u64().unwrap_or(0) as usize;
                }
            }
            if p.randomize == Some(true) {
                ops.push(call(&path, "randomize_macros", json!([])));
            }
            if p.store_variation == Some(true) {
                ops.push(call(&path, "store_variation", json!([])));
            }
            if let Some(n) = p.variation {
                ops.extend([set(&path, "selected_variation_index", position(n)?), call(&path, "recall_selected_variation", json!([]))]);
            }
            live.ops(ops)?;
            if let Some(name) = &p.add_chain {
                live.op(call(&path, "insert_chain", json!([])))?;
                let last = live.list(&format!("{path}/chains"), &["name"])?.len() - 1;
                live.op(set(format!("{path}/chains/{last}"), "name", name.clone()))?;
            }
            if let Some(from) = &p.sidechain {
                live.op(json!({"op": "route", "path": path, "field": "input_routing_type", "name": from})).context("no sidechain")?;
                if let Ok(k) = knob(live, &t, Some(&p.device), "S/C On") {
                    live.op(set(k, "value", 1.0))?;
                }
            }
            if let Some(tap) = &p.sidechain_tap {
                live.op(json!({"op": "route", "path": path, "field": "input_routing_channel", "name": tap}))?;
            }
            let (owner, i) = path.rsplit_once("/devices/").map(|(o, i)| (o.to_owned(), i.to_owned())).context("no such device")?;
            if p.duplicate == Some(true) {
                live.op(call(&owner, "duplicate_device", json!([i.parse::<usize>()?])))?;
            }
            let mut home = owner;
            if p.position.is_some() || p.to_track.is_some() {
                let same = p.to_track.is_none();
                if let Some(w) = &p.to_track {
                    home = track(live, w)?.path;
                }
                let count = live.list(&format!("{home}/devices"), &["name"])?.len();
                let mut at = p.position.map(position).transpose()?.unwrap_or(count).min(count);
                // Live counts places between the devices as they are before the move.
                if same && at > i.parse::<usize>()? {
                    at += 1;
                }
                let landed = live.op(call("song", "move_device", json!([{"path": path}, {"path": home}, at])))?;
                path = format!("{home}/devices/{landed}");
            }
            let names = live.fields(&home, &["devices[].name"])?;
            let s = live.fields(&path, &["name", "is_active", "visible_macro_count", "variation_count", "selected_variation_index", "chains[].name", "presets", "selected_preset_index", "input_routing_type", "input_routing_channel", "available_input_routing_types", "latency_in_samples"]);
            let s = s.unwrap_or_default();
            let variation = s["selected_variation_index"].as_i64().filter(|i| *i >= 0).map(|i| i + 1);
            Ok(brief(json!({
                "devices": names["devices[].name"], "device": s["name"], "off": s["is_active"] == false, "macros": s["visible_macro_count"], "variations": s["variation_count"], "variation": variation,
                "chains": s["chains[].name"], "sidechain": s["input_routing_type"], "sidechain tap": s["input_routing_channel"], "sidechain can listen to": s["available_input_routing_types"],
                "presets": s["presets"].as_array().map(|p| p.iter().take(150).cloned().collect::<Vec<_>>()), "preset": s["presets"].as_array().and_then(|p| p.get(s["selected_preset_index"].as_u64()? as usize)), "latency in samples": s["latency_in_samples"].as_u64().filter(|n| *n > 0),
            })))
        })
        .await
    }

    #[tool(
        description = "One chain of a rack, or one sound of a drum rack: name, color, volume, pan, mute, solo, which note plays it, choke group, and adding a device to it.",
        annotations(destructive_hint = false)
    )]
    async fn edit_chain(&self, Parameters(p): Parameters<EditChain>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let path = chain_path(live, &t, &p.device, &p.chain)?;
            let mut ops = vec![];
            ops.extend(p.name.map(|n| set(&path, "name", n)));
            if let Some(c) = &p.color {
                ops.push(set(&path, "color", color(c)?));
            }
            if let Some(v) = p.volume_db {
                ops.push(db(live, &format!("{path}/mixer_device/volume"), v)?);
            }
            ops.extend(p.pan.map(|v| set(format!("{path}/mixer_device/panning"), "value", (v / 50.0).clamp(-1.0, 1.0))));
            ops.extend(p.mute.map(|v| set(&path, "mute", v)));
            ops.extend(p.solo.map(|v| set(&path, "solo", v)));
            for (field, v) in [("in_note", &p.note), ("out_note", &p.sends_note)] {
                if let Some(n) = v {
                    ops.push(set(&path, field, n.number()?));
                }
            }
            ops.extend(p.choke.map(|v| set(&path, "choke_group", v)));
            ops.extend(p.add_device.map(|d| call(&path, "insert_device", json!([d]))));
            live.ops(ops)?;
            let s = live.fields(&path, &["name", "color", "mute", "solo", "in_note", "out_note", "choke_group", "mixer_device.volume@text", "mixer_device.panning@text", "devices[].name"])?;
            let note = |f: &str| s[f].as_i64().filter(|n| *n >= 0).map(pitch::name);
            Ok(brief(json!({"name": s["name"], "color": hex(&s["color"]), "muted": s["mute"], "solo": s["solo"], "note": note("in_note"), "sends note": note("out_note"), "choke": s["choke_group"].as_u64().filter(|n| *n > 0), "volume": s["mixer_device.volume@text"], "pan": s["mixer_device.panning@text"], "devices": s["devices[].name"]})))
        })
        .await
    }

    #[tool(
        description = "The sample inside a Simpler: load a file, choose the part that plays, playback mode, slices, warping, gain, reverse, crop. Only with track and device it shows them.",
        annotations(destructive_hint = true)
    )]
    async fn edit_sample(&self, Parameters(p): Parameters<EditSample>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let path = device(live, &t, &p.device)?;
            if live.get(&format!("{path}/class_name"))? != "OriginalSimpler" {
                bail!("that is not a Simpler");
            }
            if let Some(f) = &p.file {
                let f = crate::audio::for_live(live, f, None)?;
                live.op(call(&path, "replace_sample", json!([f])))?;
            }
            let sample = format!("{path}/sample");
            let now = live.fields(&sample, &["sample_rate", "start_marker", "end_marker"]).context("this Simpler is empty; give a file")?;
            let rate = now["sample_rate"].as_f64().unwrap_or(44100.0);
            let mut ops = vec![];
            if let Some(m) = &p.mode {
                ops.push(set(&path, "playback_mode", choice("mode", m, &PLAYBACK)?));
            }
            if let Some([a, b]) = p.part {
                let mut both = range(&sample, ["start_marker", "end_marker"], &now, [a * rate, b * rate])?;
                for o in &mut both {
                    o["value"] = json!(o["value"].as_f64().unwrap_or(0.0).round() as i64);
                }
                ops.extend(both);
            }
            ops.extend(p.gain_db.map(|v| json!({"op": "gain", "path": sample, "db": v})));
            ops.extend(p.voices.map(|v| set(&path, "voices", v)));
            ops.extend(p.warping.map(|v| set(&sample, "warping", v)));
            if let Some(m) = &p.warp_mode {
                ops.push(set(&sample, "warp_mode", choice("warp_mode", m, &WARP)?));
            }
            ops.extend(p.warp_to_beats.map(|b| call(&path, "warp_as", json!([b]))));
            if let Some(s) = &p.slice_by {
                ops.push(set(&sample, "slicing_style", choice("slice_by", s, &SLICES)?));
            }
            ops.extend(p.sensitivity.map(|v| set(&sample, "slicing_sensitivity", v)));
            ops.extend(p.regions.map(|v| set(&sample, "slicing_region_count", v)));
            ops.extend(p.add_slices.iter().flatten().map(|s| call(&sample, "insert_slice", json!([(s * rate).round() as i64]))));
            for (method, v) in [("reverse", p.reverse), ("crop", p.crop)] {
                if v == Some(true) {
                    ops.push(call(&path, method, json!([])));
                }
            }
            live.ops(ops)?;
            let d = live.fields(&path, &["playback_mode", "voices"])?;
            let s = live.fields(&sample, &["file_path", "length", "sample_rate", "start_marker", "end_marker", "warping", "warp_mode", "slicing_style", "slices"])?;
            let rate = s["sample_rate"].as_f64().unwrap_or(rate);
            let seconds = |v: &Value| v.as_f64().map(|n| (n / rate * 1e4).round() / 1e4);
            let mut out = json!({"file": s["file_path"], "seconds": seconds(&s["length"]), "part": [seconds(&s["start_marker"]), seconds(&s["end_marker"])], "mode": named(&PLAYBACK, &d["playback_mode"]), "voices": d["voices"], "warping": s["warping"], "warp mode": named(&WARP, &s["warp_mode"])});
            if d["playback_mode"] == 2 {
                out["slices"] = json!({"by": named(&SLICES, &s["slicing_style"]), "at": s["slices"].as_array().map(|v| v.iter().map(seconds).collect::<Vec<_>>())});
            }
            Ok(brief(out))
        })
        .await
    }

    #[tool(
        description = "The named sections (locators) of the arrangement: list, add, rename, delete, go to.",
        annotations(destructive_hint = true)
    )]
    async fn sections(&self, Parameters(p): Parameters<Sections>) -> Answer {
        self.live(move |live| {
            // Live lists them in the order in which they were made.
            let cues = |live: &mut Live| -> Result<Vec<Value>> {
                let mut all = live.list("song/cue_points", &["name", "time"])?;
                for (i, c) in all.iter_mut().enumerate() {
                    c["place"] = json!(i);
                }
                all.sort_by(|a, b| a["time"].as_f64().unwrap_or(0.0).total_cmp(&b["time"].as_f64().unwrap_or(0.0)));
                Ok(all)
            };
            let now = cues(live)?;
            let names: Vec<String> = now.iter().map(|c| text(&c["name"])).collect();
            let mut ops = vec![];
            for (old, new) in p.rename.iter().flatten() {
                let i = Which::Name(old.clone()).find("section", &names)?;
                ops.push(set(format!("song/cue_points/{}", now[i]["place"]), "name", new.clone()));
            }
            let mut gone = vec![];
            for w in p.delete.iter().flatten() {
                gone.push(now[w.find("section", &names)?]["time"].clone());
            }
            live.ops(ops)?;
            if !gone.is_empty() {
                locators(live, &json!([]), &json!(gone))?;
            }
            for s in p.add.iter().flatten() {
                let new = json!([[s.beat, s.name]]);
                if let Err(e) = locators(live, &new, &json!([])) {
                    if !format!("{e:#}").contains("between two") {
                        return Err(e);
                    }
                    super::window::locator_at(live, s.beat).map_err(|w| e.context(format!("{w:#}")))?;
                    locators(live, &new, &json!([]))?; // it is there now and only gets its name
                }
            }
            let all = cues(live)?;
            if let Some(w) = &p.go_to {
                let names: Vec<String> = all.iter().map(|c| text(&c["name"])).collect();
                live.op(call(format!("song/cue_points/{}", all[w.find("section", &names)?]["place"]), "jump", json!([])))?;
            }
            Ok(json!({"sections": all.iter().enumerate().map(|(i, c)| json!({"number": i + 1, "name": c["name"], "beat": c["time"]})).collect::<Vec<_>>()}))
        })
        .await
    }

    #[tool(
        description = "Settings of the whole song: time signature, key and scale, metronome, quantization, swing, groove, punch, Ableton Link, back to arrangement. Without anything it shows them. Tempo and loop are in `transport`.",
        annotations(destructive_hint = false)
    )]
    async fn song(&self, Parameters(p): Parameters<Song>) -> Answer {
        self.live(move |live| {
            let mut ops = vec![];
            if p.signature_from.is_some() && p.signature.is_none() {
                bail!("which signature?");
            }
            if let (Some(s), Some(at)) = (&p.signature, p.signature_from) {
                signature(s)?;
                super::window::signature_at(live, at, s)?;
            } else if let Some(s) = &p.signature {
                let (a, b) = signature(s)?;
                ops.extend([set("song", "signature_numerator", a), set("song", "signature_denominator", b)]);
            }
            if p.key.is_some() || p.scale.is_some() {
                let mut places = vec![];
                if p.for_all_clips == Some(true) {
                    for (i, t) in live.list("song/tracks", &["arrangement_clips[].name", "clip_slots[].has_clip"])?.iter().enumerate() {
                        places.extend((0..t["arrangement_clips[].name"].as_array().map_or(0, Vec::len)).map(|c| format!("song/tracks/{i}/arrangement_clips/{c}")));
                        let slots = t["clip_slots[].has_clip"].as_array().into_iter().flatten().enumerate();
                        places.extend(slots.filter(|(_, has)| **has == true).map(|(c, _)| format!("song/tracks/{i}/clip_slots/{c}/clip")));
                    }
                }
                // With a clip selected, Live shows and changes the scale of that clip instead of the song's.
                places.push("song".into());
                for place in &places {
                    ops.extend(key(place, p.key.as_deref(), p.scale.as_deref())?);
                }
            }
            if let Some(q) = &p.launch_quantization {
                ops.push(set("song", "clip_trigger_quantization", choice("launch_quantization", q, &LAUNCH[1..])?));
            }
            if let Some(q) = &p.record_quantization {
                ops.push(set("song", "midi_recording_quantization", choice("record_quantization", q, &GRID)?));
            }
            for (field, v) in [("scale_mode", p.scale_on), ("metronome", p.metronome), ("punch_in", p.punch_in), ("punch_out", p.punch_out), ("is_ableton_link_enabled", p.link)] {
                ops.extend(v.map(|v| set("song", field, v)));
            }
            ops.extend(p.swing.map(|v| set("song", "swing_amount", v)));
            ops.extend(p.groove.map(|v| set("song", "groove_amount", v)));
            if p.back_to_arrangement == Some(true) {
                ops.extend([set("song", "back_to_arranger", false), call("song", "re_enable_automation", json!([]))]);
            }
            live.ops(ops)?;
            let s = live.fields("song", &["tempo", "signature_numerator", "signature_denominator", "root_note", "scale_name", "scale_mode", "metronome", "clip_trigger_quantization", "midi_recording_quantization", "swing_amount", "groove_amount", "punch_in", "punch_out", "is_ableton_link_enabled", "back_to_arranger", "re_enable_automation_enabled", "groove_pool.grooves[].name"])?;
            Ok(json!({
                "tempo": s["tempo"], "signature": format!("{}/{}", s["signature_numerator"], s["signature_denominator"]), "scale": scale_text(&s), "scale on": s["scale_mode"], "metronome": s["metronome"],
                "launch quantization": named(&LAUNCH[1..], &s["clip_trigger_quantization"]), "record quantization": named(&GRID, &s["midi_recording_quantization"]), "swing": s["swing_amount"], "groove": s["groove_amount"], "grooves in the pool": s["groove_pool.grooves[].name"],
                "punch in": s["punch_in"], "punch out": s["punch_out"], "link": s["is_ableton_link_enabled"], "arrangement was overridden": s["back_to_arranger"] == true || s["re_enable_automation_enabled"] == true,
            }))
        })
        .await
    }

    #[tool(
        description = "The scenes of the session view with their clips: list, add, copy, delete, rename, color, tempo; or capture what is playing as a new scene.",
        annotations(destructive_hint = true)
    )]
    async fn scenes(&self, Parameters(p): Parameters<Scenes>) -> Answer {
        self.live(move |live| {
            let mut at = p.scene.as_ref().map(|w| scene(live, w)).transpose()?;
            match (&p.action, at) {
                (Some(SceneAction::Add), i) => {
                    let new = i.map_or(live.list("song/scenes", &["name"])?.len(), |i| i + 1);
                    live.op(call("song", "create_scene", json!([new])))?;
                    at = Some(new);
                }
                (Some(SceneAction::Duplicate), Some(i)) => {
                    live.op(call("song", "duplicate_scene", json!([i])))?;
                    at = Some(i + 1);
                }
                (Some(SceneAction::Delete), Some(i)) => {
                    live.op(call("song", "delete_scene", json!([i])))?;
                    at = None;
                }
                (Some(SceneAction::Capture), _) => {
                    live.op(call("song", "capture_and_insert_scene", json!([])))?;
                }
                (Some(_), None) => bail!("which scene?"),
                (None, _) => {}
            }
            let mut ops = vec![];
            if let Some(i) = at {
                let path = format!("song/scenes/{i}");
                ops.extend(p.name.map(|n| set(&path, "name", n)));
                if let Some(c) = &p.color {
                    ops.push(set(&path, "color", color(c)?));
                }
                match p.tempo {
                    Some(0.0) => ops.push(set(&path, "tempo_enabled", false)),
                    Some(t) => ops.extend([set(&path, "tempo_enabled", true), set(&path, "tempo", t)]),
                    None => {}
                }
                match p.signature.as_deref() {
                    Some("") => ops.push(set(&path, "time_signature_enabled", false)),
                    Some(s) => {
                        let (a, b) = signature(s)?;
                        ops.extend([
                            set(&path, "time_signature_enabled", true),
                            set(&path, "time_signature_numerator", a),
                            set(&path, "time_signature_denominator", b),
                        ]);
                    }
                    None => {}
                }
            } else if p.name.is_some() || p.color.is_some() || p.tempo.is_some() || p.signature.is_some() {
                bail!("which scene?");
            }
            live.ops(ops)?;
            let tracks = live.list("song/tracks", &["name"])?;
            let all = live.list(
                "song/scenes",
                &["name", "color", "tempo", "tempo_enabled", "clip_slots[].clip.name"],
            )?;
            let shown = all.iter().enumerate().map(|(i, s)| {
                let clips: serde_json::Map<String, Value> = s["clip_slots[].clip.name"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .zip(&tracks)
                    .filter(|(c, _)| !c.is_null())
                    .map(|(c, t)| (text(&t["name"]), c.clone()))
                    .collect();
                let mut one =
                    brief(json!({"number": i + 1, "name": s["name"], "tempo": s["tempo"].as_f64().filter(|_| s["tempo_enabled"] == true)}));
                if !clips.is_empty() {
                    one["clips"] = Value::Object(clips);
                }
                one
            });
            Ok(json!({"scenes": shown.collect::<Vec<_>>()}))
        })
        .await
    }

    #[tool(
        description = "Start or stop clips in the session view: a whole scene, one clip, or stop a track or everything. Makes sound at the person's computer.",
        annotations(destructive_hint = false)
    )]
    async fn launch(&self, Parameters(p): Parameters<Launch>) -> Answer {
        self.live(move |live| {
            let t = p.track.as_ref().map(|t| track(live, t)).transpose()?;
            let op = match (p.stop == Some(true), &p.scene, &t, p.slot) {
                (true, None, None, None) => call("song", "stop_all_clips", json!([])),
                (true, None, Some(t), None) => call(&t.path, "stop_all_clips", json!([])),
                (false, Some(s), None, None) => call(format!("song/scenes/{}", scene(live, s)?), "fire", json!([])),
                (false, None, Some(t), Some(n)) => {
                    clip(live, t, &Which::Name(format!("slot {n}")))?;
                    call(format!("{}/clip_slots/{}", t.path, position(n)?), "fire", json!([]))
                }
                _ => bail!("give a scene, or a track and a slot, or stop (with a track or alone)"),
            };
            live.op(op)?;
            sleep(Duration::from_millis(150));
            live.fields("song", &["is_playing", "current_song_time", "tempo"])
        })
        .await
    }

    #[tool(
        description = "Record what the person plays or sings, into the arrangement or the session; stop; or capture what was just played. Tell them before you start.",
        annotations(destructive_hint = true)
    )]
    async fn record(&self, Parameters(p): Parameters<Record>) -> Answer {
        self.live(move |live| {
            let session = p.session == Some(true);
            let mut ops = vec![];
            match p.action {
                Recording::Start => {
                    if let Some(wanted) = &p.tracks {
                        let mut paths = vec![];
                        for w in wanted {
                            paths.push(track(live, w)?.path);
                        }
                        for (i, t) in live.list("song/tracks", &["can_be_armed"])?.iter().enumerate() {
                            let path = format!("song/tracks/{i}");
                            if t["can_be_armed"] == true {
                                ops.push(set(&path, "arm", paths.contains(&path)));
                            }
                        }
                    }
                    ops.extend(p.automation.map(|a| set("song", "session_automation_record", a)));
                    if session {
                        ops.push(call("song", "trigger_session_record", p.beats.map_or(json!([]), |b| json!([b]))));
                    } else {
                        ops.extend(
                            p.at.iter()
                                .flat_map(|t| [set("song", "start_time", *t), set("song", "current_song_time", *t)]),
                        );
                        ops.extend([
                            set("song", "record_mode", true),
                            call("song", if p.at.is_some() { "start_playing" } else { "continue_playing" }, json!([])),
                        ]);
                    }
                }
                Recording::Stop => ops.extend([
                    set("song", "record_mode", false),
                    set("song", "session_record", false),
                    call("song", "stop_playing", json!([])),
                ]),
                Recording::Capture => {
                    if live.get("song/can_capture_midi")? != true {
                        bail!("Live has not heard any notes to capture on an armed or monitored MIDI track");
                    }
                    ops.push(call("song", "capture_midi", json!([])));
                }
            }
            live.ops(ops)?;
            sleep(Duration::from_millis(200));
            live.fields("song", &["is_playing", "record_mode", "session_record", "current_song_time"])
        })
        .await
    }

    #[tool(
        description = "Write automation of any knob, volume, pan, send or the tempo: into the arrangement, or with `slot` into a session clip. On the main track, returns and groups Live has to play the part once, silently; elsewhere it happens at once. The curve is read back and compared.",
        annotations(destructive_hint = true)
    )]
    async fn automation(&self, Parameters(p): Parameters<Automation>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let k = knob(live, &t, p.device.as_ref(), &p.knob)?;
            let mut points: Vec<(f64, f64)> = vec![];
            for x in p.points.iter().flatten() {
                points.push((x.at, x.value.raw(live, &k)?));
            }
            for s in p.steps.iter().flatten() {
                let v = s.value.raw(live, &k)?;
                points.extend([(s.start, v), (s.start + s.length, v)]);
            }
            if points.windows(2).any(|w| w[1].0 < w[0].0) || points.first().is_some_and(|f| f.0 < 0.0) {
                bail!("the points have to be in order of their beats, from 0 on");
            }
            if let Some(n) = p.slot {
                let clip = clip(live, &t, &Which::Name(format!("slot {n}")))?;
                live.op(json!({"op": "envelope", "path": clip, "knob": k, "points": points}))?;
                return Ok(json!({"points written": points.len()}));
            }
            let (Some(first), Some(last)) = (points.first().copied(), points.last().copied()) else {
                bail!("give points or steps");
            };
            if last.0 - first.0 < 0.01 {
                bail!("the curve needs at least two points at different beats");
            }
            let about = live.fields(&t.path, &["is_foldable", "is_frozen", "has_midi_input", "clip_slots"])?;
            if about["is_frozen"] == true {
                bail!("{:?} is frozen", t.name);
            }
            let lanes = json!([{"knob": k, "points": points}]);
            let direct = t.path.starts_with("song/tracks/") && about["is_foldable"] != true;
            if direct {
                let quiet = if about["has_midi_input"] == true {
                    Value::Null
                } else {
                    json!(silence()?)
                };
                live.op(json!({"op": "draw", "path": t.path, "from": first.0, "to": last.0, "lanes": lanes, "silence": quiet}))?;
            } else {
                let tempo = live.get("song/tempo")?.as_f64().unwrap_or(120.0);
                live.op(json!({"op": "ride", "from": first.0, "to": last.0, "lanes": lanes}))?;
                finish(live, (last.0 - first.0) * 60.0 / tempo * 1.5 + 20.0)?;
            }
            let mut out = json!({"points written": points.len(), "from beat": first.0, "to beat": last.0});
            if live.get("song/is_playing")? == true {
                out["checked"] = json!("no, Live is playing");
                return Ok(out);
            }
            let size = live.fields(&k, &["min", "max", "is_quantized"])?;
            let most = if size["is_quantized"] == true {
                0.51
            } else {
                (size["max"].as_f64().unwrap_or(1.0) - size["min"].as_f64().unwrap_or(0.0)) * 0.02
            };
            let step = points.len().div_ceil(12);
            let mut times: Vec<f64> = points
                .windows(2)
                .step_by(step)
                .filter(|w| w[1].0 - w[0].0 > 0.05)
                .map(|w| (w[0].0 + w[1].0) / 2.0)
                .collect();
            times.push(last.0 - (last.0 - first.0).min(1.0) * 0.05);
            let read = curve(live, &[&k], &times)?;
            let off: Vec<Value> = times
                .iter()
                .enumerate()
                .filter(|(i, b)| (read[*i][0][0].as_f64().unwrap_or(f64::MAX) - height(&points, **b)).abs() > most)
                .map(|(i, b)| json!({"beat": b, "is": read[i][0][1]}))
                .collect();
            out["checked"] = if off.is_empty() {
                json!("reads back as written")
            } else {
                json!({"differs": off})
            };
            Ok(out)
        })
        .await
    }

    #[tool(
        description = "Read what the automation in the arrangement does with a knob, volume, pan, send or the tempo. Live must be stopped.",
        annotations(read_only_hint = true)
    )]
    async fn read_automation(&self, Parameters(p): Parameters<ReadAutomation>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let k = knob(live, &t, p.device.as_ref(), &p.knob)?;
            let state = live.fields(&k, &["name", "@text", "automation_state"])?;
            if state["automation_state"] == 0 {
                return Ok(json!({"knob": state["name"], "automated": false, "always": state["@text"]}));
            }
            let every = p.every.unwrap_or((p.to - p.from) / 16.0);
            if !(p.from >= 0.0 && p.to > p.from && every > 0.0) || (p.to - p.from) / every > 400.0 {
                bail!("from, to and every need to give 1 to 400 readings");
            }
            let times: Vec<f64> = (0..=((p.to - p.from) / every + 1e-9) as usize).map(|i| p.from + i as f64 * every).collect();
            let read = curve(live, &[&k], &times)?;
            let mut out = json!({"knob": state["name"], "automated": true, "values": times.iter().enumerate().map(|(i, b)| json!([b, read[i][0][1]])).collect::<Vec<_>>()});
            if state["automation_state"] == 2 {
                out["note"] = json!("this automation is overridden right now; `song` with back_to_arrangement brings it back");
            }
            Ok(out)
        })
        .await
    }

    #[tool(
        description = "Show the person something in Live's window: a view, and a track, device, clip or scene selected in it.",
        annotations(destructive_hint = false)
    )]
    async fn show(&self, Parameters(p): Parameters<Show>) -> Answer {
        self.live(move |live| {
            const VIEWS: [(&str, &str); 5] = [
                ("arrangement", "Arranger"),
                ("session", "Session"),
                ("clip", "Detail/Clip"),
                ("devices", "Detail/DeviceChain"),
                ("browser", "Browser"),
            ];
            let pick = |field: &str, path: &str| json!({"op": "set", "path": "song/view", "field": field, "value": {"path": path}});
            let mut ops = vec![];
            let mut view = p
                .view
                .as_deref()
                .map(|v| choice("view", v, &VIEWS.map(|v| v.0)))
                .transpose()?
                .map(|i| VIEWS[i].1);
            let t = p.track.as_ref().map(|t| track(live, t)).transpose()?;
            ops.extend(t.iter().map(|t| pick("selected_track", &t.path)));
            if let Some(s) = &p.scene {
                ops.push(pick("selected_scene", &format!("song/scenes/{}", scene(live, s)?)));
            }
            if p.device.is_some() || p.clip.is_some() {
                let t = t.context("a device or clip needs a track")?;
                if let Some(d) = &p.device {
                    ops.push(call("song/view", "select_device", json!([{"path": device(live, &t, d)?}])));
                    view = view.or(Some("Detail/DeviceChain"));
                }
                if let Some(c) = &p.clip {
                    ops.push(pick("detail_clip", &clip(live, &t, c)?));
                    view = view.or(Some("Detail/Clip"));
                }
            }
            ops.extend(view.map(|v| call("app/view", "show_view", json!([v]))));
            ops.extend(view.map(|v| call("app/view", "focus_view", json!([v]))));
            live.ops(ops)?;
            let s = live.fields("song/view", &["selected_track.name", "selected_scene.name", "detail_clip.name"])?;
            let front = live.get("app/view/focused_document_view")?;
            Ok(json!({"view": front, "track": s["selected_track.name"], "scene": s["selected_scene.name"], "clip": s["detail_clip.name"]}))
        })
        .await
    }
}

/// Adds locators ([[beat, name], ...]) and removes them ([beat, ...]).
pub(super) fn locators(live: &mut Live, add: &Value, remove: &Value) -> Result<()> {
    let many = [add, remove].iter().filter_map(|v| v.as_array()).map(Vec::len).sum::<usize>();
    live.op(json!({"op": "cues", "add": add, "remove": remove}))?;
    finish(live, many as f64 + 10.0)?;
    Ok(())
}

/// Puts the loop there. Live refuses a start behind the old end, so it makes room first.
#[cfg(windows)]
pub(super) fn loop_at(live: &mut Live, from: f64, beats: f64) -> Result<()> {
    if from < 0.0 || beats <= 0.0 {
        bail!("from must be 0 or more and beats above 0");
    }
    live.ops(vec![
        set("song", "loop_start", 0.0),
        set("song", "loop_length", beats),
        set("song", "loop_start", from),
    ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_found_in_any_spelling() {
        assert_eq!(choice("warp_mode", "Complex_Pro", &WARP).unwrap(), 6);
        assert_eq!(choice("grid", "1/16t", &GRID).unwrap(), 6);
        assert!(choice("grid", "1/5", &GRID).unwrap_err().to_string().contains("1/8+T"));
    }

    #[test]
    fn colors_and_signatures() {
        assert_eq!(color("#ff8800").unwrap(), 0xff8800);
        assert!(color("orange").is_err());
        assert_eq!(hex(&json!(255)), "#0000ff");
        assert_eq!(signature("7/8").unwrap(), (7, 8));
        assert!(signature("4/3").is_err());
    }

    #[test]
    fn ranges_never_cross_the_old_end() {
        let now = json!({"loop_start": 0.0, "loop_end": 4.0});
        let order = |r| range("c", ["loop_start", "loop_end"], &now, r).unwrap().map(|o| o["field"].clone());
        assert_eq!(order([1.0, 8.0]), ["loop_start", "loop_end"]);
        assert_eq!(order([4.0, 8.0]), ["loop_end", "loop_start"]);
        assert!(range("c", ["a", "b"], &now, [2.0, 2.0]).is_err());
    }

    #[test]
    fn curves_have_lines_and_jumps() {
        let p = [(0.0, 0.0), (4.0, 1.0), (4.0, 0.5), (8.0, 0.5)];
        assert_eq!([-1.0, 1.0, 4.0, 6.0, 9.0].map(|b| height(&p, b)), [0.0, 0.25, 0.5, 0.5, 0.5]);
    }

    #[test]
    fn notes_change_in_the_way_that_was_asked() {
        let ask: EditNotes =
            serde_json::from_value(json!({"track": 1, "clip": 1, "transpose": 12, "snap": 0.25, "velocity_times": 2.0, "length": 0.5}))
                .unwrap();
        let note = json!({"note_id": 3, "pitch": 48, "start_time": 1.1, "duration": 2.0, "velocity": 80.0});
        let new = change_note(&ask, &note, &mut || 1.0);
        assert_eq!(
            new,
            json!({"note_id": 3, "pitch": 60, "start_time": 1.0, "duration": 0.5, "velocity": 127.0})
        );
    }
}
