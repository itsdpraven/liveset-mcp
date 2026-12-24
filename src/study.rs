//! What is in a recording: its phrases, the notes somebody sings or speaks, key, tempo and attacks.

use crate::ears::Sound;
use crate::pitch;
use realfft::RealFftPlanner;
use serde_json::{Value, json};

/// Steps per second in which everything here is measured.
const STEPS: f64 = 100.0;
const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
/// How much each note of the scale is heard in music of a key (Krumhansl and Kessler).
const MAJOR: [f64; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
const MINOR: [f64; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];

/// One channel at about 16 to 22 kHz: enough for notes and attacks, and quick to work with.
pub struct Study {
    x: Vec<f32>,
    rate: f64,
    /// The same without what lies below voices: mains hum, wind, traffic.
    clean: Vec<f32>,
    /// Loudness in dB at every step.
    level: Vec<f64>,
    /// At every step: from here on it counts as sound and not as background.
    gate: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Phrase {
    pub from: f64,
    pub to: f64,
    pub level: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub pitch: i64,
    /// How far from the exact note, in hundredths of a semitone.
    pub cents: i64,
    pub at: f64,
    pub length: f64,
}

pub struct Tempo {
    pub bpm: f64,
    /// 0 to 1: how much of the rhythm repeats with the beat.
    pub clear: f64,
    pub others: Vec<f64>,
    pub first_beat: f64,
}

impl Study {
    pub fn new(s: &Sound) -> Self {
        let every = (s.rate as usize / 16000).max(1);
        let x = fewer(&mixed(s), every);
        let rate = f64::from(s.rate) / every as f64;
        let clean = without_rumble(&x, rate);
        let level = levels(&clean, rate);
        let gate = gates(&level);
        Self {
            x,
            rate,
            clean,
            level,
            gate,
        }
    }

    /// Stretches of sound with silence of at least `gap` seconds between them.
    pub fn phrases(&self, gap: f64) -> Vec<Phrase> {
        let mut out: Vec<(usize, usize)> = vec![];
        for (i, _) in self.level.iter().enumerate().filter(|(i, l)| **l >= self.gate[*i]) {
            match out.last_mut() {
                Some((_, end)) if (i - *end) as f64 <= gap * STEPS => *end = i + 1,
                _ => out.push((i, i + 1)),
            }
        }
        out.retain(|(a, b)| b - a >= 8);
        let whole = self.x.len() as f64 / self.rate;
        out.iter()
            .map(|&(a, b)| {
                let power = self.level[a..b].iter().map(|l| 10f64.powf(l / 10.0)).sum::<f64>() / (b - a) as f64;
                // A little room, because soft consonants start below the gate.
                Phrase {
                    from: (a as f64 / STEPS - 0.03).max(0.0),
                    to: (b as f64 / STEPS + 0.05).min(whole),
                    level: 10.0 * power.log10(),
                }
            })
            .collect()
    }

    /// The pitch at every step as a note number with fractions, where one voice or instrument has a clear one.
    /// (The YIN method: how well does the sound match itself a little later?)
    fn pitches(&self) -> Vec<Option<f64>> {
        // Hiss and consonants lie above what makes a pitch.
        let x = filtered(&self.clean, 1, 1000.0 / self.rate);
        let window = (0.035 * self.rate) as usize;
        let (short, long) = ((self.rate / 1100.0) as usize, (self.rate / 70.0) as usize);
        let mut d = vec![0.0f64; long + 2];
        self.level
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let at = (i as f64 / STEPS * self.rate) as usize;
                if *l < self.gate[i] || at + window + long + 2 > x.len() {
                    return None;
                }
                let here = &x[at..at + window];
                let mut sum = 0.0;
                d[0] = 1.0;
                for t in 1..long + 2 {
                    let later = &x[at + t..at + t + window];
                    let diff: f32 = here.iter().zip(later).map(|(a, b)| (a - b) * (a - b)).sum();
                    sum += f64::from(diff);
                    d[t] = if sum > 0.0 { f64::from(diff) * t as f64 / sum } else { 1.0 };
                }
                let mut t = (short..long).find(|&t| d[t] < 0.2).or_else(|| {
                    let best = (short..long).min_by(|a, b| d[*a].total_cmp(&d[*b]))?;
                    (d[best] < 0.35).then_some(best)
                })?;
                while t < long && d[t + 1] < d[t] {
                    t += 1;
                }
                let (a, b, c) = (d[t - 1], d[t], d[t + 1]);
                let bend = if a - 2.0 * b + c > 0.0 {
                    (a - c) / (2.0 * (a - 2.0 * b + c))
                } else {
                    0.0
                };
                Some(number(self.rate / (t as f64 + bend.clamp(-0.5, 0.5))))
            })
            .collect()
    }

    /// Notes that are held long enough to be heard as notes, also in speech.
    pub fn notes(&self, shortest: f64) -> Vec<Note> {
        let raw = self.pitches();
        // Single wrong steps, mostly an octave off, are voted out by their neighbours.
        let calm: Vec<Option<f64>> = (0..raw.len())
            .map(|i| {
                raw[i]?;
                let mut near: Vec<f64> = raw[i.saturating_sub(2)..(i + 3).min(raw.len())].iter().flatten().copied().collect();
                near.sort_by(f64::total_cmp);
                Some(near[near.len() / 2])
            })
            .collect();
        let mut out: Vec<Note> = vec![];
        let mut run: Vec<f64> = vec![];
        let mut start = 0;
        for i in 0..=calm.len() {
            let now = calm.get(i).copied().flatten();
            let fits = now.is_some_and(|p| {
                let near = &run[run.len().saturating_sub(8)..];
                run.is_empty() || (p - near.iter().sum::<f64>() / near.len() as f64).abs() < 0.5
            });
            if fits {
                if run.is_empty() {
                    start = i;
                }
                run.extend(now);
                continue;
            }
            if run.len() as f64 >= shortest * STEPS {
                let mut sorted = run.clone();
                sorted.sort_by(f64::total_cmp);
                let p = sorted[sorted.len() / 2];
                let note = Note {
                    pitch: p.round() as i64,
                    cents: ((p - p.round()) * 100.0).round() as i64,
                    at: start as f64 / STEPS,
                    length: run.len() as f64 / STEPS,
                };
                match out.last_mut() {
                    Some(l) if l.pitch == note.pitch && note.at - (l.at + l.length) < 0.06 => l.length = note.at + note.length - l.at,
                    _ => out.push(note),
                }
            }
            run.clear();
            if let Some(p) = now {
                (start, run) = (i, vec![p]);
            }
        }
        out
    }

    /// How strongly each of the twelve notes sounds, and how far everything is from A = 440 Hz in cents.
    fn chroma(&self) -> ([f64; 12], f64) {
        const N: usize = 8192;
        let mut peaks: Vec<(f64, f64)> = vec![];
        spectra(&self.x, N, N / 2, |s| {
            let top = s.iter().copied().fold(0.0, f32::max);
            if top <= 0.0 {
                return;
            }
            for i in 2..s.len() - 1 {
                let hz = i as f64 * self.rate / N as f64;
                if !(60.0..2000.0).contains(&hz) || s[i] < top * 0.03 || s[i] < s[i - 1] || s[i] <= s[i + 1] {
                    continue;
                }
                let (a, b, c) = (f64::from(s[i - 1]).ln(), f64::from(s[i]).ln(), f64::from(s[i + 1]).ln());
                let bend = if a - 2.0 * b + c < 0.0 {
                    (a - c) / (2.0 * (a - 2.0 * b + c))
                } else {
                    0.0
                };
                let hz = (i as f64 + bend.clamp(-0.5, 0.5)) * self.rate / N as f64;
                // High overtones say less about the key than the notes themselves.
                peaks.push((number(hz), f64::from(s[i]).sqrt() * (1.0 / (1.0 + hz / 500.0))));
            }
        });
        let (mut re, mut im) = (0.0, 0.0);
        for (p, w) in &peaks {
            let turn = std::f64::consts::TAU * p;
            re += w * turn.cos();
            im += w * turn.sin();
        }
        let off = im.atan2(re) / std::f64::consts::TAU;
        let mut c = [0.0; 12];
        for (p, w) in &peaks {
            c[((p - off).round() as i64).rem_euclid(12) as usize] += w;
        }
        (c, off * 100.0)
    }

    /// The likeliest keys with a mark from -1 to 1, and the tuning in cents.
    pub fn keys(&self) -> (Vec<(String, f64)>, f64) {
        let (c, off) = self.chroma();
        (keys(&c), off)
    }

    /// How much new sound starts at every step: everything, and only the low end, where kicks are.
    fn starts(&self) -> (Vec<f64>, Vec<f64>) {
        const N: usize = 1024;
        let hop = self.rate / STEPS;
        let mut last = vec![0.0f32; N / 2 + 1];
        let (mut out, mut low, mut lows) = (vec![], vec![], 0.0);
        let deep = (150.0 * N as f64 / self.rate).ceil() as usize;
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
        let window = hann(N);
        let (mut input, mut spec) = (fft.make_input_vec(), fft.make_output_vec());
        for i in 0..self.level.len() {
            // The window looks ahead by half, so that its middle lies on the step.
            let at = (i as f64 * hop) as isize - N as isize / 2;
            for (k, v) in input.iter_mut().enumerate() {
                let j = at + k as isize;
                *v = if j < 0 {
                    0.0
                } else {
                    self.x.get(j as usize).copied().unwrap_or(0.0) * window[k]
                };
            }
            fft.process(&mut input, &mut spec).expect("buffer sizes come from the plan");
            let mut up = 0.0;
            for (l, c) in last.iter_mut().zip(&spec) {
                let now = (1.0 + 100.0 * c.norm() / (N as f32 / 4.0)).ln();
                up += f64::from((now - *l).max(0.0));
                *l = now;
            }
            out.push(up);
            let now: f64 = spec[1..=deep].iter().map(|c| f64::from(c.norm())).sum();
            low.push((now - lows).max(0.0));
            lows = now;
        }
        let near = (0.4 * STEPS) as usize;
        let all = (0..out.len())
            .map(|i| {
                let part = &out[i.saturating_sub(near)..(i + near).min(out.len())];
                (out[i] - part.iter().sum::<f64>() / part.len() as f64).max(0.0)
            })
            .collect();
        (all, low)
    }

    /// Where something is struck, plucked or begins to speak, in seconds.
    pub fn attacks(&self) -> Vec<f64> {
        let (s, _) = self.starts();
        let top = s.iter().copied().fold(0.0, f64::max);
        let mut out: Vec<f64> = vec![];
        for i in 0..s.len() {
            let near = &s[i.saturating_sub(4)..(i + 5).min(s.len())];
            let at = i as f64 / STEPS;
            if s[i] > top * 0.12 && near.iter().all(|n| *n <= s[i]) && out.last().is_none_or(|l| at - l > 0.05) {
                out.push(at);
            }
        }
        out
    }

    /// None if it is shorter than a few beats.
    pub fn tempo(&self) -> Option<Tempo> {
        let (s, low) = self.starts();
        let seconds = s.len() as f64 / STEPS;
        if seconds < 1.5 {
            return None;
        }
        let most = (s.len() - 1).min((12.0 * STEPS) as usize);
        let same: Vec<f64> = (0..=most)
            .map(|lag| s.iter().zip(&s[lag..]).map(|(a, b)| a * b).sum::<f64>() / (s.len() - lag) as f64)
            .collect();
        if same[0] <= 0.0 {
            return None;
        }
        let at = |lag: f64| {
            let i = lag as usize;
            let near = |i: usize| {
                same[i.saturating_sub(1)..(i + 2).min(same.len())]
                    .iter()
                    .copied()
                    .fold(0.0, f64::max)
            };
            if i + 1 < same.len() {
                near(i) * (1.0 - lag.fract()) + near(i + 1) * lag.fract()
            } else {
                0.0
            }
        };
        let usual = same[1..].iter().sum::<f64>() / (same.len() - 1) as f64;
        let mark = |bpm: f64| {
            let beat = 60.0 / bpm * STEPS;
            let n = ((most as f64 - 1.0) / beat).floor().min(16.0) as usize;
            if n == 0 {
                return 0.0;
            }
            let on = (1..=n).map(|k| at(k as f64 * beat)).sum::<f64>() / n as f64;
            // Between two beats less should happen than on them, or the real tempo is twice as fast.
            let between = (1..=n).map(|k| at((k as f64 - 0.5) * beat)).sum::<f64>() / n as f64;
            let prior = (-0.5 * ((bpm / 122.0).log2() / 0.7).powi(2)).exp();
            (on - 0.25 * between - 0.5 * usual).max(0.0) * prior
        };
        let grid: Vec<(f64, f64)> = (0..=1400).map(|i| 60.0 + f64::from(i) * 0.1).map(|b| (b, mark(b))).collect();
        let mut hills: Vec<(f64, f64)> = grid
            .windows(3)
            .filter(|w| w[1].1 >= w[0].1 && w[1].1 > w[2].1)
            .map(|w| w[1])
            .collect();
        hills.sort_by(|a, b| b.1.total_cmp(&a.1));
        let (mut bpm, best) = *hills.first()?;
        // A loop is a whole number of bars long, which says it more exactly than its rhythm can.
        let length = self.x.len() as f64 / self.rate;
        let whole = |bpm: f64| {
            let near = |n: &f64| (length * bpm / 240.0 / n - 1.0).abs() < 0.015;
            [1.0, 2.0, 4.0, 8.0, 16.0].into_iter().find(near).map(|n| 240.0 * n / length)
        };
        if length < 40.0
            && let Some(b) = hills.iter().filter(|h| h.1 > best * 0.4).find_map(|h| whole(h.0))
        {
            bpm = b;
        }
        let mut others: Vec<f64> = vec![];
        for (b, m) in &hills {
            if *m > best * 0.5 && others.len() < 3 && (b / bpm - 1.0).abs() > 0.04 && others.iter().all(|o| (b / o - 1.0).abs() > 0.04) {
                others.push(*b);
            }
        }
        let beat = 60.0 / bpm * STEPS;
        let highest = |x: &[f64]| x.iter().copied().fold(1e-9, f64::max);
        let (top, top_low) = (highest(&s), highest(&low));
        let fit = |shift: f64| {
            let beats = (0..).map(|k| (shift + k as f64 * beat) as usize).take_while(|i| *i < s.len());
            beats.map(|i| s[i] / top + 2.0 * low[i] / top_low).sum::<f64>()
        };
        let first = (0..beat as usize)
            .max_by(|a, b| fit(*a as f64).total_cmp(&fit(*b as f64)))
            .unwrap_or(0);
        Some(Tempo {
            bpm,
            clear: ((at(beat) + at(2.0 * beat)) / 2.0 / same[0]).clamp(0.0, 1.0),
            others,
            first_beat: first as f64 / STEPS,
        })
    }
}

