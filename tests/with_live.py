"""Tries every tool in a real, running Live: python -I tests/with_live.py path/to/liveset-mcp [part ...]

The parts are sound, editing, making and (Windows) window, hands and panels; all of them if none is named. Only works in a new, never saved
set, so that nobody's song is used for testing. It is silent.
"""
import json
import math
import os
import struct
import subprocess
import sys
import tempfile
import time
import wave

PROGRAM = os.path.abspath(sys.argv[1]) if len(sys.argv) > 1 else "liveset-mcp"
PARTS = sys.argv[2:] or ["sound", "editing", "making"] + ["window", "hands", "panels"] * (sys.platform == "win32")


def run(tool, **args):
    r = subprocess.run([PROGRAM, "call", tool, json.dumps(args)], capture_output=True, text=True, encoding="utf-8")
    if r.returncode:
        return None, r.stderr.strip()
    return (r.stdout if tool == "screen" else json.loads(r.stdout)), None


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


def empty_set():
    now = do("overview")
    if now["file"] or now["playing"]:
        sys.exit("Open a new, empty set first. This test does not touch saved sets.")
    return now


def names():
    return do("look", path="song", fields=["tracks[].name"])["tracks[].name"]


folder = tempfile.mkdtemp()
tone = os.path.join(folder, "tone.wav")
with wave.open(tone, "wb") as w:  # 440 Hz at -12 dB
    w.setparams((2, 2, 44100, 0, "NONE", ""))
    w.writeframes(b"".join(struct.pack("<hh", *[int(32767 * 10 ** (-12 / 20) * math.sin(math.tau * 440 * i / 44100))] * 2) for i in range(44100 * 8)))

def sound():
    start = empty_set()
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

    # an audio clip from a file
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


