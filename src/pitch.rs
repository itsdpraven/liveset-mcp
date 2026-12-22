//! Note names the way Live writes them: C3 is note 60.

use anyhow::{Result, bail};

const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];

pub fn name(pitch: i64) -> String {
    format!("{}{}", NAMES[pitch.rem_euclid(12) as usize], pitch.div_euclid(12) - 2)
}

pub fn number(text: &str) -> Result<i64> {
    let t = text.trim();
    let mut rest = t.chars();
    let base = match rest.next().map(|c| c.to_ascii_uppercase()) {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => bail!("{text:?} is not a note; write something like F#1, Bb2 or 60"),
    };
    let rest = rest.as_str();
    let (shift, octave) = match rest.chars().next() {
        Some('#' | '♯') => (1, rest.trim_start_matches(['#', '♯'])),
        Some('b' | '♭') => (-1, rest.trim_start_matches(['b', '♭'])),
        _ => (0, rest),
    };
    let Ok(octave) = octave.parse::<i64>() else {
        bail!("{text:?} is not a note; write something like F#1, Bb2 or 60");
    };
    let n = (octave + 2) * 12 + base + shift;
    if !(0..=127).contains(&n) {
        bail!("{text:?} is outside the range Live has (C-2 to G8)");
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_numbers_agree() {
        for p in 0..128 {
            assert_eq!(number(&name(p)).unwrap(), p);
        }
        assert_eq!(name(60), "C3");
        assert_eq!(number("Bb2").unwrap(), 58);
        assert_eq!(number("f#1").unwrap(), 42);
        assert_eq!(number("C-2").unwrap(), 0);
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in ["", "H3", "C", "C9", "Cb-2", "3C"] {
            assert!(number(bad).is_err(), "{bad}");
        }
    }
}
