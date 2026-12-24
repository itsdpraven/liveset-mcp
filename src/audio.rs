//! Reading sound files of every usual kind, also recordings from phones and messengers that Live refuses.

use crate::bridge::Live;
use crate::ears::Sound;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::json;
use std::path::{Path, PathBuf};
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

struct Opened {
    format: Box<dyn FormatReader>,
    track: u32,
    codec: AudioCodecParameters,
    /// Samples at the start that only warm up the decoder.
    delay: usize,
}

fn open(path: &Path) -> Result<Opened> {
    let file = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
    let mut hint = Hint::new();
    if let Some(e) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(e);
    }
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let format = symphonia::default::get_probe()
        .probe(&hint, stream, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| anyhow!("{} is not a sound file that can be read: {e}", path.display()))?;
    let t = format.default_track(TrackType::Audio).context("there is no sound in that file")?;
    let codec = t
        .codec_params
        .as_ref()
        .and_then(|c| c.audio())
        .context("there is no sound in that file")?
        .clone();
    let (track, delay) = (t.id, t.delay.unwrap_or(0) as usize);
    Ok(Opened {
        format,
        track,
        codec,
        delay,
    })
}

/// The file up to this second, or all of it, as one list of samples per channel.
pub fn decode(path: &Path, to: Option<f64>) -> Result<Sound> {
    let mut o = open(path)?;
    let mut channels: Vec<Vec<f32>> = vec![];
    let mut rate = o.codec.sample_rate.unwrap_or(48000);
    let opus = o.codec.codec == CODEC_ID_OPUS;
    // An hour long tape need not be read to the end for a line at its start.
    let enough =
        |got: &[Vec<f32>], rate: u32| to.is_some_and(|t| got.first().is_some_and(|c| c.len() as f64 > (t + 0.5) * f64::from(rate)));
    if opus {
        let n = o.codec.channels.as_ref().map_or(1, |c| c.count()).clamp(1, 2);
        rate = 48000;
        channels = vec![vec![]; n];
        let mut decoder = ruopus::OpusDecoder::try_with_rate(rate, n).map_err(|e| anyhow!("{e}"))?;
        while !enough(&channels, rate)
            && let Some(p) = next(&mut *o.format)?
        {
            // A damaged piece is left out, as players do.
            if p.track_id == o.track
                && let Ok(block) = decoder.decode_packet(&p.data)
            {
                for (i, x) in block.iter().enumerate() {
                    channels[i % n].push(*x);
                }
            }
        }
        for c in &mut channels {
            c.drain(..o.delay.min(c.len()));
        }
    } else {
        let mut decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&o.codec, &AudioDecoderOptions::default())
            .map_err(|e| anyhow!("cannot read this kind of sound: {e}"))?;
        let mut block: Vec<Vec<f32>> = vec![];
        while !enough(&channels, rate)
            && let Some(p) = next(&mut *o.format)?
        {
            if p.track_id != o.track {
                continue;
            }
            match decoder.decode(&p) {
                Ok(b) => {
                    rate = b.spec().rate();
                    b.copy_to_vecs_planar(&mut block);
                }
                Err(Error::DecodeError(_) | Error::IoError(_)) => continue,
                Err(e) => bail!("cannot read this sound: {e}"),
            }
            channels.resize(channels.len().max(block.len()), vec![]);
            for (all, new) in channels.iter_mut().zip(&block) {
                all.extend_from_slice(new);
            }
        }
    }
    if channels.first().is_none_or(Vec::is_empty) {
        bail!("there is no sound in {}", path.display());
    }
    Ok(Sound { rate, channels })
}

fn next(format: &mut dyn FormatReader) -> Result<Option<symphonia::core::packet::Packet>> {
    match format.next_packet() {
        Ok(p) => Ok(p),
        // Recordings that were cut off end like this.
        Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
        Err(e) => bail!("cannot read this sound: {e}"),
    }
}

/// Whether Live opens this file itself. An .ogg can hold two kinds of sound, and Live knows only the older one.
fn live_knows(path: &Path) -> bool {
    let end = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    match end.as_str() {
        "wav" | "aif" | "aiff" | "aifc" | "flac" | "mp3" => true,
        "ogg" => open(path).is_ok_and(|o| o.codec.codec != CODEC_ID_OPUS),
        _ => false,
    }
}

/// Is this the copy from last time? The name says little: phones call every recording the same.
fn same(file: &Path, sound: &Sound) -> bool {
    Sound::read(file, 0.0, None).is_ok_and(|s| {
        s.rate == sound.rate
            && s.channels.len() == sound.channels.len()
            && s.channels
                .iter()
                .zip(&sound.channels)
                .all(|(a, b)| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4))
    })
}