def editing():
    empty_set()
    do("add_track", kind="midi", name="E Synth")
    do("add_track", kind="audio", name="E Audio", after="E Synth")
    do("add_device", track="E Synth", name="Drift")

    # clips
    notes = [{"pitch": "C3", "start": i, "length": 0.5, "velocity": 80} for i in range(8)]
    do("add_clip", track="E Synth", at=8, length=8, name="Verse", notes=notes)
    got = do("edit_clip", track="E Synth", clip="Verse", name="Chorus", color="#0000ff", loop=[8, 12], looping=True, signature="3/4", key="F#", scale="Minor")
    assert (got["name"], got["loop"], got["signature"], got["scale"]) == ("Chorus", [8.0, 12.0], "3/4", "F# Minor"), got
    do("edit_clip", track="E Synth", clip="Chorus", loop=[0, 8])
    song = os.path.join(folder, "song.mid")
    with open(song, "wb") as f:  # C3 for a beat, E3 for five beats on a second track
        one, two = b"\0\xff\x03\x04Lead\0\x90\x3c\x64\x60\x3c\0\0\xff\x2f\0", b"\0\x91\x40\x50\x83\x60\x40\0\0\xff\x2f\0"
        f.write(b"MThd\0\0\0\x06\0\x01\0\x02\0\x60" + b"".join(b"MTrk" + struct.pack(">I", len(t)) + t for t in (one, two)))
    got = do("add_clip", track="E Synth", slot=5, file=song)
    assert (got["name"], got["length"], got["notes"]) == ("song", 8.0, 2), got
    assert do("add_clip", track="E Synth", slot=6, file=song, midi_track=1)["name"] == "Lead"
    assert do("read_notes", track="E Synth", clip="slot 6")["notes"] == [["C3", 0.0, 1.0, 100.0]]
    assert "2 tracks" in refused("add_clip", track="E Synth", slot=7, file=song, midi_track=3)
    for i in (5, 6):
        do("delete_clip", track="E Synth", clip="slot %d" % i)

    clips = lambda t="E Synth": [c[1:] for c in do("arrange_clip", track=t, clip=1, copy_to=[])["clips"]]
    do("arrange_clip", track="E Synth", clip=1, split_at=[10, 12])
    assert clips() == [[8.0, 10.0], [10.0, 12.0], [12.0, 16.0]], clips()
    do("arrange_clip", track="E Synth", clip=2, copy_to=[20, 30])
    do("arrange_clip", track="E Synth", clip=3, cut_out=[13, 14])
    do("arrange_clip", track="E Synth", clip=1, keep=[8.5, 9.5])
    do("arrange_clip", track="E Synth", clip=2, move_to=11)
    assert clips() == [[8.5, 9.5], [11.0, 13.0], [14.0, 16.0], [20.0, 22.0], [30.0, 32.0]], clips()
    assert "nothing to cut" in refused("arrange_clip", track="E Synth", clip=1, split_at=[50])
    do("add_clip", track="E Synth", slot=1, length=4, name="Loop", notes=notes[:4])
    do("arrange_clip", track="E Synth", clip="slot 1", copy_to_slot=3)
    assert do("edit_clip", track="E Synth", clip="slot 3", launch_mode="gate", launch_quantization="1/8", legato=True)["launch"] == {"mode": "gate", "quantization": "1/8", "legato": True}

    # notes
    assert do("edit_notes", track="E Synth", clip="slot 1", transpose=12, velocity_times=0.5, shift=0.1, **{"from": 2})["first ones now"] == [["C4", 2.1, 0.5, 40.0], ["C4", 3.1, 0.5, 40.0]]
    do("edit_notes", track="E Synth", clip="slot 1", snap=0.5, length=0.25)
    assert do("edit_notes", track="E Synth", clip="slot 1", pitches=["C4"], delete=True) == {"deleted": 2}
    got = do("read_notes", track="E Synth", clip="slot 1")["notes"]
    assert got == [["C3", 0.0, 0.25, 80.0], ["C3", 1.0, 0.25, 80.0]], got

    # audio clips and samples
    do("add_clip", track="E Audio", at=0, file=tone, name="Tone")
    got = do("edit_clip", track="E Audio", clip="Tone", gain_db=-4.5, transpose=-2, detune=10, warping=True, warp_mode="complex pro")["audio"]
    assert (got["gain"], got["transpose"], got["warping"], got["warp mode"]) == ("-4.50 dB", -2, True, "complex pro"), got
    do("add_track", kind="midi", name="E Rack")
    do("add_device", track="E Rack", name="Instrument Rack")
    got = do("edit_device", track="E Rack", device=1, add_chain="Low", macros=4, store_variation=True, rename="My Rack")
    assert (got["device"], got["chains"], got["macros"], got["variations"]) == ("My Rack", ["Low"], 4, 1), got
    got = do("edit_chain", track="E Rack", device="My Rack", chain="Low", volume_db=-6, pan=25, add_device="Simpler", mute=True)
    assert (got["volume"], got["pan"], got["devices"], got["muted"]) == ("-6.0 dB", "25R", ["Simpler"], True), got
    got = do("edit_sample", track="E Rack", device="My Rack > Low > Simpler", file=tone)
    near(got["seconds"], 8, 0.001)
    got = do("edit_sample", track="E Rack", device="My Rack > Low > 1", part=[1, 5], mode="slicing", slice_by="regions", regions=4)
    assert got["part"] == [1.0, 5.0] and len(got["slices"]["at"]) == 4, got

    # devices and tracks
    do("add_device", track="E Audio", name="Compressor")
    do("add_device", track="E Audio", name="Utility")
    assert do("edit_device", track="E Audio", device="Utility", position=1)["devices"] == ["Utility", "Compressor"]
    got = do("edit_device", track="E Audio", device="Compressor", sidechain="E Synth", sidechain_tap="Pre FX", on=False)
    assert (got["sidechain"], got["sidechain tap"], got["off"]) == ("E Synth", "Pre FX", True), got
    got = do("edit_track", track="E Audio", color="#ff0000", monitor="off", input="E Synth", output="Sends Only")
    assert (got["monitor"], got["input"][0], got["output"][0]) == ("off", "E Synth", "Sends Only"), got
    assert "is not one of" in refused("edit_track", track="E Audio", input="Nothing")
    do("edit_track", track="E Synth", duplicate=True)
    assert names().count("E Synth") == 2
    do("undo")

    # sections, settings, scenes
    do("sections", add=[{"name": "Drop", "beat": 16}, {"name": "Intro", "beat": 0}])
    got = do("sections", rename={"Drop": "Break"}, add=[{"name": "End", "beat": 32}])["sections"]
    assert [(c["name"], c["beat"]) for c in got] == [("Intro", 0.0), ("Break", 16.0), ("End", 32.0)], got
    assert [c["name"] for c in do("sections", delete=["Break"], go_to="End")["sections"]] == ["Intro", "End"]
    near(do("overview")["position"], 32, 0.01)
    old = do("song")
    got = do("song", swing=0.25, launch_quantization="1/4", record_quantization="1/16", key="D", scale="Dorian", for_all_clips=True)
    assert (got["swing"], got["launch quantization"], got["record quantization"]) == (0.25, "1/4", "1/16"), got
    assert do("edit_clip", track="E Synth", clip="slot 1")["scale"] == "D Dorian"
    do("song", swing=old["swing"], launch_quantization=old["launch quantization"], record_quantization=old["record quantization"])
    got = do("scenes", action="add", name="Party", tempo=126)["scenes"][-1]
    assert (got["name"], got["tempo"]) == ("Party", 126.0), got
    assert do("scenes", action="delete", scene="Party")["scenes"][0]["clips"] == {"E Synth": "Loop"}

    # automation in the arrangement, on every kind of track
    line = [{"at": 4, "value": "-20 dB"}, {"at": 8, "value": "0 dB"}, {"at": 8, "value": "-10 dB"}, {"at": 12, "value": "-10 dB"}]
    for t in ("E Synth", "E Audio", "main"):
        before = do("arrange_clip", track=t, clip=1, copy_to=[]) if t != "main" else None
        assert do("automation", track=t, knob="volume", points=line)["checked"] == "reads back as written", t
        got = dict(map(tuple, do("read_automation", track=t, knob="volume", every=2, to=15, **{"from": 1})["values"]))
        assert (got[1.0], got[3.0], got[9.0], got[11.0], got[13.0]) == ("0.0 dB", "0.0 dB", "-10.0 dB", "-10.0 dB", "0.0 dB"), (t, got)
        assert before is None or before == do("arrange_clip", track=t, clip=1, copy_to=[]), "the clips stay as they were"
    do("add_device", track="E Synth", name="Auto Filter")
    assert do("automation", track="E Synth", device="Auto Filter", knob="Frequency", points=[{"at": 0, "value": "200 Hz"}, {"at": 16, "value": "10 kHz"}])["checked"] == "reads back as written"
    near(float(do("read_automation", track="E Synth", knob="volume", every=1, to=11, **{"from": 10})["values"][0][1].split()[0]), -10, 0.1)
    assert do("read_automation", track="E Synth", knob="pan", to=4, **{"from": 0})["automated"] is False

    # playing and recording, silently
    do("add_track", kind="midi", name="E Quiet")
    do("add_clip", track="E Quiet", slot=2, length=4, name="Nothing")
    assert do("launch", track="E Quiet", slot=2)["is_playing"]
    do("launch", stop=True)
    do("transport", action="stop")
    do("song", back_to_arrangement=True)
    got = do("record", action="start", at=100, tracks=["E Quiet"])
    assert got["record_mode"] and got["is_playing"], got
    got = do("record", action="stop")
    assert not got["record_mode"] and not got["is_playing"], got
    assert do("track", track="E Quiet")["clips"][0]["from"] == 100.0
    assert do("show", view="session", track="E Synth")["view"] == "Session"
    assert do("show", view="arrangement", track="E Synth", clip=1)["track"] == "E Synth"
    assert "tempo" in do("look", path="song", manual=True)["tempo"][1].lower()


