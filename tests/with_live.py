"""Tries every tool in a real, running Live: python -I tests/with_live.py path/to/liveset-mcp

Only works in a new, never saved set, so that nobody's song is used for testing. It is silent.
"""
import json
import math
import os
import struct
import subprocess
import sys
import tempfile
import wave

PROGRAM = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else "liveset-mcp"
used = set()


def run(tool, **args):
    used.add(tool)
    r = subprocess.run([PROGRAM, "call", tool, json.dumps(args)], capture_output=True, text=True, encoding="utf-8")
    return (json.loads(r.stdout), None) if r.returncode == 0 else (None, r.stderr.strip())


def do(tool, **args):
    answer, error = run(tool, **args)
    assert error is None, "%s %s: %s" % (tool, args, error)
    return answer


def refused(tool, **args):
    answer, error = run(tool, **args)
    assert error, "%s %s should have been refused, but: %s" % (tool, args, answer)
    return error


def near(a, b, by):
    assert abs(a - b) <= by, "%s should be %s" % (a, b)


start = do("overview")
if start["file"] or start["playing"]:
    sys.exit("Open a new, empty set first. This test does not touch saved sets.")
print("Live", start["live"])
tracks = len(start["tracks"])

# tracks and devices
do("add_track", kind="midi", name="T Synth")
do("add_track", kind="audio", name="T Audio", after="T Synth")
do("add_track", kind="return", name="T Return")
assert do("add_device", track="T Synth", name="Drift")["devices"] == ["Drift"]
assert do("add_device", track="T Synth", name="Auto Filter")["devices"] == ["Drift", "Auto Filter"]
assert do("add_device", track="T Synth", name="Utility", position=2)["devices"] == ["Drift", "Utility", "Auto Filter"]
assert "No Such Device" in refused("add_device", track="T Synth", name="No Such Device")
assert do("delete_device", track="T Synth", device="Utility")["devices"] == ["Drift", "Auto Filter"]

# knobs, in the words Live uses
got = do("set_knobs", track="T Synth", device="Auto Filter", values={"Frequency": "1.2 kHz", "Resonance": "30 %"})
assert got["Frequency"].startswith("1.2") and got["Resonance"].startswith("30"), got
slope = next(k for k in do("knobs", track="T Synth", device="Auto Filter")["knobs"] if k["name"] == "Filter Slope")
other = next(c for c in slope["choices"] if c != slope["shows"])
assert do("set_knobs", track="T Synth", device="Auto Filter", values={"Filter Slope": other}) == {"Filter Slope": other}
assert "only goes from" in refused("set_knobs", track="T Synth", device="Auto Filter", values={"Frequency": "90 kHz"})
got = do("mixer", track="T Synth", volume_db=-6, pan=-25, sends_db={"T Return": -12}, rename="T Keys")
assert (got["name"], got["mixer_device.volume@text"], got["mixer_device.panning@text"]) == ("T Keys", "-6.0 dB", "25L"), got
assert any(s["shows"] == "-12.0 dB" for s in got["sends"]), got
do("mixer", track="T Keys", volume_db=0, pan=0)

# clips and notes
notes = [{"pitch": "C3", "start": i, "length": 0.5, "velocity": 100} for i in range(8)]
do("add_clip", track="T Keys", at=8, length=8, name="Verse", notes=notes)
got = do("read_notes", track="T Keys", clip="Verse")["notes"]
assert len(got) == 8 and got[3] == ["C3", 3.0, 0.5, 100.0], got
assert do("write_notes", track="T Keys", clip="Verse", replace=[4, 8], notes=[{"pitch": "Eb3", "start": 4, "length": 4}]) == {"added": 1, "removed": 4}
assert [n[0] for n in do("read_notes", track="T Keys", clip=1)["notes"]] == ["C3"] * 4 + ["D#3"]
do("undo")
assert len(do("read_notes", track="T Keys", clip="Verse")["notes"]) == 8, "one undo takes back the whole change"
do("undo", steps=-1)
assert len(do("read_notes", track="T Keys", clip="Verse")["notes"]) == 5, "and redo brings it back"

# automation into the arrangement
do("add_clip", track="T Keys", slot=1, length=8, name="Fade", notes=notes)
do("automation", track="T Keys", slot=1, knob="volume", steps=[{"start": 0, "length": 4, "value": "-20 dB"}, {"start": 4, "length": 4, "value": "0 dB"}])
do("clip_to_arrangement", track="T Keys", slot=1, at=16)
clips = do("track", track="T Keys")
assert [(c["name"], c["from"], c["to"]) for c in clips["clips"]] == [("Verse", 8.0, 16.0), ("Fade", 16.0, 24.0)], clips
do("delete_clip", track="T Keys", clip="slot 1")
assert "session clips" not in do("track", track="T Keys")

