//! Measuring a sound file: loudness, peaks, tone and stereo width.

use anyhow::{Context, Result, bail};
use ebur128::{EbuR128, Mode};
use realfft::RealFftPlanner;
use serde_json::{Map, Value, json};
use std::path::Path;

pub struct Sound {
    pub rate: u32,
    pub channels: Vec<Vec<f32>>,
}

const BANDS: [(&str, f64, f64); 7] = [
    ("sub 20-60 Hz", 20.0, 60.0),
    ("bass 60-150 Hz", 60.0, 150.0),
    ("low mids 150-500 Hz", 150.0, 500.0),
    ("mids 500 Hz-2 kHz", 500.0, 2000.0),
    ("presence 2-5 kHz", 2000.0, 5000.0),
    ("highs 5-10 kHz", 5000.0, 10000.0),
    ("air 10-20 kHz", 10000.0, 20000.0),
];
const SILENCE: f64 = -100.0;

/// Decibels for a power (not an amplitude).
fn db(power: f64) -> f64 {
    if power > 0.0 { (10.0 * power.log10()).max(-150.0) } else { -150.0 }
}

fn round(x: f64) -> Value {
    if x.is_finite() {
        json!((x * 100.0).round() / 100.0)
    } else {
        Value::Null
    }
}

/// Leaves only this part of a WAV file, in the format it has.
pub fn cut(path: &Path, from: f64, to: f64) -> Result<()> {
    let all = std::fs::read(path)?;
    let mut r = hound::WavReader::new(std::io::Cursor::new(&all))?;
    let spec = r.spec();
    let at = |t: f64| ((t.max(0.0) * f64::from(spec.sample_rate)) as u32).min(all.len() as u32);
    let first = at(from).min(r.duration());
    r.seek(first)?;
    let want = (at(to) - first) as usize * spec.channels as usize;
    let mut w = hound::WavWriter::create(path, spec).with_context(|| format!("cannot write {}", path.display()))?;
    match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().take(want).try_for_each(|s| w.write_sample(s?))?,
        hound::SampleFormat::Int => r.samples::<i32>().take(want).try_for_each(|s| w.write_sample(s?))?,
    }
    Ok(w.finalize()?)
}

