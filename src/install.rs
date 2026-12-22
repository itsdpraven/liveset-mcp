//! Putting the script where Live looks for it.

use crate::bridge::SCRIPT;
use anyhow::{Context, Result, bail};
use std::path::PathBuf;

const FOLDER: &str = "LivesetMCP";

pub fn install(library: Option<PathBuf>) -> Result<()> {
    let library = match library {
        Some(l) => l,
        None => {
            let (home, rest) = if cfg!(windows) {
                ("USERPROFILE", "Documents/Ableton/User Library")
            } else {
                ("HOME", "Music/Ableton/User Library")
            };
            PathBuf::from(std::env::var_os(home).with_context(|| format!("{home} is not set"))?).join(rest)
        }
    };
    if !library.is_dir() {
        bail!(
            "there is no User Library at {}. Live shows where it is in its Settings under Library; give that folder: liveset-mcp install \"...\"",
            library.display()
        );
    }
    let folder = library.join("Remote Scripts").join(FOLDER);
    std::fs::create_dir_all(&folder)?;
    let file = folder.join("__init__.py");
    std::fs::write(&file, SCRIPT).with_context(|| format!("cannot write {}", file.display()))?;
    println!("Installed {}", file.display());
    println!("Now restart Live and choose {FOLDER} as a Control Surface in its Settings under Tempo & MIDI.");
    println!("Then tell your assistant about it, for example: claude mcp add ableton -- liveset-mcp");
    Ok(())
}
