"""The script that runs inside Live, tested without Live: python -I tests/test_bridge.py

Live's own modules are replaced by small stand-ins, the socket is real.
"""
import importlib.util
import json
import os
import pathlib
import socket
import sys
import tempfile
import threading
import types


class ControlSurface:
    def __init__(self, c_instance):
        self.shown = []

    def song(self):
        return SONG

    def show_message(self, m):
        self.shown.append(m)

    def log_message(self, m):
        self.shown.append(m)

    def update_display(self):
        pass

    def disconnect(self):
        pass


class Knob:
    name, value, min, max = "Volume", 0.5, 0.0, 1.0

    def str_for_value(self, v):
        return "%.0f %%" % (v * 100)


class Track:
    def __init__(self, name):
        self.name, self.knob, self._hidden, self._live_ptr = name, Knob(), "secret", id(self)

    def shout(self, times):
        return self.name.upper() * times


class Song:
    tempo = 124.0
    steps = 0
    nothing = None
    endless = float("inf")

    def __init__(self):
        self.tracks = [Track("Kick"), Track("Bass")]

    def begin_undo_step(self):
        Song.steps += 1

    def end_undo_step(self):
        Song.steps += 100


SONG = Song()
framework, control = types.ModuleType("_Framework"), types.ModuleType("_Framework.ControlSurface")
control.ControlSurface = ControlSurface
live = types.ModuleType("Live")
APP = types.SimpleNamespace(get_major_version=lambda: 12, get_minor_version=lambda: 4, get_bugfix_version=lambda: 0, open_dialog_count=0, press_current_dialog_button=lambda n: setattr(APP, "open_dialog_count", 0))
live.Application = types.SimpleNamespace(get_application=lambda: APP)
sys.modules.update({"Live": live, "_Framework": framework, "_Framework.ControlSurface": control})

folder = tempfile.mkdtemp()
os.environ["LOCALAPPDATA"] = os.environ["HOME"] = folder
spec = importlib.util.spec_from_file_location("bridge", pathlib.Path(__file__).resolve().parent.parent / "bridge" / "__init__.py")
bridge = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bridge)
script = bridge.create_instance(None)
session = json.load(open(bridge.session_file()))

running = True


def tick():
    while running:
        script.update_display()


threading.Thread(target=tick, daemon=True).start()


class Client:
    def __init__(self, secret=session["secret"]):
        self.s = socket.create_connection(("127.0.0.1", session["port"]), 5)
        self.f = self.s.makefile("rb")
        self.s.sendall(secret.encode() + b"\n")

    def ask(self, **q):
        """The answer, or None when the script hung up (politely or not)."""
        try:
            self.s.sendall(json.dumps(q).encode() + b"\n")
            line = self.f.readline()
        except ConnectionError:
            return None
        return json.loads(line) if line else None


c = Client()
assert c.ask(op="get", path="song/tempo", id=7) == {"id": 7, "result": 124.0}
assert c.ask(op="get", path="song/tracks/1/name")["result"] == "Bass"
assert c.ask(op="list", path="song/tracks", fields=["name", "knob.value", "knob@text", "missing"])["result"][0] == {"name": "Kick", "knob.value": 0.5, "knob@text": "50 %", "missing": None}
assert c.ask(op="get", path="song", fields=["tracks[].name", "endless"])["result"] == {"tracks[].name": ["Kick", "Bass"], "endless": None}
ids = [t["@id"] for t in c.ask(op="list", path="song/tracks", fields=["@id"])["result"]]
assert len(set(ids)) == 2, "every object has a number of its own"
assert os.path.samefile(c.ask(op="hello")["result"]["library"], pathlib.Path(__file__).resolve().parents[2])
assert Song.steps == 0, "reading is not an undo step"
assert c.ask(op="set", path="song/tracks/0/knob", field="value", value=0.25)["result"] is True and SONG.tracks[0].knob.value == 0.25
assert c.ask(op="call", path="song/tracks/0", method="shout", args=[2])["result"] == "KICKKICK"
assert Song.steps == 202
r = c.ask(ops=[dict(op="set", path="song", field="tempo", value=100.0), dict(op="get", path="song/tracks/5")])
assert "operation 2 of 2" in r["error"] and "only 2" in r["error"], r
assert Song.steps == 303, "one undo step for the list, closed although it failed"

APP.open_dialog_count = 1
for change in (dict(op="set", path="song", field="tempo", value=90.0), dict(op="history", method="undo"), dict(ops=[dict(op="get", path="song/tempo"), dict(op="set", path="song", field="tempo", value=90.0)])):
    assert "dialog is open" in c.ask(**change)["error"], "nothing changes behind a dialog, Live can crash"
assert c.ask(op="get", path="song/tempo")["result"] == 100.0 and Song.steps == 303
assert "error" not in c.ask(op="call", path="app", method="press_current_dialog_button", args=[0]), "but it can be answered"
assert APP.open_dialog_count == 0
Song.steps = 303

for bad in (
    dict(op="get", path="song/__class__"), dict(op="get", path="song/tracks/0/_hidden"), dict(op="get", path="os/environ"), dict(op="get", path="song/nothing"),
    dict(op="get", path="song", fields=["__dict__"]), dict(op="get", path="song", fields=["tracks[].__class__"]), dict(op="get", path="song", fields=["_hidden@text"]),
    dict(op="call", path="song", method="__init__"), dict(op="set", path="song", field="__class__", value=1), dict(op="eval", code="1"), dict(op="_run"), dict(op="history", method="quit"), dict(op="convert", how="__init__"), dict(op="convert", how="audio_to_midi_clip", args=[], notes="_x"), {},
):
    assert "error" in c.ask(**bad), bad
c.s.sendall(b"this is not json\n")
assert "error" in json.loads(c.f.readline())
assert c.ask(op="get", path="song/tempo")["result"] == 100.0, "still there after all that"

assert Client("wrong").ask(op="get", path="song/tempo") is None, "no key, no answer"
assert Client("").ask(op="hello") is None
more = [Client() for _ in range(6)]
assert c.ask(op="hello")["result"]["live"] == "12.4.0", "too many visitors do not disturb the first"

running = False
script.disconnect()
assert not os.path.exists(bridge.session_file()), "the key is gone when Live closes"
print("bridge: all good")