/// For one voice: the key that its own notes suggest, weighed by how long they last.
pub fn keys_of(notes: &[Note]) -> Vec<(String, f64)> {
    let mut c = [0.0; 12];
    for n in notes {
        c[n.pitch.rem_euclid(12) as usize] += n.length;
    }
    keys(&c)
}

fn keys(c: &[f64; 12]) -> Vec<(String, f64)> {
    if c.iter().sum::<f64>() <= 0.0 {
        return vec![];
    }
    let alike = |shape: &[f64; 12], root: usize| {
        let (mc, ms) = (c.iter().sum::<f64>() / 12.0, shape.iter().sum::<f64>() / 12.0);
        let (mut both, mut cc, mut ss) = (0.0, 0.0, 0.0);
        for i in 0..12 {
            let (a, b) = (c[(i + root) % 12] - mc, shape[i] - ms);
            both += a * b;
            cc += a * a;
            ss += b * b;
        }
        both / (cc * ss).sqrt().max(1e-12)
    };
    let mut all: Vec<(String, f64)> = (0..12)
        .flat_map(|r| {
            [
                (format!("{} major", NAMES[r]), alike(&MAJOR, r)),
                (format!("{} minor", NAMES[r]), alike(&MINOR, r)),
            ]
        })
        .collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    all.truncate(4);
    all
}

