//! Reads standard MIDI files, so that melodies and chords from anywhere can become clips.

use std::path::Path;

use anyhow::{Context, Result, bail};

const BIGGEST: u64 = 8 << 20;
const MOST_NOTES: usize = 50_000;

/// One track of the file. Times are in beats.
#[derive(Debug, Default, PartialEq)]
pub struct Part {
    pub name: String,
    pub notes: Vec<Tone>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tone {
    pub pitch: u8,
    pub start: f64,
    pub length: f64,
    pub velocity: u8,
}

pub fn is_midi(file: &Path) -> bool {
    file.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mid") || e.eq_ignore_ascii_case("midi"))
}

/// The tracks that have notes.
pub fn open(file: &Path) -> Result<Vec<Part>> {
    let size = std::fs::metadata(file)
        .with_context(|| format!("there is no file {}", file.display()))?
        .len();
    if size > BIGGEST {
        bail!("{} is too big for a MIDI file", file.display());
    }
    read(&std::fs::read(file)?).with_context(|| format!("{} is not a MIDI file that can be read", file.display()))
}

fn read(all: &[u8]) -> Result<Vec<Part>> {
    let mut d = Bytes(all);
    let head = d.chunk()?.filter(|(id, _)| id == b"MThd").context("it does not start like one")?.1;
    let [_, _, _, _, a, b] = *head.get(..6).context("it ends too early")? else {
        unreachable!()
    };
    let ticks = u16::from_be_bytes([a, b]);
    if ticks == 0 || ticks & 0x8000 != 0 {
        bail!("its times are in film frames and not in beats");
    }
    let mut parts = vec![];
    let mut many = 0;
    while let Some((id, body)) = d.chunk()? {
        if id == b"MTrk" {
            let part = track(body, f64::from(ticks))?;
            many += part.notes.len();
            if many > MOST_NOTES {
                bail!("it has more than {MOST_NOTES} notes");
            }
            if !part.notes.is_empty() {
                parts.push(part);
            }
        }
    }
    if parts.is_empty() {
        bail!("there are no notes in it");
    }
    Ok(parts)
}

fn track(body: &[u8], ticks: f64) -> Result<Part> {
    let mut d = Bytes(body);
    let mut part = Part::default();
    let (mut now, mut status) = (0u64, 0u8);
    // Notes that are still held: channel, pitch, start, velocity.
    let mut held: Vec<(u8, u8, u64, u8)> = vec![];
    let end = |part: &mut Part, (_, pitch, start, velocity): (u8, u8, u64, u8), now: u64| {
        if now > start {
            part.notes.push(Tone {
                pitch,
                start: start as f64 / ticks,
                length: (now - start) as f64 / ticks,
                velocity,
            });
        }
    };
    while !d.0.is_empty() {
        now += u64::from(d.number()?);
        // Without a new status byte the last one goes on.
        if d.0.first().is_some_and(|b| b & 0x80 != 0) {
            status = d.byte()?;
        }
        match status {
            0x80..=0x9F => {
                let (pitch, velocity) = (d.byte()? & 0x7F, d.byte()? & 0x7F);
                let channel = status & 0x0F;
                if status >= 0x90 && velocity > 0 {
                    held.push((channel, pitch, now, velocity));
                } else if let Some(i) = held.iter().position(|h| (h.0, h.1) == (channel, pitch)) {
                    let note = held.remove(i);
                    end(&mut part, note, now);
                }
            }
            0xA0..=0xBF | 0xE0..=0xEF => {
                d.take(2)?;
            }
            0xC0..=0xDF => {
                d.take(1)?;
            }
            0xF0 | 0xF7 => {
                let n = d.number()?;
                d.take(n as usize)?;
                status = 0;
            }
            0xFF => {
                let kind = d.byte()?;
                let n = d.number()?;
                let text = d.take(n as usize)?;
                match kind {
                    0x03 if part.name.is_empty() => part.name = String::from_utf8_lossy(text).trim().to_string(),
                    0x2F => break,
                    _ => {}
                }
                status = 0;
            }
            _ => bail!("there is something in it that does not belong there"),
        }
    }
    for note in held {
        end(&mut part, note, now);
    }
    part.notes.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.pitch.cmp(&b.pitch)));
    Ok(part)
}

struct Bytes<'a>(&'a [u8]);

impl<'a> Bytes<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).context("it ends too early")?;
        self.0 = b;
        Ok(a)
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// Seven bits in every byte, at most four bytes.
    fn number(&mut self) -> Result<u32> {
        let mut n = 0;
        for _ in 0..4 {
            let b = self.byte()?;
            n = n << 7 | u32::from(b & 0x7F);
            if b & 0x80 == 0 {
                return Ok(n);
            }
        }
        bail!("a number in it is too long")
    }

    fn chunk(&mut self) -> Result<Option<(&'a [u8], &'a [u8])>> {
        if self.0.len() < 8 {
            return Ok(None);
        }
        let id = self.take(4)?;
        let n = self.take(4)?;
        let n = u32::from_be_bytes([n[0], n[1], n[2], n[3]]) as usize;
        // The last chunk of some files is shorter than it says.
        Ok(Some((id, self.take(n.min(self.0.len()))?)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(ticks: u16, tracks: &[&[u8]]) -> Vec<u8> {
        let mut f = b"MThd\0\0\0\x06\0\x01\0\x01".to_vec();
        f.extend(ticks.to_be_bytes());
        for t in tracks {
            f.extend(b"MTrk");
            f.extend((t.len() as u32).to_be_bytes());
            f.extend(*t);
        }
        f
    }

    #[test]
    fn notes_come_out_in_beats() {
        // A name, C3 for a beat, then without a new status byte E3 for half a beat, ended by velocity 0.
        let lead = b"\0\xFF\x03\x04Lead\0\x90\x3C\x64\x60\x3C\0\0\x40\x50\x30\x40\0\0\xFF\x2F\0";
        // A held note without an end, after a controller, a long message and a program change.
        let bass = b"\0\xB0\x07\x64\0\xF0\x02\x01\xF7\0\xC1\x05\0\x91\x24\x7F\x81\x40\xFF\x2F\0";
        let parts = read(&file(96, &[b"\0\xFF\x51\x03\x07\xA1\x20\0\xFF\x2F\0", lead, bass])).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name, "Lead");
        let tone = |pitch, start, length, velocity| Tone {
            pitch,
            start,
            length,
            velocity,
        };
        assert_eq!(parts[0].notes, [tone(60, 0.0, 1.0, 100), tone(64, 1.0, 0.5, 80)]);
        assert_eq!(parts[1].notes, [tone(36, 0.0, 2.0, 127)]);
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(read(b"RIFF....").is_err());
        assert!(read(b"MThd\0\0\0\x02\0\0").is_err());
        assert!(read(&file(96, &[b"\0\xFF\x2F\0"])).unwrap_err().to_string().contains("no notes"));
        assert!(read(&file(0xE250, &[])).unwrap_err().to_string().contains("film"));
        assert!(read(&file(96, &[b"\0\x90\x3C"])).is_err());
        assert!(read(&file(96, &[b"\0\x3C\x3C"])).is_err());
        assert!(read(&file(96, &[b"\xFF\xFF\xFF\xFF\xFF"])).is_err());
    }
}
