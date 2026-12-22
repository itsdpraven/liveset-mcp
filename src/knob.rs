//! Turning what a person reads on a knob ("-6 dB", "1.2 kHz", "30 %") into the value Live stores.
//!
//! Live's knobs run on an internal scale that is different for every knob, but Live will say
//! what it would display for any internal value. So instead of guessing curves, ask Live for
//! the display text of a row of values and close in on the wanted one.

use crate::bridge::Live;
use anyhow::{Result, bail};
use serde_json::{Value, json};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    None,
    Decibel,
    Hertz,
    Second,
    Percent,
    Semitone,
    Degree,
}

/// The number in a display text in base units (Hz, seconds), with its unit.
pub fn read(text: &str) -> Option<(f64, Unit)> {
    let t = text.trim().replace(['−', '–'], "-").replace(',', ".");
    let low = t.to_lowercase();
    if let Some(rest) = low.strip_prefix("-inf") {
        return Some((f64::NEG_INFINITY, unit(rest).1));
    }
    if low == "c" {
        return Some((0.0, Unit::None)); // the middle of a pan knob
    }
    let end = low
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && (c == '-' || c == '+'))))
        .map_or(low.len(), |(i, _)| i);
    let n: f64 = low[..end].parse().ok()?;
    let rest = low[end..].trim();
    match rest {
        "l" => return Some((-n, Unit::None)),
        "r" => return Some((n, Unit::None)),
        _ => {}
    }
    let (factor, unit) = unit(rest);
    Some((n * factor, unit))
}

fn unit(rest: &str) -> (f64, Unit) {
    match rest.trim() {
        "db" => (1.0, Unit::Decibel),
        "hz" => (1.0, Unit::Hertz),
        "khz" | "k" => (1000.0, Unit::Hertz),
        "s" | "sec" => (1.0, Unit::Second),
        "ms" => (1e-3, Unit::Second),
        "us" | "µs" => (1e-6, Unit::Second),
        "%" => (1.0, Unit::Percent),
        "st" => (1.0, Unit::Semitone),
        "°" => (1.0, Unit::Degree),
        _ => (1.0, Unit::None),
    }
}

/// Where the wanted number lies in a row of display texts: the two neighbours around it.
fn bracket(numbers: &[Option<f64>], want: f64) -> Option<(usize, usize)> {
    let known: Vec<(usize, f64)> = numbers.iter().enumerate().filter_map(|(i, n)| n.map(|n| (i, n))).collect();
    known.windows(2).find_map(|w| {
        let ((i, a), (j, b)) = (w[0], w[1]);
        ((a <= want && want <= b) || (b <= want && want <= a)).then_some((i, j))
    })
}

/// The internal value for which the knob at `path` shows `text`.
pub fn value_for(live: &mut Live, path: &str, text: &str) -> Result<f64> {
    let k = live.fields(path, &["name", "min", "max", "value_items", "@text"])?;
    let (min, max) = (k["min"].as_f64().unwrap_or(0.0), k["max"].as_f64().unwrap_or(1.0));
    let name = k["name"].as_str().unwrap_or("this knob");
    if let Some(items) = k["value_items"].as_array().filter(|i| !i.is_empty()) {
        let same = |i: &Value| i.as_str().is_some_and(|s| s.eq_ignore_ascii_case(text.trim()));
        return match items.iter().position(same) {
            Some(i) => Ok(min + i as f64),
            None => bail!(
                "{name} can be: {}",
                items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
            ),
        };
    }
    let Some((want, want_unit)) = read(text) else {
        bail!("{text:?} is not a value {name} could show; right now it shows {}", k["@text"]);
    };
    let (mut lo, mut hi) = (min, max);
    let mut best = (f64::INFINITY, lo);
    for round in 0..4 {
        const N: usize = 96;
        let row: Vec<f64> = (0..=N).map(|i| lo + (hi - lo) * i as f64 / N as f64).collect();
        let texts = live.op(json!({"op": "text", "path": path, "values": row}))?;
        let shown: Vec<Option<(f64, Unit)>> = texts.as_array().into_iter().flatten().map(|t| read(t.as_str()?)).collect();
        if round == 0 {
            let units: Vec<Unit> = shown.iter().flatten().map(|s| s.1).collect();
            if want_unit != Unit::None && !units.contains(&want_unit) {
                bail!("{name} does not show that kind of value; it goes from {} to {}", texts[0], texts[N]);
            }
        }
        let numbers: Vec<Option<f64>> = shown.iter().map(|s| s.map(|s| s.0)).collect();
        for (v, n) in row.iter().zip(&numbers) {
            let off = n.map_or(f64::INFINITY, |n| if n == want { 0.0 } else { (n - want).abs() });
            if off < best.0 {
                best = (off, *v);
            }
        }
        match bracket(&numbers, want) {
            Some((i, j)) => (lo, hi) = (row[i], row[j]),
            None if round == 0 => bail!("{name} only goes from {} to {}", texts[0], texts[N]),
            None => break,
        }
    }
    Ok(best.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_texts_are_understood() {
        assert_eq!(read("-6.0 dB"), Some((-6.0, Unit::Decibel)));
        assert_eq!(read("−3 dB"), Some((-3.0, Unit::Decibel)));
        assert_eq!(read("-inf dB"), Some((f64::NEG_INFINITY, Unit::Decibel)));
        assert_eq!(read("1.20 kHz"), Some((1200.0, Unit::Hertz)));
        assert_eq!(read("20.0 Hz"), Some((20.0, Unit::Hertz)));
        assert_eq!(read("250 ms"), Some((0.25, Unit::Second)));
        assert_eq!(read("30 %"), Some((30.0, Unit::Percent)));
        assert_eq!(read("50L"), Some((-50.0, Unit::None)));
        assert_eq!(read("C"), Some((0.0, Unit::None)));
        assert_eq!(read("4.00 : 1"), Some((4.0, Unit::None)));
        assert_eq!(read("Lowpass"), None);
    }

    #[test]
    fn neighbours_are_found_in_both_directions() {
        let up = [Some(f64::NEG_INFINITY), Some(-20.0), Some(0.0), Some(6.0)];
        assert_eq!(bracket(&up, -6.0), Some((1, 2)));
        assert_eq!(bracket(&up, -60.0), Some((0, 1)));
        assert_eq!(bracket(&up, 7.0), None);
        let down = [Some(10.0), None, Some(1.0)];
        assert_eq!(bracket(&down, 5.0), Some((0, 2)));
    }
}