def write(name, seconds, wave_at):
    """A sound of our own: wave_at gives the value from -1 to 1 at every second."""
    file = os.path.join(folder, name)
    with wave.open(file, "wb") as w:
        w.setparams((1, 2, 44100, 0, "NONE", ""))
        w.writeframes(b"".join(struct.pack("<h", int(32767 * wave_at(i / 44100))) for i in range(int(44100 * seconds))))
    return file


def making():
    empty_set()
    # a voice that sings A, C, pauses, and sings E; and four bars of a beat at 120
    sung = [(0.5, 0.4, 220.0), (0.9, 0.4, 261.63), (2.3, 0.6, 329.63)]

    def voice(t):
        for at, long, hz in sung:
            if at <= t < at + long:
                edge = min(1, (t - at) / 0.02, (at + long - t) / 0.02)
                return 0.15 * edge * sum(math.sin(math.tau * hz * k * t) / k for k in range(1, 6))
        return 0

    def drum(t):
        beat, since = divmod(t, 0.5)
        return 0.7 * math.exp(-20 * since) * math.sin(math.tau * (60 if beat % 2 == 0 else 220) * since)

    voice, drum = write("voice.wav", 3.5, voice), write("beat.wav", 8, drum)
    got = do("analyze", file=voice, attacks=True)
    assert len(got["phrases"]) == 2 and [n[0] for p in got["phrases"] for n in p["notes"]] == ["A2", "C3", "E3"], got
    near(got["phrases"][1]["from"], 2.3, 0.06)
    near(do("analyze", file=drum)["tempo"]["bpm"], 120, 0.1)
    here = os.path.join(os.path.dirname(os.path.abspath(__file__)), "sounds")
    near(do("measure", file=os.path.join(here, "tone.opus"))["seconds"], 1, 0.05)

    # one line out of a recording, a voice message from a phone, and where they are heard
    do("add_track", kind="audio", name="M Audio")
    do("add_clip", track="M Audio", at=8, file=voice, part=[2.2, 3.0], name="Line")
    do("edit_clip", track="M Audio", clip="Line", warping=False)
    got = do("analyze", track="M Audio", clip="Line")
    near(got["seconds"], 0.8, 0.01)
    near(got["phrases"][0]["heard at beat"][0], 8.2, 0.15)
    for i, end in enumerate(("m4a", "opus")):
        do("add_clip", track="M Audio", at=16 + 8 * i, file=os.path.join(here, "tone." + end), name=end)

    # words, with a pretend speech program that is set up in a place of its own
    away = dict(os.environ, LIVESET_MCP_SESSION=os.path.join(folder, "session.json"))
    ask = lambda *a: subprocess.run([PROGRAM, *a], capture_output=True, text=True, encoding="utf-8", env=away)
    question = json.dumps({"file": voice, "from": 0.4, "words": True})
    assert "no speech program is set up" in ask("call", "analyze", question).stderr
    script = os.path.join(folder, "pretend.py")
    with open(script, "w") as f:
        f.write("import json, sys, wave\nw = wave.open(sys.argv[2])\nassert (w.getframerate(), w.getnchannels(), w.getsampwidth()) == (16000, 1, 2)\nprint(json.dumps([[sys.argv[1], 0.1, 0.4], ['you', 2.0, 2.4]]))")
    assert "does not work" in ask("words", sys.executable, script + ".missing").stderr
    assert ask("words", sys.executable, script, "hello").returncode == 0
    got = [p["words"] for p in json.loads(ask("call", "analyze", question).stdout)["phrases"]]
    assert got == [[["hello", 0.5, 0.8]], [["you", 2.4, 2.8]]], got

    # another recording with the same name and length, as phones make them, is not mistaken for the first
    os.mkdir(os.path.join(folder, "other"))
    other = write(os.path.join("other", "voice.wav"), 3.5, lambda t: 0.3 * math.sin(math.tau * 500 * t))
    do("add_clip", track="M Audio", at=32, file=other, part=[2.2, 3.0], name="Other")
    do("add_clip", track="M Audio", at=36, file=voice, part=[2.2, 3.0], name="Again")
    files = {c["name"]: c["file"] for c in do("track", track="M Audio")["clips"]}
    assert files["Other"] != files["Line"] == files["Again"], files
    for c in ("Other", "Again"):
        do("delete_clip", track="M Audio", clip=c)

    # sound into parts
    do("add_clip", track="M Audio", at=40, file=drum, name="Beat")
    got = do("convert", track="M Audio", clip="Beat", to="slices", regions=8, name="M Slices")["new"][0]
    assert got["track"] == "M Slices" and got["clips"][0]["from"] == 40 and got["clips"][0]["notes"] == 8, got
    assert [round(n[1]) for n in do("read_notes", track="M Slices", clip=1)["notes"]] == [0, 2, 4, 6, 8, 10, 12, 14]
    got = do("convert", track="M Audio", clip="Beat", to="drums", name="M Drums")["new"][0]
    assert got["track"] == "M Drums" and got["clips"][0]["notes"] >= 12, got
    assert do("convert", track="M Audio", clip="Beat", to="simpler", name="M Simpler")["new"][0]["track"] == "M Simpler"
    assert do("convert", track="M Audio", clip="Beat", to="pad", name="M Pad")["new"][0]["track"] == "M Pad"
    do("edit_clip", track="M Audio", clip="Beat", warp_markers={"add": [[1.0, 2.25]]})
    do("arrange_clip", track="M Audio", clip="Beat", copy_to_slot=1)
    beats = [do("look", path="song/tracks/%d/%s/warp_markers/1" % (names().index("M Audio"), c), fields=["beat_time"]) for c in ("clip_slots/0/clip", "arrangement_clips/3")]
    assert beats == [{"beat_time": 2.25}] * 2, beats
    assert "MIDI clip" in refused("convert", track="M Slices", clip=1, to="melody")

    # a kit of one's own
    do("add_track", kind="midi", name="M Kit")
    pads = [{"file": drum, "part": [0, 0.4], "note": "C1", "name": "Low", "transpose": -5, "volume_db": -3}, {"file": drum, "part": [0.5, 0.9], "name": "High", "decay_ms": 120, "choke": 1, "pan": -20}]
    assert do("drum_rack", track="M Kit", name="M Rack", pads=pads) == {"rack": "M Rack", "pads": [["C1", "Low"], ["C#1", "High"]]}
    knobs = lambda: {k["name"]: k["shows"] for k in do("knobs", track="M Kit", device="M Rack > Low > 1")["knobs"]}
    assert knobs()["Transpose"] == "-5 st", knobs()
    do("drum_rack", track="M Kit", device="M Rack", pads=[{"file": tone, "note": "C1", "name": "Other"}])
    assert [c["name"] for c in do("track", track="M Kit")["devices"][0]["chains"]] == ["Other", "High"]
    if sys.platform == "win32":  # these two only exist in Live's menus
        assert do("convert", track="M Audio", clip="Beat", to="groove", name="M Groove")["groove"] == "M Groove"
        do("edit_clip", track="M Slices", clip=1, groove="M Groove")
        assert do("edit_clip", track="M Slices", clip=1)["groove"] == "M Groove"
        do("edit_clip", track="M Slices", clip=1, groove="")
        got = do("convert", track="M Audio", clip="Beat", to="stems", stems=["drums", "bass"])["new"]
        assert [(t["track"], t["clips"][0]["from"], t["clips"][0]["to"]) for t in got] == [("Drums Beat", 40, 56), ("Bass Beat", 40, 56)], got
        got = do("track", track="M Audio")
        assert len(got["clips"]) == 4 and [c["slot"] for c in got["session clips"]] == [1], "the copy it worked with is gone"

    # what was cut out and converted lies in Live's library now; this was only a test
    mine = {c["file_path"] for i in range(len(names())) if names()[i] == "M Audio" for c in [do("look", path="song/tracks/%d/arrangement_clips/%d" % (i, n), fields=["file_path"]) for n in range(3)]}
    assert all(os.path.basename(os.path.dirname(f)) == "Imported" for f in mine), mine
    imported = os.path.dirname(mine.pop())
    for t in ("M Audio", "M Kit"):
        do("delete_track", track=t)
    for f in ("voice 2.20-3.00.wav", "voice 2.20-3.00 2.wav", "tone.wav", "tone 2.wav", "beat 0.00-0.40.wav", "beat 0.50-0.90.wav"):
        for end in ("", ".asd"):
            try:
                os.remove(os.path.join(imported, f + end))
            except OSError:
                pass  # Live may still hold it


