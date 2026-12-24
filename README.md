# liveset-mcp

Lets an AI assistant work inside the Ableton Live set you have open: read it, change it, save it, export it, and **listen to what it did**.

It is one small program written in Rust that speaks [MCP](https://modelcontextprotocol.io), so it works with Claude Code, Claude Desktop, Cursor and other MCP clients. No account, no telemetry, no network access.

> Tested with Live 12.4 on Windows 11. The macOS paths are written but nobody has tried them yet, and nine of the 50 tools [need Windows](#lives-own-window-windows-only) so far. Reports are welcome.
> This is an independent project, not made or endorsed by Ableton.

## What is different here

- **It can hear.** `listen` records any tracks, groups or the finished mix inside Live while a part of the song plays silently, and measures loudness (LUFS), true peak, tone in seven bands and stereo width. The assistant can check its own work instead of guessing. It can keep the recordings as WAV files, one per track.
- **It can start from a voice note.** `analyze` finds the phrases in a recording, the notes somebody sings or speaks, key, tempo and words. `add_clip` cuts out the one good line, also from phone and messenger formats that Live refuses, and `convert` makes notes, slices, stems or a groove of it.
- **Knobs in the units you see.** "-6 dB", "1.2 kHz", "30 %", "Lowpass". The program asks Live what each knob would show and finds the right position, so no curves are guessed.
- **Names, not index numbers.** `"track": "Bass"`, `"clip": "Chorus"`, `"device": "Drum Rack > Kick > Simpler"`. A wrong name gets a list of the right ones.
- **Automation in the arrangement.** Live's interface for scripts has no way to write it there. `automation` does it anyway, for any knob, volume, pan, send or the tempo, then reads the curve back and compares. Your clips stay as they are.
- **Everything in the window.** Freeze, bounce, consolidate, export, save, fades, right-click menus, key mappings, Live's note generators: on Windows the tools can use every menu command, dialog, button and knob of Live by name, and click, drag and type where something has no name. Your own mouse stays free and Live can stay in the background.
- **One change, one undo.** Nearly every tool call is one step in Live's undo history. The tools that use Live's own window can take a few.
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

### See and hear

| Tool | What it does |
|---|---|
| `overview` | Tempo, sections, all tracks with volume, devices and clips |
| `track` | One track: devices, what is inside racks, clips with positions |
| `listen` | Record tracks silently and measure them |
| `measure` | Measure a sound file, or compare two |
| `analyze` | What is in a recording: phrases, the notes somebody sings or speaks, key, tuning, tempo, and the words if you like |
| `show` | Show you something in Live's window |

### Tracks and devices

| Tool | What it does |
|---|---|
| `mixer` | Volume, pan, sends, mute, solo, arm, rename |
| `add_track`, `edit_track`, `delete_track` | Tracks; color, copy, monitoring, inputs and outputs, folding, take lanes |
| `add_device`, `edit_device`, `delete_device` | Live's own devices; on and off, order, copy, plug-in presets, sidechain, racks with macros and variations |
| `edit_chain` | One chain of a rack or one sound of a drum rack |
| `edit_sample` | The sample in a Simpler: part, slices, warping, gain, reverse |
| `knobs`, `set_knobs` | Read and turn the knobs of a device |
| `browse`, `load` | Find and load presets, samples and plug-ins |

### From a recording to a song

| Tool | What it does |
|---|---|
| `add_clip` with `part` | Cut one line out of a long recording. iPhone voice memos (m4a), WhatsApp messages (opus) and videos work too, although Live itself refuses some of them |
| `convert` | Turn an audio clip into notes (drums, melody, chords), slices on a Drum Rack, a Simpler, a pad, or on Windows its stems or its groove |
| `drum_rack` | A kit from your own sound files: each on its pad, tuned, shortened, balanced |

### Clips and notes

| Tool | What it does |
|---|---|
| `add_clip`, `delete_clip`, `clip_to_arrangement` | Clips in the arrangement and in session slots: MIDI, from a sound file or from a MIDI file |
| `edit_clip` | Name, color, loop, markers, gain, pitch, warping, launch settings, groove, quantize, crop, key; on Windows also reverse |
| `arrange_clip` | Cut, trim, move and copy clips in the arrangement; on Windows also fades and crossfades |
| `read_notes`, `write_notes`, `edit_notes` | MIDI notes by name (C3 is note 60, as in Live); transpose, snap, loosen, lengths, velocities, chance |

### The song

| Tool | What it does |
|---|---|
| `automation`, `read_automation` | Write and read automation, in the arrangement or in a session clip |
| `sections` | The named sections (locators) |
| `song` | Time signature (on Windows also a change in the middle), key, metronome, quantization, swing, punch, Link |
| `transport` | Play, stop, position, tempo, loop |
| `scenes`, `launch`, `record` | The session view: scenes, starting clips, recording, capturing what was just played |
| `undo`, `dialog` | Undo and redo; read and answer Live's dialogs |
| `look`, `change` | Everything else in [Live's Object Model](https://docs.cycling74.com/apiref/lom/). `look` can also show Live's own documentation of it |

### Live's own window (Windows only)

| Tool | What it does |
|---|---|
| `save`, `open_set` | Save, save under a new name, write a copy; open a set or start a new one |
| `export` | Live's own export: the mix, all tracks or one track, as WAV, AIFF, FLAC or MP3 |
| `edit_time` | Insert, delete or repeat a stretch of time in the whole arrangement |
| `arrange_tracks` | Move and group tracks; sidechains stay connected |
| `menu` | Every command in Live's menu bar, also on an exact stretch of time of one track or of all |
| `map_control` | Keys of the computer keyboard and knobs of a MIDI controller for any control in Live |
| `screen`, `press` | Read Live's window and dialogs, and use what is in them: by name, or with clicks, right-clicks, drags, the wheel, keys and typing |

Every tool can be used without an assistant too, which is handy in scripts:

```sh
liveset-mcp call overview
liveset-mcp call mixer '{"track": "Bass", "volume_db": -3}'
liveset-mcp call listen '{"tracks": ["Kick", "Bass", "main"], "from": 128, "beats": 16}'
liveset-mcp call automation '{"track": "Pad", "device": "Auto Filter", "knob": "Frequency", "points": [{"at": 96, "value": "200 Hz"}, {"at": 128, "value": "10 kHz"}]}'
```

Times are in beats from the start of the song: bar 1 is beat 0, and in 4/4 bar 33 is beat 128.

### Words

`analyze` can also tell what is said and when, if you give it a speech program. None is built in. [extras/words.py](extras/words.py) is a small ready one that uses [faster-whisper](https://github.com/SYSTRAN/faster-whisper) on your own computer:

```sh
pip install faster-whisper
liveset-mcp words python C:/path/to/words.py          # small.en, medium ... at the end for a better model
```

Any other program works as well: it gets the path of a WAV file (one channel, 16 kHz, 16 bit) as its last argument and prints `[["word", start, end], ...]` in seconds. Only you can choose it, on the command line; an assistant cannot.

## Safety

- The script in Live listens on this computer only (127.0.0.1), on a random port. A program has to know a key that is made fresh each time Live starts and is stored in your own user folder. Without it the connection is closed.
- It cannot run code that is sent to it. It can read and set fields and call methods of Live's own objects, and nothing whose name starts with an underscore.
- Nothing is sent anywhere. Neither part opens a connection to the internet. (A speech program that you choose for `analyze` is your own business; the one in `extras` downloads its model once.)
- `liveset-mcp --read-only` refuses everything that would change the set. `listen` needs to add temporary tracks, so it is refused as well.
- `listen` puts the set back the way it was and only ever deletes tracks it named itself. Live still counts this as changes, so it will ask about saving.
- Nothing in the set is changed while a dialog is open in Live. A person cannot do that either, and Live can crash from it.
- `open_set` refuses while the open set has unsaved changes, and `export` does not replace a file unless it is told to.
- On Windows, `menu`, `screen` and `press` can reach everything in Live's window, its settings included. They look at Live's windows only, not at other programs, and their clicks and keys go to Live alone. While you click or type in Live yourself, they wait.
- An assistant with these tools can delete things in the open set, and save over your file. Ask it for a safety copy first (`save` with `copy`), or work in a copy.

## What it cannot do

- **Use Live's window on a Mac.** The nine tools under [Live's own window](#lives-own-window-windows-only), fades, reversing clips, time signature changes, and stems and grooves in `convert`, say so there; everything else does not need it. Save with Cmd+S yourself.
- Read the names of things inside a plug-in's own window. It can turn the knobs that the plug-in shows to Live; the rest it has to do by looking at the picture and clicking.
- Write automation on the main track, on returns and on groups at once: Live has to play that part, silently. Normal tracks take a moment.
- Line up recordings of the main output or of return tracks to the sample with `listen`. They start later by Live's latency, for example when a track has a negative delay or a plug-in looks ahead. Normal tracks are recorded exactly in place, and `export` does not have this problem.
- Work while Live shows a notice that has to be clicked away. The error says so, and on Windows it says what the notice is; `press` can answer it.

## How it works

```
assistant  <-- MCP over stdin/stdout -->  liveset-mcp (Rust)  <-- JSON lines, 127.0.0.1 -->  bridge/__init__.py inside Live
```

Live only loads control surface scripts written in Python. That part is about 800 lines: it finds objects by path, reads, sets and calls them, and does what has to happen on Live's own clock, like recording automation. Everything else is in Rust: finding things by name, turning "-6 dB" into a knob position, recording, measuring.

For Live's window the program uses Windows' accessibility service, the one screen readers use, and sends menu commands, clicks and keys to Live's window directly.

The script runs on Live's own thread about ten times a second, where Live's objects may be touched, and stays in a conversation for a few milliseconds so that a series of questions does not wait for the next turn.

## Development

```sh
cargo test                        # against a pretend Live, no Live needed
python -I tests/test_bridge.py    # the script, with stand-ins for Live's modules
python -I tests/with_live.py target/release/liveset-mcp   # every tool in a real Live, in a new empty set
```

The last one takes about four minutes. Add `sound`, `editing`, `making`, `window`, `hands` or `panels` to run one part; each needs a new, empty set.

After changing `bridge/__init__.py`, run `liveset-mcp install` and restart Live.

[MIT license](LICENSE). The ready-made programs contain [Symphonia](https://github.com/pdeljanov/Symphonia) for reading sound files, unchanged, under the [MPL 2.0](https://www.mozilla.org/MPL/2.0/).