pub fn note_json(n: &Note) -> Value {
    json!([
        pitch::name(n.pitch),
        (n.at * 100.0).round() / 100.0,
        (n.length * 100.0).round() / 100.0,
        n.cents
    ])
}

/// The notes that sound longest, in seconds, whatever the octave.
pub fn longest(notes: &[Note]) -> Value {
    let mut c = [0.0; 12];
    for n in notes {
        c[n.pitch.rem_euclid(12) as usize] += n.length;
    }
    let mut all: Vec<(usize, f64)> = c.into_iter().enumerate().filter(|(_, s)| *s > 0.0).collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    all.iter()
        .take(7)
        .map(|(i, s)| (NAMES[*i].to_owned(), json!((s * 100.0).round() / 100.0)))
        .collect::<serde_json::Map<_, _>>()
        .into()
}

fn number(hz: f64) -> f64 {
    69.0 + 12.0 * (hz / 440.0).log2()
}

fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos())
        .collect()
}

fn spectra(x: &[f32], n: usize, hop: usize, mut each: impl FnMut(&[f32])) {
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
    let window = hann(n);
    let (mut input, mut out) = (fft.make_input_vec(), fft.make_output_vec());
    let mut size = vec![0.0f32; n / 2 + 1];
    let mut at = 0;
    while at == 0 || at + n <= x.len() {
        for (i, v) in input.iter_mut().enumerate() {
            *v = x.get(at + i).copied().unwrap_or(0.0) * window[i];
        }
        fft.process(&mut input, &mut out).expect("buffer sizes come from the plan");
        for (s, c) in size.iter_mut().zip(&out) {
            *s = c.norm();
        }
        each(&size);
        at += hop;
    }
}