# an audio clip from a file: half a second of 440 Hz per second, at -12 dB
folder = tempfile.mkdtemp()
tone = os.path.join(folder, "tone.wav")
with wave.open(tone, "wb") as w:
    w.setparams((2, 2, 44100, 0, "NONE", ""))
    w.writeframes(b"".join(struct.pack("<hh", *[int(32767 * 10 ** (-12 / 20) * math.sin(math.tau * 440 * i / 44100))] * 2) for i in range(44100 * 8)))
do("add_clip", track="T Audio", at=8, file=tone, name="Tone")
assert "no file" in refused("add_clip", track="T Audio", at=30, file=tone + "x")
measured = do("measure", file=tone)
near(measured["true peak dB"], -12, 0.1)

# listening
heard = do("listen", tracks=["T Audio", "T Keys", "main"], **{"from": 8}, beats=8, folder=folder)["tracks"]
near(heard["T Audio"]["true peak dB"], -12, 0.1)
near(heard["T Audio"]["loudness LUFS"], measured["loudness LUFS"], 0.1)
assert heard["Main"]["average level dB"] > heard["T Audio"]["average level dB"] - 0.1, heard
near(do("measure", file=heard["T Audio"]["file"], against=tone)["compared"]["loudness dB"], 0, 0.1)
do("mixer", track="T Audio", volume_db=-6)
near(do("listen", tracks=["T Audio"], **{"from": 8}, beats=4)["tracks"]["T Audio"]["true peak dB"], -18, 0.15)
do("mixer", track="T Audio", volume_db=0)
fade = do("listen", tracks=["T Keys"], **{"from": 16}, beats=4)["tracks"]["T Keys"], do("listen", tracks=["T Keys"], **{"from": 20}, beats=4)["tracks"]["T Keys"]
near(fade[1]["average level dB"] - fade[0]["average level dB"], 20, 1.5)
assert do("listen", tracks=["T Audio"], **{"from": 0}, beats=4)["tracks"]["T Audio"] == {"seconds": 2.0, "silent": True}
do("add_clip", track="T Audio", at=0, file=tone, name="Start")
do("transport", at=12)
before = do("overview")
heard = do("listen", tracks=["T Audio"], **{"from": 0}, beats=2, folder=folder)["tracks"]["T Audio"]
near(do("measure", file=heard["file"], to=0.5, against=tone)["compared"]["average level dB"], 0, 0.1)
with wave.open(heard["file"]) as w:
    size, width = w.getnchannels() * w.getsampwidth(), w.getsampwidth()
    first = w.readframes(2000)
begins = next(i for i in range(2000) if abs(int.from_bytes(first[i * size : i * size + width], "little", signed=True)) > 1 << (8 * width - 9))
assert begins < 45, "the recording starts %d samples late" % begins
after = do("overview")
assert after == before, "listening leaves no traces"

# transport, silently
main = after["main"]["mixer_device.volume@text"]
do("mixer", track="main", volume_db=-100)
do("transport", tempo=128, at=16, looping=[8, 16])
got = do("transport", action="play", at=9)
assert got["loop"] and (got["loop_start"], got["loop_length"]) == (8.0, 8.0), got
playing = do("overview")
assert playing["playing"] and 9 <= playing["position"] < 16 and playing["tempo"] == 128, playing
assert "playing" in refused("listen", tracks=["T Audio"], **{"from": 8}, beats=4)
do("transport", action="stop", looping=[], tempo=start["tempo"])
do("mixer", track="main", volume_db=float(main.split()[0]))

# the browser
assert "Drift" in str(do("browse", place="instruments"))
found = do("browse", place="sounds", search="bass")["items"]
preset = next(i for i in found if not i.endswith("/"))
assert do("load", track="T Keys", item=preset)["devices"], preset

# everything else
assert "tempo" in do("look", path="song")
assert do("look", path="song", fields=["tracks[].name"])["tracks[].name"][-2:] == ["T Keys", "T Audio"]
do("change", changes=[{"path": "song/tracks/%d" % tracks, "field": "name", "value": "T Changed"}])
do("change", changes=[{"path": "song/tracks/%d" % tracks, "field": "name", "value": "T Keys"}])
assert do("dialog")["open"] == 0
assert "no dialog" in refused("dialog", press=0)

for t in ("T Keys", "T Audio", "T Return"):
    do("delete_track", track=t)
end = do("overview")
assert [t["name"] for t in end["tracks"] + end["returns"]] == [t["name"] for t in start["tracks"] + start["returns"]]
listed = {line.split()[0] for line in subprocess.run([PROGRAM, "tools"], capture_output=True, text=True, encoding="utf-8").stdout.splitlines()}
assert used == listed, "not tried: %s" % (listed - used)
print("all %d tools work" % len(used))