impl Sound {
    /// Reads a sound file, or the part of it from `from` to `to` in seconds.
    pub fn read(path: &Path, from: f64, to: Option<f64>) -> Result<Self> {
        let wav = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"));
        // The short way for WAV files; the few kinds it does not know go the long way.
        let Some(mut r) = wav.then(|| hound::WavReader::open(path).ok()).flatten() else {
            return crate::audio::decode(path, to)?.part(from, to);
        };
        let spec = r.spec();
        let (n, rate) = (spec.channels as usize, spec.sample_rate);
        let first = (from.max(0.0) * f64::from(rate)) as u32;
        let last = to.map_or(r.duration(), |t| ((t.max(0.0) * f64::from(rate)) as u32).min(r.duration()));
        if first >= last {
            bail!(
                "that part is empty; the file is {:.2} seconds long",
                f64::from(r.duration()) / f64::from(rate)
            );
        }
        r.seek(first)?;
        let want = (last - first) as usize * n;
        let all: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => r.samples::<f32>().take(want).collect::<Result<_, _>>()?,
            hound::SampleFormat::Int => {
                let full = (1i64 << (spec.bits_per_sample - 1)) as f32;
                r.samples::<i32>()
                    .take(want)
                    .map(|s| s.map(|s| s as f32 / full))
                    .collect::<Result<_, _>>()?
            }
        };
        let channels = (0..n).map(|c| all.iter().skip(c).step_by(n).copied().collect()).collect();
        Ok(Self { rate, channels })
    }

    fn part(mut self, from: f64, to: Option<f64>) -> Result<Self> {
        let all = self.seconds();
        let at = |t: f64| ((t.max(0.0) * f64::from(self.rate)) as usize).min(self.channels[0].len());
        let (first, last) = (at(from), to.map_or(self.channels[0].len(), at));
        if first >= last {
            bail!("that part is empty; the file is {all:.2} seconds long");
        }
        for c in &mut self.channels {
            c.truncate(last);
            c.drain(..first);
        }
        Ok(self)
    }

    /// As a WAV file: with 32 bit floating point nothing gets lost or clipped, but some programs only know 16 bit.
    pub fn write(&self, path: &Path, simple: bool) -> Result<()> {
        let spec = hound::WavSpec {
            channels: self.channels.len() as u16,
            sample_rate: self.rate,
            bits_per_sample: if simple { 16 } else { 32 },
            sample_format: if simple {
                hound::SampleFormat::Int
            } else {
                hound::SampleFormat::Float
            },
        };
        let mut w = hound::WavWriter::create(path, spec).with_context(|| format!("cannot write {}", path.display()))?;
        for i in 0..self.channels[0].len() {
            for c in &self.channels {
                if simple {
                    w.write_sample((c[i].clamp(-1.0, 1.0) * 32767.0).round() as i16)?;
                } else {
                    w.write_sample(c[i])?;
                }
            }
        }
        Ok(w.finalize()?)
    }

    /// Fades both ends in this many seconds, so that a cut does not click.
    pub fn soften(&mut self, seconds: f64) {
        for c in &mut self.channels {
            let n = ((seconds * f64::from(self.rate)) as usize).min(c.len() / 2);
            let last = c.len() - 1;
            for i in 0..n {
                let g = i as f32 / n as f32;
                c[i] *= g;
                c[last - i] *= g;
            }
        }
    }

    pub fn seconds(&self) -> f64 {
        self.channels[0].len() as f64 / f64::from(self.rate)
    }

    /// Average power per frequency band, both channels together.
    fn bands(&self) -> Vec<f64> {
        const N: usize = 8192;
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
        let window: Vec<f32> = (0..N)
            .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos())
            .collect();
        let scale = 2.0 / (N as f64 * window.iter().map(|w| f64::from(w * w)).sum::<f64>());
        let mut power = vec![0.0f64; N / 2 + 1];
        let (mut input, mut out) = (fft.make_input_vec(), fft.make_output_vec());
        let mut rounds = 0usize;
        for ch in &self.channels {
            let mut at = 0;
            loop {
                for (i, x) in input.iter_mut().enumerate() {
                    *x = ch.get(at + i).copied().unwrap_or(0.0) * window[i];
                }
                fft.process(&mut input, &mut out).expect("buffer sizes come from the plan");
                for (p, c) in power.iter_mut().zip(&out) {
                    *p += f64::from(c.norm_sqr());
                }
                rounds += 1;
                at += N / 2;
                if at + N > ch.len() {
                    break;
                }
            }
        }
        let hz = f64::from(self.rate) / N as f64;
        let per = scale / rounds as f64;
        let part = |lo: f64, hi: f64| {
            power
                .iter()
                .enumerate()
                .filter(|&(i, _)| (lo..hi).contains(&(i as f64 * hz)))
                .map(|(_, p)| p * per)
                .sum::<f64>()
        };
        BANDS.iter().map(|&(_, lo, hi)| db(part(lo, hi))).collect()
    }

    pub fn measure(&self) -> Result<Measured> {
        let frames = self.channels[0].len();
        let mut meter = EbuR128::new(self.channels.len() as u32, self.rate, Mode::I | Mode::S | Mode::TRUE_PEAK)?;
        let mut short_max = f64::NEG_INFINITY;
        let step = (self.rate / 10) as usize;
        for at in (0..frames).step_by(step) {
            let part: Vec<&[f32]> = self.channels.iter().map(|c| &c[at..(at + step).min(frames)]).collect();
            meter.add_frames_planar_f32(&part)?;
            if at + step >= 3 * self.rate as usize {
                short_max = short_max.max(meter.loudness_shortterm()?);
            }
        }
        let peak = (0..self.channels.len() as u32)
            .map(|c| meter.true_peak(c))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .fold(0.0, f64::max);
        let square = |f: &dyn Fn(usize) -> f64| (0..frames).map(|i| f(i).powi(2)).sum::<f64>() / frames as f64;
        let level = db(self.channels.iter().map(|c| square(&|i| f64::from(c[i]))).sum::<f64>() / self.channels.len() as f64);
        let sides = (self.channels.len() == 2).then(|| {
            let (l, r) = (&self.channels[0], &self.channels[1]);
            let mid = square(&|i| f64::from(l[i] + r[i]) / 2.0);
            let side = square(&|i| f64::from(l[i] - r[i]) / 2.0);
            db(side) - db(mid)
        });
        Ok(Measured {
            seconds: self.seconds(),
            loudness: meter.loudness_global()?,
            short_max,
            peak: db(peak * peak),
            level,
            sides,
            bands: self.bands(),
        })
    }
}

