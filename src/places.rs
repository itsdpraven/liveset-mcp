//! Finding tracks, devices, knobs and clips by the names a person sees in Live.

use crate::bridge::Live;
use anyhow::{Result, bail};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::Value;

/// A name, or a number counted from 1.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Which {
    Number(usize),
    Name(String),
}

impl std::fmt::Display for Which {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Self::Number(n) => write!(f, "number {n}"),
            Self::Name(n) => write!(f, "{n:?}"),
        }
    }
}

impl Which {
    /// The position in a list of names: exact name, then ignoring case, then a number written as text,
    /// then a unique part of a name.
    pub fn find(&self, what: &str, names: &[String]) -> Result<usize> {
        let by_number = |n: usize| {
            if n == 0 || n > names.len() {
                bail!("there is no {what} number {n}; there are {}", names.len());
            }
            Ok(n - 1)
        };
        let name = match self {
            Self::Number(n) => return by_number(*n),
            Self::Name(n) => n.trim(),
        };
        let all = |f: &dyn Fn(&str) -> bool| names.iter().enumerate().filter(|(_, n)| f(n)).map(|(i, _)| i).collect::<Vec<_>>();
        let low = name.to_lowercase();
        for (exact, hits) in [
            (true, all(&|n| n == name)),
            (true, all(&|n| n.to_lowercase() == low)),
            (false, all(&|n| !low.is_empty() && n.to_lowercase().contains(&low))),
        ] {
            if !exact && let Ok(n) = name.parse() {
                return by_number(n);
            }
            match hits[..] {
                [] => {}
                [one] => return Ok(one),
                _ => bail!(
                    "{name:?} could be {what} number {}; use the number",
                    hits.iter()
                        .map(|i| format!("{} ({})", i + 1, names[*i]))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            }
        }
        let mut known = names.join(", ");
        if known.len() > 1500 {
            known.truncate(known.floor_char_boundary(1500));
            known.push_str(" ...");
        }
        bail!("there is no {what} {name:?}; there is: {known}")
    }
}

#[derive(Debug, Clone)]
pub struct Track {
    pub name: String,
    pub path: String,
}

/// All tracks in Live's order, then the returns, then the main track.
pub fn tracks(live: &mut Live) -> Result<Vec<Track>> {
    let mut all = vec![];
    for list in ["song/tracks", "song/return_tracks"] {
        for (i, t) in live.list(list, &["name"])?.iter().enumerate() {
            all.push(Track {
                name: text(&t["name"]),
                path: format!("{list}/{i}"),
            });
        }
    }
    all.push(Track {
        name: text(&live.get("song/master_track/name")?),
        path: "song/master_track".into(),
    });
    Ok(all)
}

pub fn track(live: &mut Live, which: &Which) -> Result<Track> {
    let all = tracks(live)?;
    if let Which::Name(n) = which
        && ["main", "master"].contains(&n.to_lowercase().as_str())
        && !all[..all.len() - 1].iter().any(|t| t.name.eq_ignore_ascii_case(n))
    {
        return Ok(all[all.len() - 1].clone());
    }
    let names: Vec<String> = all.iter().map(|t| t.name.clone()).collect();
    Ok(all[which.find("track", &names)?].clone())
}

fn names(items: &[Value]) -> Vec<String> {
    items.iter().map(|i| text(&i["name"])).collect()
}

/// A device on a track. Inside racks the way down is written "Rack > Chain > Device".
pub fn device(live: &mut Live, track: &Track, which: &Which) -> Result<String> {
    let steps: Vec<Which> = match which {
        Which::Name(n) if n.contains(" > ") => n.split(" > ").map(|s| Which::Name(s.trim().into())).collect(),
        one => vec![one.clone()],
    };
    let mut path = track.path.clone();
    for (i, step) in steps.iter().enumerate() {
        let (list, what) = if i % 2 == 0 { ("devices", "device") } else { ("chains", "chain") };
        let found = names(&live.list(&format!("{path}/{list}"), &["name"])?);
        if found.is_empty() {
            bail!("there are no {list} on {:?}", track.name);
        }
        path = format!("{path}/{list}/{}", step.find(what, &found)?);
    }
    if steps.len().is_multiple_of(2) {
        bail!("{which} ends at a chain; add the device inside it");
    }
    Ok(path)
}

/// A knob: on a device, or without a device the track's volume, pan or a send.
pub fn knob(live: &mut Live, track: &Track, device_: Option<&Which>, name: &str) -> Result<String> {
    if let Some(d) = device_ {
        let list = format!("{}/parameters", device(live, track, d)?);
        let found = names(&live.list(&list, &["name"])?);
        return Ok(format!("{list}/{}", Which::Name(name.into()).find("knob", &found)?));
    }
    let mixer = format!("{}/mixer_device", track.path);
    Ok(match name.to_lowercase().as_str() {
        "volume" => format!("{mixer}/volume"),
        "pan" | "panning" => format!("{mixer}/panning"),
        "mute" => format!("{mixer}/track_activator"),
        "tempo" if track.path == "song/master_track" => format!("{mixer}/song_tempo"),
        "crossfader" if track.path == "song/master_track" => format!("{mixer}/crossfader"),
        _ => {
            let returns = names(&live.list("song/return_tracks", &["name"])?);
            format!("{mixer}/sends/{}", Which::Name(name.into()).find("send", &returns)?)
        }
    })
}

/// A clip: number or name in the arrangement, or "slot 3" for a clip in the session view.
pub fn clip(live: &mut Live, track: &Track, which: &Which) -> Result<String> {
    if let Some(slot) = slot(which)? {
        let path = format!("{}/clip_slots/{}", track.path, slot);
        if live.get(&format!("{path}/has_clip"))? != true {
            bail!("slot {} of {:?} is empty", slot + 1, track.name);
        }
        return Ok(format!("{path}/clip"));
    }
    let list = format!("{}/arrangement_clips", track.path);
    let found = names(&live.list(&list, &["name"])?);
    if found.is_empty() {
        bail!("{:?} has no clips in the arrangement", track.name);
    }
    Ok(format!("{list}/{}", which.find("clip", &found)?))
}

pub fn slot(which: &Which) -> Result<Option<usize>> {
    let Which::Name(n) = which else { return Ok(None) };
    let Some(rest) = n.to_lowercase().strip_prefix("slot ").map(str::to_owned) else {
        return Ok(None);
    };
    match rest.trim().parse::<usize>() {
        Ok(n) if n > 0 => Ok(Some(n - 1)),
        _ => bail!("{n:?} is not a slot; write \"slot 1\" for the first one"),
    }
}

pub fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_like_a_person_would() {
        let n: Vec<String> = ["Kick", "Clap + snare", "Hats", "Strings", "String melody", "5"]
            .map(String::from)
            .to_vec();
        let find = |s: &str| Which::Name(s.into()).find("track", &n);
        assert_eq!(find("kick").unwrap(), 0);
        assert_eq!(find("snare").unwrap(), 1);
        assert_eq!(find("2").unwrap(), 1);
        assert_eq!(find("5").unwrap(), 5, "a track that is called 5 wins over the fifth track");
        assert_eq!(find("Strings").unwrap(), 3);
        assert!(find("string").unwrap_err().to_string().contains("4 (Strings), 5 (String melody)"));
        assert!(find("bass").unwrap_err().to_string().contains("Kick, Clap"));
        assert!(find("").is_err());
        assert_eq!(Which::Number(3).find("track", &n).unwrap(), 2);
        assert!(Which::Number(0).find("track", &n).is_err());
        assert!(Which::Number(7).find("track", &n).is_err());
    }

    #[test]
    fn slots_are_recognised() {
        assert_eq!(slot(&Which::Name("Slot 3".into())).unwrap(), Some(2));
        assert_eq!(slot(&Which::Name("Intro".into())).unwrap(), None);
        assert!(slot(&Which::Name("slot zero".into())).is_err());
    }
}