/// One channel at 16 kHz, which is what speech programs work with.
pub fn for_speech(s: &Sound) -> Sound {
    const RATE: u32 = 16000;
    let x = filtered(&mixed(s), 1, (0.45 * f64::from(RATE) / f64::from(s.rate)).min(0.49));
    let step = f64::from(s.rate) / f64::from(RATE);
    let out = (0..(x.len() as f64 / step) as usize)
        .map(|i| {
            let at = i as f64 * step;
            let (a, part) = (x[at as usize], at.fract() as f32);
            a + (x.get(at as usize + 1).copied().unwrap_or(a) - a) * part
        })
        .collect();
    Sound {
        rate: RATE,
        channels: vec![out],
    }
}

fn mixed(s: &Sound) -> Vec<f32> {
    let n = s.channels.len() as f32;
    (0..s.channels[0].len())
        .map(|i| s.channels.iter().map(|c| c[i]).sum::<f32>() / n)
        .collect()
}

/// Keeps every n-th sample, after taking away what would fold back into the sound.
fn fewer(x: &[f32], every: usize) -> Vec<f32> {
    if every == 1 {
        return x.to_vec();
    }
    filtered(x, every, 0.45 / every as f64)
}

/// Every n-th sample of what lies below `cut`, a part of the sample rate.
fn filtered(x: &[f32], every: usize, cut: f64) -> Vec<f32> {
    let half = (7.0 / cut).ceil() as isize;
    let mut taps: Vec<f32> = (-half..=half)
        .map(|i| {
            let t = i as f64;
            let sinc = if i == 0 {
                2.0 * cut
            } else {
                (std::f64::consts::TAU * cut * t).sin() / (std::f64::consts::PI * t)
            };
            (sinc * (0.5 + 0.5 * (std::f64::consts::PI * t / (half as f64 + 1.0)).cos())) as f32
        })
        .collect();
    let sum: f32 = taps.iter().sum();
    taps.iter_mut().for_each(|t| *t /= sum);
    (0..x.len().div_ceil(every))
        .map(|i| {
            let at = (i * every) as isize - half;
            let skip = (-at).max(0) as usize;
            taps[skip.min(taps.len())..]
                .iter()
                .zip(&x[(at.max(0) as usize).min(x.len())..])
                .map(|(t, v)| t * v)
                .sum()
        })
        .collect()
}