def window():
    empty_set()
    assert any("Export Audio" in c for c in do("menu")["commands"])
    before = do("look", path="song", fields=["metronome"])["metronome"]
    do("press", steps=[{"name": "Metronome", "on": not before}])
    assert do("look", path="song", fields=["metronome"])["metronome"] is not before
    do("press", steps=[{"name": "Metronome", "on": before}])
    assert "Metronome" in str(run("screen", search="Metronome"))

    # behind an open dialog nothing may change: Live can crash when a track disappears that its export window shows
    do("add_track", kind="midi", name="W First")
    do("menu", command="Export Audio/Video...")
    do("press", steps=[{"name": "Normalize", "on": True}, {"name": "Normalize", "on": False}])
    for tool, args in (("undo", {}), ("add_track", {"kind": "midi", "name": "W No"}), ("transport", {"tempo": 99}), ("menu", {"command": "Edit > Undo"}), ("save", {})):
        assert "dialog is open" in refused(tool, **args), tool
    assert do("overview")["tempo"] == 120
    do("press", steps=[{"name": "Cancel"}])

    # moving and grouping
    for t in ("W One", "W Two", "W Three"):
        do("add_track", kind="midi", name=t)
        do("add_device", track=t, name="Drift")
    do("add_device", track="W Two", name="Compressor")
    do("edit_device", track="W Two", device="Compressor", sidechain="W One")
    do("arrange_tracks", tracks=["W One"], before=1)
    assert names()[0] == "W One" and do("edit_device", track="W Two", device="Compressor")["sidechain"] == "W One"
    got = do("arrange_tracks", tracks=["W Three", "W One"], new_group="W Group")["tracks now"]
    assert [t[1:] for t in got[:3]] == [["W Group"], ["W Three", "in W Group"], ["W One", "in W Group"]], got

    # time
    do("add_clip", track="W One", at=0, length=16, name="Long")
    span = lambda: [c[1:] for c in do("arrange_clip", track="W One", clip=1, copy_to=[])["clips"]]
    do("edit_time", action="insert", beats=8, **{"from": 4})
    assert span() == [[0.0, 4.0], [12.0, 24.0]], span()
    do("edit_time", action="delete", beats=8, **{"from": 4})
    assert span() == [[0.0, 4.0], [4.0, 16.0]], span()
    do("edit_time", action="duplicate", beats=4, **{"from": 0})
    assert span() == [[0.0, 4.0], [4.0, 8.0], [8.0, 20.0]], span()

    do("add_clip", track="W Two", at=600, length=8, name="Far")  # a full song, with little room behind its end
    before = names()
    do("edit_time", action="insert", beats=32, **{"from": 100})
    assert [c[1:] for c in do("arrange_clip", track="W Two", clip="Far", copy_to=[])["clips"]] == [[632.0, 640.0]] and names() == before
    do("delete_clip", track="W Two", clip="Far")

    # freezing, exporting, saving, opening
    do("menu", command="Freeze Track", track="W Two")
    assert do("edit_track", track="W Two").get("frozen")
    do("add_track", kind="audio", name="W Tone")
    do("add_clip", track="W Tone", at=0, file=tone)
    file = os.path.join(folder, "out.wav")
    got = do("export", file=file, beats=8, mp3=True, **{"from": 0})["exported"]
    assert len(got) == 2 and os.path.getsize(os.path.join(folder, "out.mp3")) > 1000, got
    near(do("measure", file=file)["true peak dB"], -12, 0.2)
    near(do("measure", file=file)["seconds"], 4, 0.01)
    assert "already there" in refused("export", file=file)
    got = do("export", file=os.path.join(folder, "stem.wav"), beats=4, what="W Tone", bits=16, **{"from": 0})["exported"]
    near(got[0]["sound"]["true peak dB"], -12, 0.2)
    assert "has no" in refused("export", file=os.path.join(folder, "none.wav"), beats=4, what="Nobody", **{"from": 0})
    do("export", file=os.path.join(folder, "each.wav"), beats=4, what="all tracks", sample_rate=48000, as_loop=True, **{"from": 0})
    assert os.path.exists(os.path.join(folder, "each W Tone.wav"))
    assert "each W Tone.wav" in refused("export", file=os.path.join(folder, "each.wav"), beats=4, what="all tracks", **{"from": 0})
    # a second window, like that of a plug-in, is no dialog
    do("menu", command="View > Second Window")
    do("export", file=os.path.join(folder, "second.wav"), beats=4, **{"from": 0})
    copy = do("save", copy=os.path.join(folder, "copy.als"))["saved"]
    assert do("overview")["file"] == ""
    do("menu", command="View > Second Window")
    first = do("save", as_file=os.path.join(folder, "first.als"))["saved"]
    assert do("overview")["file"] == first
    do("mixer", track="W Tone", rename="W Changed")
    assert "not saved" in refused("open_set")
    assert do("save") == {"saved": first}
    assert "note" in do("save")
    assert do("open_set", file=copy)["opened"]["file_path"] == copy
    assert "W Tone" in names()
    assert do("open_set")["opened"]["file_path"] == ""