/// The file itself if Live can open it, or else a WAV copy, kept where Live keeps imported samples.
/// With `part` always a copy, with only those seconds in it.
pub fn for_live(live: &mut Live, file: &Path, part: Option<[f64; 2]>) -> Result<PathBuf> {
    if !file.is_file() {
        bail!("there is no file {}", file.display());
    }
    if part.is_some() || !live_knows(file) {
        live.may_change()?; // read-only means no new files either
    }
    let mut stem = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let sound = match part {
        None if live_knows(file) => return Ok(file.to_owned()),
        None => decode(file, None)?,
        Some([from, to]) => {
            stem = format!("{stem} {from:.2}-{to:.2}");
            let mut s = Sound::read(file, from, Some(to))?;
            s.soften(0.004);
            s
        }
    };
    let set = PathBuf::from(live.get("song/file_path")?.as_str().unwrap_or_default());
    let project = set.parent().filter(|p| p.join("Ableton Project Info").is_dir()).map(Path::to_owned);
    let home = match project {
        Some(p) => p,
        None => {
            let library = live.op(json!({"op": "hello"}))?["library"].as_str().map(PathBuf::from);
            library.context("the script in Live is older than this program; run `liveset-mcp install` and restart Live")?
        }
    };
    let folder = home.join("Samples").join("Imported");
    std::fs::create_dir_all(&folder).with_context(|| format!("cannot make {}", folder.display()))?;
    for n in 1.. {
        let to = folder.join(if n == 1 { format!("{stem}.wav") } else { format!("{stem} {n}.wav") });
        if !to.exists() {
            sound.write(&to, false)?;
            return Ok(to);
        }
        if same(&to, &sound) {
            return Ok(to);
        }
    }
    unreachable!("some name is free")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second with 440 Hz on the left and 660 Hz on the right, in every format people send each other.
    #[test]
    fn every_format_sounds_the_same() {
        for end in ["m4a", "opus", "mp3", "flac", "ogg", "webm"] {
            let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sounds/tone").with_extension(end);
            let s = decode(&file, None).unwrap_or_else(|e| panic!("{end}: {e:#}"));
            assert_eq!(s.channels.len(), 2, "{end}");
            assert!((s.seconds() - 1.0).abs() < 0.08, "{end} has {} seconds", s.seconds());
            for (c, hz) in s.channels.iter().zip([440.0, 660.0]) {
                let middle = &c[c.len() / 4..c.len() * 3 / 4];
                let turns = middle.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64;
                let heard = turns * f64::from(s.rate) / middle.len() as f64;
                let top = middle.iter().copied().fold(0.0, f32::max);
                assert!((heard - hz).abs() < 6.0 && (top - 0.4).abs() < 0.06, "{end}: {heard} Hz, {top}");
            }
        }
    }

    #[test]
    fn a_part_is_exact_and_does_not_click() {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sounds/tone.flac");
        let mut s = Sound::read(&file, 0.25, Some(0.75)).unwrap();
        assert_eq!(s.channels[0].len(), 22050);
        s.soften(0.004);
        assert_eq!((s.channels[0][0], s.channels[0][22049]), (0.0, 0.0));
        assert!(Sound::read(&file, 3.0, Some(4.0)).is_err());
        assert!(decode(&file.with_file_name("tone.txt"), None).is_err());
    }

    #[test]
    fn another_recording_of_the_same_length_is_not_the_same() {
        let sound = |hz: f32| Sound {
            rate: 8000,
            channels: vec![
                (0..8000)
                    .map(|i| (i as f32 * hz / 8000.0 * std::f32::consts::TAU).sin() * 0.5)
                    .collect(),
            ],
        };
        let file = std::env::temp_dir().join(format!("liveset-mcp-same-{}.wav", std::process::id()));
        sound(200.0).write(&file, false).unwrap();
        let answers = [same(&file, &sound(200.0)), same(&file, &sound(201.0))];
        std::fs::remove_file(&file).unwrap();
        assert_eq!(answers, [true, false]);
        assert!(!same(&file, &sound(200.0)), "no file at all");
    }

    #[test]
    fn only_what_live_cannot_open_is_copied() {
        let file = |n: &str| Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sounds").join(n);
        let known: Vec<bool> = ["tone.flac", "tone.mp3", "tone.ogg", "tone.opus", "tone.m4a", "tone.webm"]
            .map(|n| live_knows(&file(n)))
            .into();
        assert_eq!(known, [true, true, true, false, false, false]);
    }
}
