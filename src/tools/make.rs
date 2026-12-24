//! From a recording to the parts of a song: what is in it, and turning sound into notes, kits, slices, stems and grooves.

use super::window::on_clip;
use super::{Answer, Pitch, Server, away, brief};
use crate::audio;
use crate::bridge::{Live, call, set};
use crate::ears::Sound;
use crate::places::{Track, Which, clip, device, slot, text, track};
use crate::study::{Phrase, Study, keys_of, longest, note_json};
use crate::{knob as display, pitch, words};
use anyhow::{Context, Result, bail};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::thread::sleep;
use std::time::{Duration, Instant};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Analyze {
    /// Full path of a sound file, also from phones (m4a), messengers (opus) and videos (mp4).
    file: Option<PathBuf>,
    /// Instead: a clip in the set. Its track ...
    track: Option<Which>,
    /// ... and its number or name in the arrangement, or "slot 1".
    clip: Option<Which>,
    /// Only from this second of the file.
    from: Option<f64>,
    /// Only up to this second of the file.
    to: Option<f64>,
    /// Seconds of silence that end a phrase; 0.3 if left out.
    gap: Option<f64>,
    /// Also what is said, word by word. Needs a speech program that the person has set up.
    words: Option<bool>,
    /// Also the second of every attack, for example to cut there.
    attacks: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Into {
    /// A MIDI track with the beat as notes on a drum kit.
    Drums,
    /// A MIDI track with the notes of one voice or instrument.
    Melody,
    /// A MIDI track with the chords.
    Harmony,
    /// Its slices as pads of a Drum Rack, with a clip that plays them in the old order.
    Slices,
    /// A MIDI track with a Simpler that plays it.
    Simpler,
    /// A Drum Rack with it on one pad.
    Pad,
    /// Audio tracks with only the vocals, drums, bass and the rest (Live Suite on Windows).
    Stems,
    /// Its timing as a groove for other clips (Windows).
    Groove,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Convert {
    track: Which,
    /// The audio clip: number or name in the arrangement, or "slot 1".
    clip: Which,
    to: Into,
    /// Name for the new track.
    name: Option<String>,
    /// Slices: 0 to 1, more makes more slices.
    sensitivity: Option<f64>,
    /// Slices: this many equal ones instead of one per attack.
    regions: Option<usize>,
    /// Stems: only these, of vocals, drums, bass and others.
    stems: Option<Vec<String>>,
    /// Stems: better and slower.
    high_quality: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Pad {
    /// Full path of the sound.
    file: PathBuf,
    /// Only these seconds [from, to] of it.
    part: Option<[f64; 2]>,
    /// The note that plays it. If left out, the next free one from C1 on.
    note: Option<Pitch>,
    name: Option<String>,
    volume_db: Option<f64>,
    /// -50 left to 50 right.
    pan: Option<f64>,
    /// Semitones, -48 to 48.
    transpose: Option<f64>,
    /// Milliseconds until it has faded out, for shorter drums.
    decay_ms: Option<f64>,
    /// Pads with the same number (1 to 16) cut each other off, like open and closed hats.
    choke: Option<u8>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DrumRack {
    track: Which,
    /// A Drum Rack that is already on the track. A new one if left out.
    device: Option<Which>,
    /// Name for a new rack.
    name: Option<String>,
    /// A pad that already has a sound gets the new one instead.
    pads: Vec<Pad>,
}

/// How seconds of a sound file and beats of its clip belong together.
#[derive(Debug, PartialEq)]
struct Time(Vec<(f64, f64)>);

impl Time {
    fn across(&self, x: f64, from: impl Fn(&(f64, f64)) -> f64, to: impl Fn(&(f64, f64)) -> f64) -> f64 {
        let i = self
            .0
            .iter()
            .skip(1)
            .position(|p| x < from(p))
            .unwrap_or(self.0.len().saturating_sub(2));
        let (a, b) = (&self.0[i], &self.0[i + 1]);
        to(a) + (x - from(a)) * (to(b) - to(a)) / (from(b) - from(a))
    }
    fn beat(&self, second: f64) -> f64 {
        self.across(second, |p| p.0, |p| p.1)
    }
    fn second(&self, beat: f64) -> f64 {
        self.across(beat, |p| p.1, |p| p.0)
    }
}

/// Which part of its sound a clip plays, and when. All in beats of the clip, except `at` and `length`.
#[derive(Debug, PartialEq)]
struct Playing {
    /// Where it starts in the arrangement.
    at: Option<f64>,
    length: f64,
    start: f64,
    looped: Option<(f64, f64)>,
}

impl Playing {
    /// Beats from the start of the clip at which this beat of its content is heard.
    fn when(&self, beat: f64) -> Vec<f64> {
        let mut out = vec![];
        let first = beat - self.start;
        if first >= -1e-6 && self.looped.is_none_or(|(_, end)| beat < end - 1e-6) {
            out.push(first.max(0.0));
        }
        if let Some((a, b)) = self.looped
            && (a - 1e-6..b - 1e-6).contains(&beat)
        {
            out.extend(
                (0..)
                    .map(|k| b - self.start + f64::from(k) * (b - a) + beat - a)
                    .take_while(|t| *t < self.length - 1e-6),
            );
        }
        out.retain(|t| *t < self.length - 1e-6);
        out
    }

    /// The part of the content that is heard at all.
    fn part(&self) -> (f64, f64) {
        match self.looped {
            Some((a, b)) if self.start + self.length > b => (a.min(self.start), b),
            _ => (self.start, self.start + self.length),
        }
    }
}

struct Recording {
    file: PathBuf,
    playing: Playing,
    time: Time,
}

fn recording(live: &mut Live, path: &str) -> Result<Recording> {
    let c = live.fields(
        path,
        &[
            "is_audio_clip",
            "file_path",
            "start_time",
            "end_time",
            "start_marker",
            "loop_start",
            "loop_end",
            "looping",
            "warping",
            "is_arrangement_clip",
        ],
    )?;
    if c["is_audio_clip"] != true {
        bail!("that is a MIDI clip; only sound can be used here");
    }
    let n = |f: &str| c[f].as_f64().unwrap_or(0.0);
    let tempo = live.get("song/tempo")?.as_f64().unwrap_or(120.0);
    let warped = c["warping"] == true;
    // Without warping Live counts the places in a clip in seconds.
    let unit = if warped { 1.0 } else { tempo / 60.0 };
    let time = if warped {
        let m = live.list(&format!("{path}/warp_markers"), &["sample_time", "beat_time"])?;
        m.iter()
            .filter_map(|m| Some((m["sample_time"].as_f64()?, m["beat_time"].as_f64()?)))
            .collect()
    } else {
        vec![(0.0, 0.0), (1.0, unit)]
    };
    if time.len() < 2 {
        bail!("this clip has no warp markers");
    }
    let looped = (c["looping"] == true).then(|| (n("loop_start") * unit, n("loop_end") * unit));
    let start = if looped.is_some() { n("start_marker") } else { n("loop_start") } * unit;
    let arranged = c["is_arrangement_clip"] == true;
    let playing = Playing {
        at: arranged.then(|| n("start_time")),
        length: if arranged {
            n("end_time") - n("start_time")
        } else {
            n("loop_end") * unit - start
        },
        start,
        looped,
    };
    Ok(Recording {
        file: PathBuf::from(text(&c["file_path"])),
        playing,
        time: Time(time),
    })
}

fn hundredth(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn tell(p: &Analyze, clip: Option<Recording>) -> Result<Value> {
    /// More than this is too much to read at once.
    const MOST: usize = 60;
    let file = match (&p.file, &clip) {
        (Some(f), None) => f,
        (None, Some(c)) => &c.file,
        _ => bail!("give either a file, or a track and a clip"),
    };
    let (mut from, mut to) = (p.from.unwrap_or(0.0).max(0.0), p.to);
    if let Some(c) = &clip {
        let (a, b) = c.playing.part();
        from = from.max(c.time.second(a));
        to = Some(to.unwrap_or(f64::MAX).min(c.time.second(b)));
    }
    let sound = Sound::read(file, from, to)?;
    let said = if p.words == Some(true) { words::of(&sound)? } else { vec![] };
    let study = Study::new(&sound);
    let notes = study.notes(0.08);
    let (keys, tuning) = study.keys();
    let marks = |k: Vec<(String, f64)>| k.into_iter().take(3).map(|(n, m)| json!([n, hundredth(m)])).collect::<Vec<_>>();
    let phrases = study.phrases(p.gap.unwrap_or(0.3));
    // Speech programs are not exact to the tenth of a second, so a word can seem to lie between two phrases.
    let nearest = |t: f64| {
        let far = |f: &Phrase| (f.from - t).max(t - f.to).max(0.0);
        (0..phrases.len()).min_by(|a, b| far(&phrases[*a]).total_cmp(&far(&phrases[*b])))
    };
    let shown: Vec<Value> = phrases
        .iter()
        .enumerate()
        .take(MOST)
        .map(|(k, f)| {
            let inside = |t: f64| t >= f.from - 0.05 && t < f.to;
            let sung: Vec<Value> = notes
                .iter()
                .filter(|n| inside(n.at))
                .map(|n| {
                    let mut n = n.clone();
                    n.at += from;
                    note_json(&n)
                })
                .collect();
            let words: Vec<Value> = said
                .iter()
                .filter(|w| nearest((w.1 + w.2) / 2.0) == Some(k))
                .map(|w| json!([w.0, hundredth(w.1 + from), hundredth(w.2 + from)]))
                .collect();
            let beats: Vec<f64> = clip
                .iter()
                .flat_map(|c| {
                    let when = c.playing.when(c.time.beat(f.from + from));
                    when.into_iter().take(4).map(|b| hundredth(b + c.playing.at.unwrap_or(0.0)))
                })
                .collect();
            brief(json!({
                "from": hundredth(f.from + from), "to": hundredth(f.to + from), "db": f.level.round(),
                "heard at beat": if beats.is_empty() { Value::Null } else { json!(beats) },
                "words": if words.is_empty() { Value::Null } else { json!(words) },
                "notes": if sung.is_empty() { Value::Null } else { json!(sung) },
            }))
        })
        .collect();
    let tempo = study.tempo().map(|t| {
        json!({"bpm": hundredth(t.bpm), "clear": hundredth(t.clear), "or": t.others.into_iter().map(hundredth).collect::<Vec<_>>(), "first beat": hundredth(t.first_beat + from)})
    });
    let more = phrases.get(MOST).map(|f| {
        format!(
            "{} more phrases; go on with from: {}",
            phrases.len() - MOST,
            hundredth(f.from + from)
        )
    });
    Ok(brief(json!({
        "seconds": hundredth(sound.seconds()),
        "keys": if keys.first().is_some_and(|k| k.1 > 0.45) { json!(marks(keys)) } else { json!("no clear key") },
        "tuning in cents": tuning.round(),
        "tempo": tempo,
        "melody": if notes.is_empty() { Value::Null } else { json!({"keys": marks(keys_of(&notes)), "seconds per note": longest(&notes)}) },
        "phrases": shown,
        "how to read notes": if notes.is_empty() { Value::Null } else { json!("[note, second, length, cents off]") },
        "more": more,
        "attacks": (p.attacks == Some(true)).then(|| study.attacks().into_iter().map(|a| hundredth(a + from)).collect::<Vec<_>>()),
    })))
}

/// All tracks in order, with the number that is only theirs.
fn everybody(live: &mut Live) -> Result<Vec<(Value, String)>> {
    let all = live.list("song/tracks", &["@id", "name"])?;
    Ok(all.iter().map(|t| (t["@id"].clone(), text(&t["name"]))).collect())
}

/// Live makes tracks from sound on its own time. Waits until new ones are there and complete.
fn arrivals(live: &mut Live, before: &[(Value, String)], with_clip: bool) -> Result<Vec<Track>> {
    let start = Instant::now();
    let mut last = (vec![], Instant::now());
    loop {
        let new: Vec<Track> = everybody(live)?
            .into_iter()
            .enumerate()
            .filter(|(_, t)| !before.iter().any(|b| b.0 == t.0))
            .map(|(i, (_, name))| Track {
                path: format!("song/tracks/{i}"),
                name,
            })
            .collect();
        let mut ready = !new.is_empty();
        if with_clip {
            for t in &new {
                ready &= !clips_of(live, &t.path)?.is_empty();
            }
        }
        let names: Vec<String> = new.iter().map(|t| t.path.clone()).collect();
        if names != last.0 || !ready {
            last = (names, Instant::now());
        } else if last.1.elapsed() > Duration::from_millis(400) {
            return Ok(new);
        }
        if start.elapsed() > Duration::from_secs(120) {
            bail!("Live has not finished this within two minutes; look at the set again later");
        }
        sleep(Duration::from_millis(80));
    }
}

/// Paths of all clips on a track.
fn clips_of(live: &mut Live, t: &str) -> Result<Vec<String>> {
    let c = live.fields(t, &["arrangement_clips[].length", "clip_slots[].has_clip"])?;
    let list = |f: &str| c[f].as_array().cloned().unwrap_or_default();
    let mut out: Vec<String> = (0..list("arrangement_clips[].length").len())
        .map(|i| format!("{t}/arrangement_clips/{i}"))
        .collect();
    out.extend(
        list("clip_slots[].has_clip")
            .iter()
            .enumerate()
            .filter(|(_, h)| **h == true)
            .map(|(i, _)| format!("{t}/clip_slots/{i}/clip")),
    );
    Ok(out)
}

fn report(live: &mut Live, tracks: &[Track], source: &Which) -> Result<Vec<Value>> {
    let arranged = slot(source)?.is_none();
    let mut out = vec![];
    for t in tracks {
        let name = live.get(&format!("{}/name", t.path))?;
        let mut clips = vec![];
        for c in clips_of(live, &t.path)? {
            let f = live.fields(&c, &["name", "start_time", "end_time", "length", "is_midi_clip"])?;
            let notes = if f["is_midi_clip"] == true {
                json!(live.op(json!({"op": "notes", "path": c, "whole": true}))?.as_array().map(Vec::len))
            } else {
                Value::Null
            };
            clips.push(brief(json!({"name": f["name"], "from": if arranged { f["start_time"].clone() } else { Value::Null }, "to": if arranged { f["end_time"].clone() } else { Value::Null }, "length": if arranged { Value::Null } else { f["length"].clone() }, "notes": notes})));
        }
        out.push(json!({"track": name, "clips": clips}));
    }
    Ok(out)
}

fn rename(live: &mut Live, tracks: &[Track], name: &Option<String>) -> Result<()> {
    if let (Some(n), [t, ..]) = (name, tracks) {
        live.op(set(&t.path, "name", n.as_str()))?;
    }
    Ok(())
}

/// A Drum Rack with the slices of a clip and a clip that plays them just as they were.
fn slices(live: &mut Live, path: &str, p: &Convert) -> Result<Vec<Track>> {
    let r = recording(live, path)?;
    let before = everybody(live)?;
    live.op(json!({"op": "convert", "how": "create_midi_track_with_simpler", "args": [{"path": path}]}))?;
    let new = arrivals(live, &before, false)?;
    let t = &new[0].path;
    let simpler = format!("{t}/devices/0");
    let sample = format!("{simpler}/sample");
    let (a, b) = r.playing.part();
    let rate = live.get(&format!("{sample}/sample_rate"))?.as_f64().unwrap_or(44100.0);
    let last = live.get(&format!("{sample}/length"))?.as_f64().unwrap_or(0.0) - 1.0;
    let edge = |beat: f64| json!((r.time.second(beat) * rate).round().clamp(0.0, last) as i64);
    let mut ops = vec![
        set(&simpler, "playback_mode", 2),
        set(&sample, "start_marker", 0),
        set(&sample, "end_marker", edge(b)),
        set(&sample, "start_marker", edge(a)),
    ];
    match (p.regions, p.sensitivity) {
        (Some(n), None) => ops.extend([set(&sample, "slicing_style", 2), set(&sample, "slicing_region_count", n)]),
        (None, s) => {
            ops.push(set(&sample, "slicing_style", 0));
            ops.extend(s.map(|s| set(&sample, "slicing_sensitivity", s)));
        }
        _ => bail!("give either sensitivity or regions"),
    }
    live.ops(ops)?;
    sleep(Duration::from_millis(150));
    let cuts: Vec<f64> = live
        .get(&format!("{sample}/slices"))?
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .collect();
    if cuts.is_empty() {
        bail!("Live found no slices in it");
    }
    live.op(json!({"op": "convert", "how": "sliced_simpler_to_drum_rack", "args": [{"path": simpler}]}))?;
    let start = Instant::now();
    while live.get(&format!("{simpler}/class_name"))? != "DrumGroupDevice" {
        if start.elapsed() > Duration::from_secs(30) {
            bail!("Live did not make a Drum Rack from the slices");
        }
        sleep(Duration::from_millis(60));
    }
    let pads = live.list(&format!("{simpler}/chains"), &["in_note"])?;
    let mut notes: Vec<(f64, i64)> = vec![];
    for (cut, pad) in cuts.iter().zip(&pads) {
        let beat = r.time.beat(cut / rate).max(a);
        notes.extend(r.playing.when(beat).into_iter().map(|w| (w, pad["in_note"].as_i64().unwrap_or(36))));
    }
    notes.sort_by(|x, y| x.0.total_cmp(&y.0));
    let ends = notes.iter().skip(1).map(|n| n.0).chain([r.playing.length]).collect::<Vec<_>>();
    let notes: Vec<Value> = notes
        .iter()
        .zip(ends)
        .map(|((at, note), end)| json!([note, at, (end - at).max(0.01), 100.0]))
        .collect();
    let made = match (r.playing.at, slot(&p.clip)?) {
        (Some(at), _) => {
            live.op(call(t, "create_midi_clip", json!([at, r.playing.length])))?;
            format!("{t}/arrangement_clips/0")
        }
        (None, Some(n)) => {
            live.op(call(format!("{t}/clip_slots/{n}"), "create_clip", json!([r.playing.length])))?;
            format!("{t}/clip_slots/{n}/clip")
        }
        _ => bail!("the clip is neither in the arrangement nor in a slot"),
    };
    let name = live.get(&format!("{path}/name"))?;
    live.ops(vec![
        json!({"op": "add_notes", "path": made, "notes": notes}),
        set(&made, "name", name),
    ])?;
    Ok(new)
}

/// The clip in a slot: Live's menu knows no other way to say which clip is meant. For one in the arrangement
/// that is a copy, which `work` may use and which then goes away again.
fn in_a_slot<T>(live: &mut Live, t: &Track, which: &Which, work: impl FnOnce(&mut Live, usize) -> Result<T>) -> Result<T> {
    if let Some(n) = slot(which)? {
        clip(live, t, which)?;
        return work(live, n);
    }
    let path = clip(live, t, which)?;
    let slots = live.list(&format!("{}/clip_slots", t.path), &["has_clip"])?;
    let free = slots.iter().position(|s| s["has_clip"] == false);
    let n = free.unwrap_or(slots.len());
    if free.is_none() {
        live.op(call("song", "create_scene", json!([-1])))?;
    }
    let id = live.fields(&t.path, &["@id"])?["@id"].clone();
    let done = live
        .op(json!({"op": "to_slot", "path": path, "to": format!("{}/clip_slots/{n}", t.path)}))
        .and_then(|_| work(live, n));
    // The track may have moved.
    if let Some(i) = everybody(live)?.iter().position(|t| t.0 == id) {
        let mut ops = vec![];
        if live.get(&format!("song/tracks/{i}/clip_slots/{n}/has_clip"))? == true {
            ops.push(call(format!("song/tracks/{i}/clip_slots/{n}"), "delete_clip", json!([])));
        }
        if free.is_none() {
            ops.push(call("song", "delete_scene", json!([n])));
        }
        live.ops(ops)?;
    }
    done
}

const STEMS: [&str; 4] = ["Vocals", "Drums", "Bass", "Others"];

fn stems(live: &mut Live, t: &Track, p: &Convert) -> Result<Vec<Track>> {
    let wanted = match &p.stems {
        None => STEMS.to_vec(),
        Some(w) => {
            let mut all = vec![];
            for w in w {
                all.push(
                    *STEMS
                        .iter()
                        .find(|s| s.eq_ignore_ascii_case(w))
                        .context("stems are vocals, drums, bass and others")?,
                );
            }
            all
        }
    };
    if wanted.is_empty() {
        bail!("choose at least one stem");
    }
    let path = clip(live, t, &p.clip)?;
    let r = recording(live, &path)?;
    if let (Some(_), Some((a, b))) = (r.playing.at, r.playing.looped)
        && r.playing.start + r.playing.length > b + 1e-6
        && (r.playing.start - a).abs() > 1e-6
    {
        bail!("this clip starts in the middle of its loop; make one piece of it first (`menu`: Consolidate)");
    }
    in_a_slot(live, t, &p.clip, |live, n| {
        let before = everybody(live)?;
        let mut switches: Vec<(&str, Option<bool>)> = STEMS.iter().map(|s| (*s, Some(wanted.contains(s)))).collect();
        switches.extend([
            ("Merge Stems", Some(false)),
            ("Quality Mode", Some(p.high_quality == Some(true))),
            ("Separate", None),
        ]);
        on_clip(live, &t.path, n, "Separate Stems to New Audio Tracks", &switches)?;
        let mut new = arrivals(live, &before, false)?;
        // Live puts them into a group.
        let mut with = vec![];
        for q in new.drain(..) {
            if live.get(&format!("{}/clip_slots/{n}/has_clip", q.path))? == true {
                with.push(q);
            }
        }
        if with.is_empty() {
            bail!("Live made no stems");
        }
        let Some(at) = r.playing.at else { return Ok(with) };
        for q in &with {
            let from = format!("{}/clip_slots/{n}/clip", q.path);
            let one = live.fields(&from, &["loop_start", "loop_end"])?;
            let long = one["loop_end"].as_f64().unwrap_or(0.0) - one["loop_start"].as_f64().unwrap_or(0.0);
            let mut place = at;
            while long > 0.0 && place < at + r.playing.length - 1e-4 {
                live.op(call(&q.path, "duplicate_clip_to_arrangement", json!([{"path": from}, place])))?;
                place += long;
            }
            let end = at + r.playing.length;
            if place > end + 1e-4 {
                let clips = live.list(&format!("{}/arrangement_clips", q.path), &["start_time", "end_time"])?;
                if let Some((i, c)) = clips.iter().enumerate().next_back() {
                    let start = c["start_time"].clone();
                    live.op(json!({"op": "pieces", "path": format!("{}/arrangement_clips/{i}", q.path), "take": [[start, end, start]], "move": true}))?;
                }
            }
            live.op(call(format!("{}/clip_slots/{n}", q.path), "delete_clip", json!([])))?;
        }
        Ok(with)
    })
}

fn groove(live: &mut Live, t: &Track, p: &Convert) -> Result<Value> {
    const POOL: &str = "song/groove_pool/grooves";
    let before: Vec<Value> = live.list(POOL, &["@id"])?.iter().map(|g| g["@id"].clone()).collect();
    in_a_slot(live, t, &p.clip, |live, n| on_clip(live, &t.path, n, "Extract Groove(s)", &[]))?;
    let start = Instant::now();
    loop {
        let all = live.list(POOL, &["@id", "name"])?;
        if let Some(i) = all.iter().position(|g| !before.contains(&g["@id"])) {
            if let Some(n) = &p.name {
                live.op(set(format!("{POOL}/{i}"), "name", n.as_str()))?;
            }
            let name = live.get(&format!("{POOL}/{i}/name"))?;
            return Ok(json!({"groove": name, "next": "give it to other clips with edit_clip (groove)"}));
        }
        if start.elapsed() > Duration::from_secs(30) {
            bail!("Live took no groove from this clip");
        }
        sleep(Duration::from_millis(100));
    }
}

#[tool_router(router = make_tools, vis = "pub(super)")]
impl Server {
    #[tool(
        description = "Hear what is in a recording (a file or a clip): its phrases with start and end, the notes somebody sings or speaks, key, tuning, tempo with first beat, and if wanted the words and attacks. The way to find the best second of a voice note, the chords that fit under it and the place to cut. Short speech has no real key; the notes per phrase say more there.",
        annotations(read_only_hint = true)
    )]
    async fn analyze(&self, Parameters(p): Parameters<Analyze>) -> Answer {
        let read_only = self.read_only;
        away(move || {
            let r = match (&p.track, &p.clip) {
                (Some(t), Some(c)) => {
                    let live = &mut Live::connect(read_only)?;
                    let t = track(live, t)?;
                    let path = clip(live, &t, c)?;
                    Some(recording(live, &path)?)
                }
                (None, None) => None,
                _ => bail!("give both the track and the clip"),
            };
            tell(&p, r)
        })
        .await
    }

    #[tool(
        description = "Turn an audio clip into something to play with, on new tracks: notes (drums, melody, harmony), slices on a Drum Rack, a Simpler, a pad, its stems, or its groove. The clip itself stays as it is.",
        annotations(destructive_hint = false)
    )]
    async fn convert(&self, Parameters(p): Parameters<Convert>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let path = clip(live, &t, &p.clip)?;
            if live.get(&format!("{path}/is_audio_clip"))? != true {
                bail!("that is a MIDI clip; only sound can be converted");
            }
            let how = |live: &mut Live, how: &str, notes: Option<&str>| {
                let before = everybody(live)?;
                live.op(brief(
                    json!({"op": "convert", "how": how, "args": [{"path": path}], "notes": notes}),
                ))?;
                arrivals(live, &before, notes.is_some())
            };
            let new = match p.to {
                Into::Drums => how(live, "audio_to_midi_clip", Some("drums")),
                Into::Melody => how(live, "audio_to_midi_clip", Some("melody")),
                Into::Harmony => how(live, "audio_to_midi_clip", Some("harmony")),
                Into::Simpler => how(live, "create_midi_track_with_simpler", None),
                Into::Pad => how(live, "create_drum_rack_from_audio_clip", None),
                Into::Slices => slices(live, &path, &p),
                Into::Stems => stems(live, &t, &p),
                Into::Groove => return groove(live, &t, &p),
            }?;
            if p.to != Into::Stems {
                rename(live, &new, &p.name)?;
            }
            Ok(json!({"new": report(live, &new, &p.clip)?}))
        })
        .await
    }

    #[tool(
        description = "Build a drum kit from sound files: a Drum Rack with each sound on its own pad, tuned, shortened and balanced; or put other sounds on the pads of one that is there.",
        annotations(destructive_hint = true)
    )]
    async fn drum_rack(&self, Parameters(p): Parameters<DrumRack>) -> Answer {
        self.live(move |live| {
            let t = track(live, &p.track)?;
            let mut files = vec![];
            for q in &p.pads {
                files.push(audio::for_live(live, &q.file, q.part)?);
            }
            let rack = match &p.device {
                Some(d) => device(live, &t, d)?,
                None => {
                    let n = live.list(&format!("{}/devices", t.path), &["name"])?.len();
                    live.op(call(&t.path, "insert_device", json!(["Drum Rack", n])))?;
                    // An instrument goes in front of the effects, wherever it was asked for.
                    let all = live.list(&format!("{}/devices", t.path), &["class_name"])?;
                    let i = all
                        .iter()
                        .rposition(|d| d["class_name"] == "DrumGroupDevice")
                        .context("Live did not add a Drum Rack")?;
                    let path = format!("{}/devices/{i}", t.path);
                    if let Some(n) = &p.name {
                        live.op(set(&path, "name", n.as_str()))?;
                    }
                    path
                }
            };
            if live.get(&format!("{rack}/class_name"))? != "DrumGroupDevice" {
                bail!("that is not a Drum Rack");
            }
            let mut out = vec![];
            for (q, file) in p.pads.iter().zip(&files) {
                let chains = live.list(&format!("{rack}/chains"), &["in_note", "devices[].class_name"])?;
                let taken = |n: i64| chains.iter().position(|c| c["in_note"] == n);
                let note = match &q.note {
                    Some(n) => n.number()?,
                    None => (36..128).find(|n| taken(*n).is_none()).context("all pads are taken")?,
                };
                let chain = match taken(note) {
                    Some(i) => format!("{rack}/chains/{i}"),
                    None => {
                        live.op(call(&rack, "insert_chain", json!([])))?;
                        let path = format!("{rack}/chains/{}", chains.len());
                        live.op(set(&path, "in_note", note))?;
                        // Live keeps them in the order of their notes or not; only the note says which one it is.
                        let now = live.list(&format!("{rack}/chains"), &["in_note"])?;
                        let i = now.iter().position(|c| c["in_note"] == note).context("Live did not add a pad")?;
                        format!("{rack}/chains/{i}")
                    }
                };
                let inside = live.list(&format!("{chain}/devices"), &["class_name"])?;
                let simpler = match inside.iter().position(|d| d["class_name"] == "OriginalSimpler") {
                    Some(i) => format!("{chain}/devices/{i}"),
                    None if inside.is_empty() => {
                        live.op(call(&chain, "insert_device", json!(["Simpler"])))?;
                        format!("{chain}/devices/0")
                    }
                    None => bail!("the pad {} has another instrument on it", pitch::name(note)),
                };
                live.op(call(&simpler, "replace_sample", json!([file])))?;
                let name = q
                    .name
                    .clone()
                    .unwrap_or_else(|| q.file.file_stem().unwrap_or_default().to_string_lossy().into_owned());
                let mut ops = vec![
                    set(&simpler, "playback_mode", 1),
                    set(&chain, "name", name.as_str()),
                    set(&simpler, "name", name.as_str()),
                ];
                let mixer = format!("{chain}/mixer_device");
                if let Some(v) = q.volume_db {
                    ops.push(super::edit::db(live, &format!("{mixer}/volume"), v)?);
                }
                ops.extend(q.pan.map(|v| set(format!("{mixer}/panning"), "value", (v / 50.0).clamp(-1.0, 1.0))));
                ops.extend(q.choke.map(|v| set(&chain, "choke_group", v)));
                live.ops(ops)?;
                let mut turn = |name: &str, shown: String| -> Result<()> {
                    let all = live.list(&format!("{simpler}/parameters"), &["name"])?;
                    let i = all
                        .iter()
                        .position(|k| k["name"] == name)
                        .with_context(|| format!("this Simpler has no {name:?}"))?;
                    let k = format!("{simpler}/parameters/{i}");
                    let v = display::value_for(live, &k, &shown)?;
                    live.op(set(&k, "value", v)).map(|_| ())
                };
                if let Some(v) = q.transpose {
                    turn("Transpose", format!("{v} st"))?;
                }
                if let Some(v) = q.decay_ms {
                    turn("Fade Out", format!("{v} ms"))?;
                }
                out.push(json!([pitch::name(note), name]));
            }
            Ok(json!({"rack": live.get(&format!("{rack}/name"))?, "pads": out}))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_says_when_its_content_is_heard() {
        // Not looped, 4 beats from beat 2 of the content
        let once = Playing {
            at: Some(16.0),
            length: 4.0,
            start: 2.0,
            looped: None,
        };
        assert_eq!(
            (once.when(2.0), once.when(5.5), once.when(1.0), once.when(6.0)),
            (vec![0.0], vec![3.5], vec![], vec![])
        );
        assert_eq!(once.part(), (2.0, 6.0));
        // Starts at 1, then goes round from 0 to 4
        let round = Playing {
            at: Some(0.0),
            length: 10.0,
            start: 1.0,
            looped: Some((0.0, 4.0)),
        };
        assert_eq!(
            (round.when(0.0), round.when(1.0), round.when(3.5)),
            (vec![3.0, 7.0], vec![0.0, 4.0, 8.0], vec![2.5, 6.5])
        );
        assert_eq!(round.part(), (0.0, 4.0));
        // A loop that is cut off before it repeats
        let short = Playing {
            at: Some(0.0),
            length: 2.0,
            start: 0.0,
            looped: Some((0.0, 4.0)),
        };
        assert_eq!((short.when(1.0), short.when(3.0), short.part()), (vec![1.0], vec![], (0.0, 2.0)));
    }

    #[test]
    fn warp_markers_connect_seconds_and_beats() {
        let t = Time(vec![(0.0, 0.0), (1.0, 2.0), (2.0, 6.0)]);
        for (second, beat) in [(0.5, 1.0), (1.5, 4.0), (3.0, 10.0), (-1.0, -2.0)] {
            assert_eq!((t.beat(second), t.second(beat)), (beat, second));
        }
    }
}