def hands():
    """What only works with the mouse and the keys, all of it sent to Live's window alone."""
    empty_set()
    for t in ("H One", "H Two"):
        do("add_track", kind="audio", name=t)
        do("add_clip", track=t, at=16, file=tone)
    spans = lambda t: [c[1:] for c in do("arrange_clip", track=t, clip=1, copy_to=[])["clips"]]
    marks = lambda: [(m["name"], m["beat"]) for m in do("sections")["sections"]]

    # sections, also between the lines of Live's grid
    do("transport", at=6)
    time.sleep(0.3)
    place = ["loop_start", "loop_length", "current_song_time", "start_time"]
    before = do("look", path="song", fields=place)
    mine = [("Fifty", 50.0), ("Half", 50.5), ("Odd", 57.3)]
    do("sections", add=[{"beat": b, "name": n} for n, b in mine])
    assert marks() == mine, marks()

    # an exact stretch of one track, or of all of them
    do("menu", command="Consolidate", track="H Two", **{"from": 17, "to": 19.5})
    assert spans("H Two") == [[16.0, 17.0], [17.0, 19.5], [19.5, 32.0]] and spans("H One") == [[16.0, 32.0]], spans("H Two")
    do("menu", command="Split", **{"from": 24, "to": 26})
    assert spans("H One") == [[16.0, 24.0], [24.0, 26.0], [26.0, 32.0]], spans("H One")

    # fades
    do("arrange_clip", track="H One", clip=1, fade_in=2.3)
    do("arrange_clip", track="H One", clip=3, fade_out=4)
    do("arrange_clip", track="H One", clip=1, crossfade=1.5)
    heard = do("listen", tracks=["H One"], **{"from": 15}, beats=18, folder=folder)["tracks"]["H One"]["file"]
    peak = lambda at: do("measure", file=heard, **{"from": (at - 15) / 2, "to": (at - 14.5) / 2}).get("true peak dB", -99)
    peaks = [peak(at) for at in (15.4, 16, 31.5)] + [abs(peak(at) + 12) for at in (18.5, 20, 23.75, 25, 27.4)]
    assert peaks[0] < -40 and peaks[1] < -16 and peaks[2] < -24 and max(peaks[3:]) < 0.3, peaks
    assert refused("arrange_clip", track="H One", clip=1, fade_in=20)
    assert marks() == mine, marks()  # nothing of ours is left, and nothing of theirs is gone
    assert do("look", path="song", fields=place) == before, before  # playing starts where it did

    # another time signature in the middle of the song; `listen` still hits its place
    do("song", signature="7/8", signature_from=80)
    do("add_clip", track="H One", at=90, file=tone, part=[0, 1])
    heard = do("listen", tracks=["H One"], **{"from": 89}, beats=4, folder=folder)["tracks"]["H One"]["file"]
    parts = [do("measure", file=heard, **{"from": a, "to": b}) for a, b in ((0, 0.49), (0.5, 0.55), (1.45, 1.5), (1.51, 2))]
    assert [bool(p.get("silent")) for p in parts] == [True, False, False, True], parts
    bars = []
    for at in (70, 90):
        do("transport", at=at)
        time.sleep(0.3)
        bars.append(do("overview")["beats per bar"])
    assert bars == [4.0, 3.5], bars
    do("transport", at=0)

    # tracks in a group, further down than the window shows
    for i in range(8):
        do("add_track", kind="midi", name="H Fill %d" % i)
    for t in ("H Low", "H Lower"):
        do("add_track", kind="audio", name=t)
        do("add_clip", track=t, at=0, file=tone)
    do("arrange_tracks", tracks=["H Low", "H Lower"], new_group="H Group")
    do("menu", command="Split", track="H Lower", **{"from": 4, "to": 6})
    assert spans("H Lower") == [[0.0, 4.0], [4.0, 6.0], [6.0, 16.0]] and spans("H Low") == [[0.0, 16.0]], spans("H Lower")
    do("map_control", track="H Low", control="Solo/Cue", key="Z")
    assert "H Low" in str(do("map_control")["keys"])
    do("edit_track", track="H Group", folded=True)
    assert "folded group" in refused("arrange_clip", track="H Lower", clip=1, fade_in=1)

    # what cannot work says why
    assert "which signature" in refused("song", signature_from=8)