pub struct Measured {
    pub seconds: f64,
    /// LUFS over the whole part, quiet passages left out as the standard asks.
    pub loudness: f64,
    pub short_max: f64,
    pub peak: f64,
    pub level: f64,
    pub sides: Option<f64>,
    pub bands: Vec<f64>,
}

impl Measured {
    pub fn silent(&self) -> bool {
        self.peak < SILENCE
    }

    pub fn show(&self) -> Value {
        if self.silent() {
            return json!({"seconds": round(self.seconds), "silent": true});
        }
        let bands: Map<String, Value> = BANDS.iter().zip(&self.bands).map(|(b, v)| (b.0.into(), round(*v))).collect();
        let mut o = json!({
            "seconds": round(self.seconds),
            "loudness LUFS": round(self.loudness),
            "loudest 3 seconds LUFS": round(self.short_max),
            "true peak dB": round(self.peak),
            "average level dB": round(self.level),
            "peak over average dB": round(self.peak - self.level),
            "tone dB": bands,
        });
        if let Some(s) = self.sides {
            o["sides compared to middle dB"] = if s < -100.0 { json!("mono") } else { round(s) };
        }
        if self.peak > 0.0 {
            o["warning"] = json!("goes over full scale, this can distort");
        }
        o
    }

    /// How this differs from `other`: positive means this one has more.
    pub fn against(&self, other: &Self) -> Value {
        if self.silent() || other.silent() {
            return json!({"this silent": self.silent(), "other silent": other.silent()});
        }
        let bands: Map<String, Value> = BANDS
            .iter()
            .zip(self.bands.iter().zip(&other.bands))
            .map(|(b, (x, y))| {
                (
                    b.0.into(),
                    if *x < SILENCE && *y < SILENCE {
                        json!("empty in both")
                    } else {
                        round(x - y)
                    },
                )
            })
            .collect();
        json!({
            "loudness dB": round(self.loudness - other.loudness),
            "true peak dB": round(self.peak - other.peak),
            "average level dB": round(self.level - other.level),
            "tone dB": bands,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f64, amp: f64, right: f64) -> Sound {
        let one = |g: f64| {
            (0..48000 * 5)
                .map(|i| (g * amp * (std::f64::consts::TAU * hz * f64::from(i) / 48000.0).sin()) as f32)
                .collect()
        };
        Sound {
            rate: 48000,
            channels: vec![one(1.0), one(right)],
        }
    }

    #[test]
    fn a_reference_tone_measures_as_the_standard_says() {
        // EBU Tech 3341, case 1: a 1 kHz stereo sine at -23 dBFS is -23 LUFS.
        let m = sine(1000.0, 10f64.powf(-23.0 / 20.0), 1.0).measure().unwrap();
        assert!((m.loudness + 23.0).abs() < 0.1, "{}", m.loudness);
        assert!((m.short_max + 23.0).abs() < 0.1, "{}", m.short_max);
        assert!((m.peak + 23.0).abs() < 0.1, "{}", m.peak);
        assert!((m.level + 26.01).abs() < 0.05, "{}", m.level);
        assert!(m.sides.unwrap() < -100.0);
        // All of its power is in one band, and that band has the level of the whole.
        assert!((m.bands[3] - m.level).abs() < 0.1, "{:?}", m.bands);
        assert!(
            m.bands.iter().enumerate().all(|(i, b)| i == 3 || *b < m.level - 40.0),
            "{:?}",
            m.bands
        );
    }

    #[test]
    fn differences_have_the_right_sign() {
        let (loud, quiet) = (sine(100.0, 0.5, 1.0).measure().unwrap(), sine(100.0, 0.25, 1.0).measure().unwrap());
        let d = loud.against(&quiet);
        assert!((d["loudness dB"].as_f64().unwrap() - 6.02).abs() < 0.1);
        assert!((d["tone dB"]["bass 60-150 Hz"].as_f64().unwrap() - 6.02).abs() < 0.1);
    }

    #[test]
    fn silence_is_called_silence() {
        assert_eq!(sine(100.0, 0.0, 1.0).measure().unwrap().show()["silent"], true);
    }
}