/// The background of a tape or a phone changes along the way, so this looks at the seconds around every step.
fn gates(level: &[f64]) -> Vec<f64> {
    let block = STEPS as usize;
    let part = |x: &[f64], p: f64| {
        let mut x = x.to_vec();
        x.sort_by(f64::total_cmp);
        x[((x.len() - 1) as f64 * p) as usize]
    };
    let all = part(level, 0.95);
    let gate = |i: usize| {
        let near = &level[i.saturating_sub(4 * block)..(i + 5 * block).min(level.len())];
        let (quiet, loud) = (part(near, 0.1), part(near, 0.95).max(all - 15.0));
        // Above the background, but never so high that soft words are lost.
        (loud - 30.0).max(quiet + 0.4 * (loud - quiet)).min(loud - 12.0).max(-70.0)
    };
    (0..level.len())
        .step_by(block)
        .flat_map(|i| std::iter::repeat_n(gate(i), block))
        .take(level.len())
        .collect()
}

/// Takes away what lies below 110 Hz, 24 dB per octave. The overtones of a deep voice still say how deep it is.
fn without_rumble(x: &[f32], rate: f64) -> Vec<f32> {
    let w = std::f64::consts::TAU * 110.0 / rate;
    let mut x: Vec<f64> = x.iter().map(|v| f64::from(*v)).collect();
    for q in [0.541, 1.307] {
        let (cos, alpha) = (w.cos(), w.sin() / (2.0 * q));
        let (b, a0) = ((1.0 + cos) / 2.0, 1.0 + alpha);
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        for v in &mut x {
            let y = (b * *v - 2.0 * b * x1 + b * x2 + 2.0 * cos * y1 - (1.0 - alpha) * y2) / a0;
            (x2, x1, y2, y1) = (x1, *v, y1, y);
            *v = y;
        }
    }
    x.into_iter().map(|v| v as f32).collect()
}