def panels():
    """Keys for controls, context menus, and the panels of devices and clips."""
    empty_set()
    for t in ("H One", "H Two"):
        do("add_track", kind="audio", name=t)
    do("add_track", kind="midi", name="H Synth")
    do("add_device", track="H Synth", name="Drift")
    keys = lambda: [k[:1] + k[2:3] for k in do("map_control")["keys"]]
    do("map_control", track="H Two", control="Solo/Cue", key="Q")
    do("map_control", track="H Synth", device="Drift", control="Low-Pass Frequency", key="W")
    assert keys() == [["q", "Solo/Cue"], ["w", "Low-Pass Frequency"]], keys()
    do("press", steps=[{"name": "Track Headers", "at": [-30, 200], "mouse": "left"}, {"keys": "Q"}])
    assert do("look", path="song", fields=["tracks[].solo"])["tracks[].solo"].count(True) == 1
    do("press", steps=[{"keys": "Q"}])
    do("map_control", remove="q")
    do("map_control", remove="w")
    assert keys() == [] and "no MIDI" in refused("map_control", track="H Two", control="Solo/Cue", wait_for_midi=1)

    # context menus, typing, a macro
    do("press", steps=[{"name": "H Two", "nth": 1, "mouse": "right"}, {"name": "Rename"}, {"text": "H Zwei"}, {"keys": "Enter"}])
    assert "H Zwei" in names(), names()
    do("press", steps=[{"name": "H One", "nth": 1, "mouse": "right"}])
    assert "Freeze Track" in run("screen")[0]
    do("press", steps=[{"keys": "Escape"}])
    do("show", track="H Synth", device="Drift")
    do("menu", command="Edit > Group")
    do("show", track="H Synth", device="Instrument Rack > Drift > Drift")
    time.sleep(0.5)
    do("press", steps=[{"name": "Low-Pass Frequency", "inside": "Drift", "mouse": "right"}, {"name": "Map to Macro 1"}])
    knob = do("knobs", track="H Synth", device="Instrument Rack")["knobs"][1]
    assert knob["name"] != "Macro 1", knob

    # the panels of a clip: launch settings, and Live's own generators of notes
    do("add_clip", track="H Synth", slot=1, length=4, name="Riff")
    n = names().index("H Synth")
    do("change", changes=[{"path": "song/view", "field": "detail_clip", "value": {"path": "song/tracks/%d/clip_slots/0/clip" % n}}])
    do("menu", command="Clip View")
    time.sleep(0.5)
    do("press", steps=[{"name": "Launch Properties"}, {"name": "Launch Mode", "inside": "Clip Detail", "value": "Gate"}])
    assert do("look", path="song/tracks/%d/clip_slots/0/clip" % n, fields=["launch_mode"])["launch_mode"] == 1
    do("press", steps=[{"name": "MIDI Generative Tools"}, {"name": "Density", "inside": "Clip Detail", "value": "5"}, {"name": "Apply", "inside": "Clip Detail"}])
    assert len(do("read_notes", track="H Synth", clip="slot 1")["notes"]) >= 5
    do("edit_clip", track="H Synth", clip="slot 1", groove="")  # finds its menu although another tab is open

    do("write_notes", track="H Synth", clip="slot 1", notes=[{"pitch": "C3", "start": 0, "length": 1}], replace=[0, 4])
    do("edit_clip", track="H Synth", clip="slot 1", reverse=True)
    assert do("read_notes", track="H Synth", clip="slot 1")["notes"][0][:2] == ["C3", 3.0]
    do("add_clip", track="H One", at=0, file=tone, name="Tone")
    sound = lambda: do("track", track="H One")["clips"][0]["file"]
    do("edit_clip", track="H One", clip="Tone", reverse=True)
    assert sound() == "tone R.wav", sound()
    do("edit_clip", track="H One", clip="Tone", reverse=True)
    assert sound() == "tone.wav", sound()

    # what cannot work says why
    assert "no \"Nothing\"" in refused("press", steps=[{"name": "Nothing", "mouse": "left"}])
    assert "key" in refused("press", steps=[{"keys": "Hyper+Q"}])


for part in PARTS:
    began = time.time()
    {"sound": sound, "editing": editing, "making": making, "window": window, "hands": hands, "panels": panels}[part]()
    print("%s: fine (%d s)" % (part, time.time() - began))
listed = {line.split()[0] for line in subprocess.run([PROGRAM, "tools"], capture_output=True, text=True, encoding="utf-8").stdout.splitlines()}
with open(__file__, encoding="utf-8") as f:
    source = f.read()
untried = [t for t in sorted(listed) if '"%s"' % t not in source]
assert not untried, "not tried here: %s" % untried
print("%d tools, all of them have a test" % len(listed))
