//! Words with their times, from a speech program of the person's own choice. None is built in: they are big, and
//! which one is best changes every few months. Only the person can choose it, on the command line.

use crate::bridge::session_file;
use crate::ears::Sound;
use crate::study;
use anyhow::{Context, Result, bail};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// [word, start, end] in seconds.
pub type Word = (String, f64, f64);

fn chosen() -> Result<PathBuf> {
    Ok(session_file()?.with_file_name("words.json"))
}

pub fn choose(command: &[&str]) -> Result<()> {
    let silence = Sound {
        rate: 16000,
        channels: vec![vec![0.0; 16000]],
    };
    listen(command, &silence).context("this program does not work, so nothing was changed")?;
    let file = chosen()?;
    std::fs::create_dir_all(file.parent().context("no folder")?)?;
    std::fs::write(&file, serde_json::to_string(command)?)?;
    println!("It works. `analyze` uses it from now on (remembered in {}).", file.display());
    Ok(())
}

pub fn of(sound: &Sound) -> Result<Vec<Word>> {
    let text = std::fs::read_to_string(chosen()?).ok().context(
        "no speech program is set up. The person can do that once, on the command line: \
`liveset-mcp words PROGRAM [ARGUMENTS]`. The README says how; extras/words.py is a ready one",
    )?;
    let command: Vec<String> = serde_json::from_str(&text).context("words.json is damaged; run `liveset-mcp words` again")?;
    listen(&command, sound)
}

/// The program gets the path of a WAV file (one channel, 16 kHz, 16 bit) as its last argument and prints [[word, start, end], ...] as JSON.
fn listen<S: AsRef<str>>(command: &[S], sound: &Sound) -> Result<Vec<Word>> {
    let [program, args @ ..] = command else {
        bail!("give the program and its arguments");
    };
    let wav = std::env::temp_dir().join(format!("liveset-mcp-words-{}.wav", std::process::id()));
    study::for_speech(sound).write(&wav, true)?;
    let mut c = Command::new(program.as_ref());
    c.args(args.iter().map(AsRef::as_ref)).arg(&wav);
    // Our own input and output belong to the assistant.
    c.stdin(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // no window of its own
    let done = c.output();
    let _ = std::fs::remove_file(&wav);
    let done = done.with_context(|| format!("cannot start {}", program.as_ref()))?;
    if !done.status.success() {
        let says = String::from_utf8_lossy(&done.stderr);
        bail!(
            "the speech program failed: {}",
            says.trim().lines().last().unwrap_or("it did not say why")
        );
    }
    serde_json::from_slice(&done.stdout).context("the speech program did not print [[word, start, end], ...]")
}
