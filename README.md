# liveset-mcp

Lets an AI assistant work inside the Ableton Live set you have open: read it, change it, and **listen to what it did**.

It is one small program written in Rust that speaks [MCP](https://modelcontextprotocol.io), so it works with Claude Code, Claude Desktop, Cursor and other MCP clients. No account, no telemetry, no network access.

> Tested with Live 12.4 on Windows 11. The macOS paths are written but nobody has tried them yet. Reports are welcome.
> This is an independent project, not made or endorsed by Ableton.

## What is different here

- **It can hear.** `listen` records any tracks, groups or the finished mix inside Live while a part of the song plays silently, and measures loudness (LUFS), true peak, tone in seven bands and stereo width. The assistant can check its own work instead of guessing. It can keep the recordings as WAV files, one per track.
- **Knobs in the units you see.** "-6 dB", "1.2 kHz", "30 %", "Lowpass". The program asks Live what each knob would show and finds the right position, so no curves are guessed.
- **Names, not index numbers.** `"track": "Bass"`, `"clip": "Chorus"`, `"device": "Drum Rack > Kick > Simpler"`. A wrong name gets a list of the right ones.
- **Automation in the arrangement.** Live does not let scripts write it there. It does accept a session clip with automation, copied over. The tools do that in two steps.
- **One change, one undo.** Every tool call is one step in Live's undo history.
- **Careful by design.** See [Safety](#safety).

## Install

You need Live 11 or 12 (any edition that allows control surfaces). It has been used with Live 12.4 on Windows. On a Mac only the automatic tests have run so far, not a real Live.

**Ready-made:** download the program for your system from the [releases page](https://github.com/itsdpraven/liveset-mcp/releases), rename it to `liveset-mcp` (`liveset-mcp.exe` on Windows) and put it in a folder on your PATH. The programs are not signed, so your system may warn you. On a Mac, allow it to run first:

```sh
chmod +x liveset-mcp
xattr -d com.apple.quarantine liveset-mcp
```

**Or build it** with [Rust](https://rustup.rs):

```sh
cargo install --git https://github.com/itsdpraven/liveset-mcp
```

Then connect it to Live:

```sh
liveset-mcp install
```

This puts a small script into Live's User Library. If yours is not in the usual place, name it: `liveset-mcp install "D:\Music\User Library"`.

Then:

1. Restart Live.
2. In Live's Settings under **Tempo & MIDI** (called **Link, Tempo & MIDI** in some versions), choose **LivesetMCP** as a Control Surface. Input and Output stay on None.
3. Tell your assistant about it. For Claude Code:

   ```sh
   claude mcp add ableton -- liveset-mcp
   ```

   For clients with a JSON configuration:

   ```json
   { "mcpServers": { "ableton": { "command": "liveset-mcp" } } }
   ```

Now ask for something: *"What is in my set?"*, *"Is the bass louder than the kick in the drop?"*, *"Write a darker chord line in the break"*.

## Tools

| Tool | What it does |
|---|---|
| `overview` | Tempo, sections, all tracks with volume, devices and clips |
| `track` | One track: devices, what is inside racks, clips with positions |
| `knobs`, `set_knobs` | Read and turn the knobs of a device |
| `mixer` | Volume, pan, sends, mute, solo, arm, rename |
| `read_notes`, `write_notes` | MIDI notes by name (C3 is note 60, as in Live) |
| `add_clip`, `delete_clip`, `clip_to_arrangement` | Clips in the arrangement and in session slots, MIDI or from a sound file |
| `automation` | Automation in a session clip |
| `add_track`, `delete_track`, `add_device`, `delete_device` | Tracks and Live's own devices |
| `browse`, `load` | Find and load presets, samples and plug-ins |
| `transport` | Play, stop, position, tempo, loop |
| `listen` | Record tracks silently and measure them |
| `measure` | Measure a WAV file, or compare two |
| `undo`, `dialog` | Undo and redo; read and answer Live's dialogs |
| `look`, `change` | Everything else in [Live's Object Model](https://docs.cycling74.com/apiref/lom/) |

Every tool can be used without an assistant too, which is handy in scripts:

```sh
liveset-mcp call overview
liveset-mcp call mixer '{"track": "Bass", "volume_db": -3}'
liveset-mcp call listen '{"tracks": ["Kick", "Bass", "main"], "from": 128, "beats": 16}'
```

Times are in beats from the start of the song: bar 1 is beat 0, and in 4/4 bar 33 is beat 128.

## Safety

- The script in Live listens on this computer only (127.0.0.1), on a random port. A program has to know a key that is made fresh each time Live starts and is stored in your own user folder. Without it the connection is closed.
- It cannot run code that is sent to it. It can read and set fields and call methods of Live's own objects, and nothing whose name starts with an underscore.
- Nothing is sent anywhere. Neither part opens a connection to the internet.
- `liveset-mcp --read-only` refuses everything that would change the set. `listen` needs to add temporary tracks, so it is refused as well.
- `listen` puts the set back the way it was and only ever deletes tracks it named itself. Live still counts this as changes, so it will ask about saving.
- An assistant with these tools can delete things in the open set. Save before you let it work, or work in a copy.

## What it cannot do

- **Save.** Live gives scripts no command for it. Press Ctrl+S or Cmd+S yourself.
- Change automation that is already in the arrangement, or write it there directly.
- Use Live's export window. `listen` with a folder gives WAV files instead, in real time.
- Line up recordings of the main output or of return tracks to the sample. They start later by Live's latency, for example when a track has a negative delay or a plug-in looks ahead. Normal tracks are recorded exactly in place.
- Work while Live shows a notice that has to be clicked away. The error says so.

## How it works

```
assistant  <-- MCP over stdin/stdout -->  liveset-mcp (Rust)  <-- JSON lines, 127.0.0.1 -->  bridge/__init__.py inside Live
```

Live only loads control surface scripts written in Python. That part is kept thin, about 350 lines: it finds objects by path, reads, sets and calls them. Everything else is in Rust: finding things by name, turning "-6 dB" into a knob position, recording, measuring.

It runs on Live's own thread about ten times a second, where Live's objects may be touched, and stays in a conversation for a few milliseconds so that a series of questions does not wait for the next turn.

## Development

```sh
cargo test                        # against a pretend Live, no Live needed
python -I tests/test_bridge.py    # the script, with stand-ins for Live's modules
python -I tests/with_live.py target/release/liveset-mcp   # every tool in a real Live, in a new empty set
```

After changing `bridge/__init__.py`, run `liveset-mcp install` and restart Live.

[MIT license](LICENSE)