fn levels(x: &[f32], rate: f64) -> Vec<f64> {
    let (hop, wide) = (rate / STEPS, (0.03 * rate) as usize);
    let n = (x.len() as f64 / hop).ceil().max(1.0) as usize;
    (0..n)
        .map(|i| {
            let mid = (i as f64 * hop) as usize;
            let part = &x[mid.saturating_sub(wide / 2).min(x.len())..(mid + wide / 2).min(x.len())];
            let power = part.iter().map(|v| f64::from(v * v)).sum::<f64>() / part.len().max(1) as f64;
            10.0 * power.max(1e-12).log10()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44100;

    fn sound(x: Vec<f32>) -> Study {
        Study::new(&Sound {
            rate: RATE,
            channels: vec![x],
        })
    }

    /// Something like a voice: a tone with overtones, soft at both ends.
    fn sing(hz: f64, seconds: f64) -> Vec<f32> {
        let n = (seconds * f64::from(RATE)) as usize;
        (0..n)
            .map(|i| {
                let t = i as f64 / f64::from(RATE);
                let edge = (t / 0.02).min((seconds - t) / 0.02).clamp(0.0, 1.0);
                let wave: f64 = (1..6)
                    .map(|k| (std::f64::consts::TAU * hz * f64::from(k) * t).sin() / f64::from(k))
                    .sum();
                (0.2 * edge * wave) as f32
            })
            .collect()
    }

    #[test]
    fn a_sung_line_becomes_phrases_and_notes() {
        let mut x = vec![0.0; 22050];
        x.extend(sing(220.0, 0.4)); // A
        x.extend(sing(261.63 * 1.0116, 0.4)); // C, 20 cents too high
        x.extend(vec![0.0; 44100]);
        x.extend(sing(329.63, 0.6)); // E
        x.extend(vec![0.0; 22050]);
        let s = sound(x);
        let p = s.phrases(0.3);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!((p[0].from - 0.5).abs() < 0.06 && (p[0].to - 1.3).abs() < 0.08, "{p:?}");
        assert!((p[1].from - 2.3).abs() < 0.06 && (p[1].to - 2.9).abs() < 0.08, "{p:?}");
        let n = s.notes(0.08);
        assert_eq!(n.iter().map(|n| n.pitch).collect::<Vec<_>>(), [57, 60, 64], "{n:?}");
        assert!((n[1].cents - 20).abs() <= 3 && n[0].cents.abs() <= 3, "{n:?}");
        assert!((n[2].at - 2.3).abs() < 0.04 && (n[2].length - 0.6).abs() < 0.08, "{n:?}");
        assert_eq!(keys_of(&n)[0].0, "A minor");
    }

    #[test]
    fn mains_hum_is_neither_a_note_nor_a_phrase() {
        let mut x = vec![0.0; 44100 * 2];
        x.extend(sing(196.0, 1.0)); // G
        x.extend(vec![0.0; 44100]);
        for (i, v) in x.iter_mut().enumerate() {
            *v += 0.05 * (std::f32::consts::TAU * 60.0 * i as f32 / RATE as f32).sin();
        }
        let s = sound(x);
        assert_eq!(s.phrases(0.3).len(), 1, "{:?}", s.phrases(0.3));
        assert_eq!(s.notes(0.08).iter().map(|n| n.pitch).collect::<Vec<_>>(), [55]);
    }

    #[test]
    fn chords_have_a_key_and_a_tuning() {
        // F minor, B flat minor, C minor, F minor, all 15 cents too low
        let mut x = vec![];
        for chord in [
            [174.61, 207.65, 261.63],
            [233.08, 277.18, 349.23],
            [261.63, 311.13, 392.0],
            [174.61, 207.65, 261.63],
        ] {
            let voices: Vec<Vec<f32>> = chord.iter().map(|hz| sing(hz * 0.99137, 1.0)).collect();
            x.extend((0..voices[0].len()).map(|i| voices.iter().map(|v| v[i]).sum::<f32>() / 3.0));
        }
        let (keys, off) = sound(x).keys();
        assert_eq!(keys[0].0, "F minor", "{keys:?}");
        assert!((off + 15.0).abs() < 4.0, "{off}");
    }

    #[test]
    fn a_beat_has_a_tempo() {
        // Four beats to the bar with a soft hat between them, at 128 bpm
        let beat = 60.0 / 128.0 * f64::from(RATE);
        let mut x = vec![0.0f32; (beat * 32.0) as usize];
        for k in 0..64 {
            let (at, loud, hz) = if k % 2 == 0 { (k, 0.8, 60.0) } else { (k, 0.15, 6000.0) };
            let at = (f64::from(at) * beat / 2.0) as usize;
            for i in 0..4000.min(x.len() - at) {
                let t = i as f64 / f64::from(RATE);
                x[at + i] += (loud * (-t * 40.0).exp() * (std::f64::consts::TAU * hz * t).sin()) as f32;
            }
        }
        let s = sound(x);
        let t = s.tempo().unwrap();
        assert!((t.bpm - 128.0).abs() < 0.1, "{}", t.bpm);
        assert!(t.clear > 0.4 && t.first_beat < 0.03, "{} {}", t.clear, t.first_beat);
        assert_eq!(s.attacks().len(), 64);
    }
}
