"""The part of liveset-mcp that runs inside Ableton Live.

Live only loads control surface scripts written in Python, so this file is a thin
bridge and everything clever happens in the Rust program that talks to it. It offers a
handful of generic operations on Live's own object model (read, set, call, notes,
automation, routing) as JSON lines over a socket.

Safety: the socket is bound to 127.0.0.1 on a random port, and every connection must
start with a secret that is created fresh each time Live starts and written to a file in
the user's own profile. There is no way to run arbitrary code through it, and it never
opens a connection to anywhere.

Everything runs on Live's main thread, from update_display (about ten times a second):
Live's objects must not be touched from other threads.
"""
import hmac
import json
import os
import select
import socket
import sys
import time

import Live
from _Framework.ControlSurface import ControlSurface

VERSION = "0.1.0"
MAX_LINE = 32 * 1024 * 1024
MAX_CLIENTS = 4
TICK_BUDGET = 0.060  # seconds of Live's main thread one tick may use for follow-up requests
LINGER = 0.006  # how long to wait for the next request of a client that is mid-conversation


def session_file():
    if sys.platform == "win32":
        base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~\\AppData\\Local")
    else:
        base = os.path.expanduser("~/Library/Application Support")
    return os.path.join(base, "liveset-mcp", "session.json")


def create_instance(c_instance):
    return LivesetMCP(c_instance)


class Refused(Exception):
    """A request that makes no sense; the message goes back to the client."""


class LivesetMCP(ControlSurface):
    def __init__(self, c_instance):
        super(LivesetMCP, self).__init__(c_instance)
        self._server = None
        self._clients = {}  # socket -> [bytes received so far, has shown the secret]
        self._secret = os.urandom(24).hex()
        try:
            self._listen()
            self.show_message("liveset-mcp is ready")
        except Exception as e:
            self.log_message("liveset-mcp could not start: %r" % (e,))

    # --- connection -----------------------------------------------------------------

    def _listen(self):
        s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
        s.bind(("127.0.0.1", 0))
        s.listen(MAX_CLIENTS)
        s.setblocking(False)
        self._server = s
        path = session_file()
        os.makedirs(os.path.dirname(path), exist_ok=True)
        fresh = path + ".new"
        # 0600: on macOS only this user may read the secret; on Windows the profile folder is private.
        fd = os.open(fresh, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "w") as f:
            json.dump({"port": s.getsockname()[1], "secret": self._secret, "version": VERSION, "pid": os.getpid()}, f)
        os.replace(fresh, path)

    def disconnect(self):
        for c in list(self._clients):
            self._drop(c)
        if self._server is not None:
            self._server.close()
            self._server = None
            try:
                with open(session_file()) as f:
                    mine = json.load(f).get("secret") == self._secret
                if mine:
                    os.remove(session_file())
            except (OSError, ValueError):
                pass
        super(LivesetMCP, self).disconnect()

    def _drop(self, client):
        self._clients.pop(client, None)
        try:
            client.close()
        except OSError:
            pass

    def update_display(self):
        super(LivesetMCP, self).update_display()
        if self._server is None:
            return
        try:
            self._serve()
        except Exception as e:
            self.log_message("liveset-mcp: %r" % (e,))

    def _serve(self):
        end, wait = time.time() + TICK_BUDGET, 0
        while True:
            ready = select.select([self._server] + list(self._clients), [], [], wait)[0]
            if not ready:
                return
            answered = False
            for s in ready:
                if s is self._server:
                    c, _ = s.accept()
                    if len(self._clients) >= MAX_CLIENTS:
                        c.close()
                    else:
                        c.setblocking(True)
                        c.settimeout(2.0)
                        self._clients[c] = [b"", False]
                        answered = True
                elif s in self._clients:
                    answered = self._read(s) or answered
            if time.time() > end:
                return
            wait = LINGER if answered else 0

    def _read(self, client):
        state = self._clients[client]
        try:
            data = client.recv(1 << 20)
        except OSError:
            data = b""
        if not data:
            self._drop(client)
            return False
        state[0] += data
        if len(state[0]) > MAX_LINE:
            self._drop(client)
            return False
        while b"\n" in state[0]:
            line, state[0] = state[0].split(b"\n", 1)
            if not state[1]:
                if not hmac.compare_digest(line.strip(), self._secret.encode()):
                    self._drop(client)
                    return False
                state[1] = True
                continue
            try:
                client.sendall(self._answer(line) + b"\n")
            except OSError:
                self._drop(client)
                return False
        return True

    def _answer(self, line):
        out = {}
        try:
            req = json.loads(line.decode("utf-8"))
            out["id"] = req.get("id")
            out["result"] = self._run(req)
        except Exception as e:
            out["error"] = str(e) if isinstance(e, Refused) else "%s: %s" % (type(e).__name__, e)
        return json.dumps(out, allow_nan=False, default=str).encode("utf-8")

    # --- operations -----------------------------------------------------------------

    def _run(self, req):
        """One request holds one operation or a list ("ops"). A list is one step in Live's undo history."""
        ops = req.get("ops")
        ops = [req] if ops is None else ops
        changes = any(o.get("op") not in ("hello", "get", "list", "dir", "notes", "text", "history") for o in ops)
        song = self.song()
        if changes:
            song.begin_undo_step()
        try:
            done = []
            for i, o in enumerate(ops):
                try:
                    done.append(self._op(o))
                except Exception as e:
                    if len(ops) == 1:
                        raise
                    raise Refused("operation %d of %d (%s %s) failed: %s" % (i + 1, len(ops), o.get("op"), o.get("path", ""), e))
        finally:
            if changes:
                song.end_undo_step()
        return done if req.get("ops") is not None else done[0]

    def _op(self, o):
        f = getattr(self, "_op_" + str(o.get("op")), None)
        if f is None:
            raise Refused("unknown operation %r" % (o.get("op"),))
        return f(o)

    def _op_hello(self, o):
        a = Live.Application.get_application()
        return {"bridge": VERSION, "live": "%d.%d.%d" % (a.get_major_version(), a.get_minor_version(), a.get_bugfix_version())}

    def _op_get(self, o):
        """path [+ fields]: a value, or several fields of one object."""
        x = self._at(o["path"])
        return self._fields(x, o["fields"]) if o.get("fields") else plain(x)

    def _op_list(self, o):
        """path of a list + fields: those fields for every item."""
        return [self._fields(x, o["fields"]) for x in self._at(o["path"])]

    def _op_dir(self, o):
        names = [n for n in dir(self._at(o["path"])) if not n.startswith("_")]
        return sorted(n for n in names if not n.endswith(("_listener", "_has_listener")))

    def _op_set(self, o):
        name = public(o["field"])
        setattr(self._at(o["path"]), name, self._value(o["value"]))
        return True

    def _op_call(self, o):
        f = getattr(self._at(o["path"]), public(o["method"]))
        return plain(f(*[self._value(a) for a in o.get("args", [])]))

    def _op_text(self, o):
        """What Live shows for a value of a knob, for example "-6.0 dB"."""
        p = self._at(o["path"])
        return [p.str_for_value(v) for v in o["values"]] if "values" in o else p.str_for_value(p.value)

    def _op_notes(self, o):
        c = self._at(o["path"])
        found = c.get_notes_extended(o.get("from_pitch", 0), o.get("pitch_span", 128), o.get("from_time", 0.0), o.get("time_span", max(c.length, c.end_marker, c.loop_end) + 1.0))
        return [[n.pitch, n.start_time, n.duration, n.velocity, bool(n.mute), n.probability] for n in found]

    def _op_add_notes(self, o):
        """notes = [[pitch, start, duration, velocity, muted, probability], ...]; the last two may be left out."""
        make, spec = [], Live.Clip.MidiNoteSpecification
        for n in o["notes"]:
            make.append(spec(pitch=int(n[0]), start_time=float(n[1]), duration=float(n[2]), velocity=float(n[3]), mute=bool(n[4]) if len(n) > 4 else False, probability=float(n[5]) if len(n) > 5 else 1.0))
        self._at(o["path"]).add_new_notes(tuple(make))
        return len(make)

    def _op_remove_notes(self, o):
        self._at(o["path"]).remove_notes_extended(o.get("from_pitch", 0), o.get("pitch_span", 128), o.get("from_time", 0.0), o.get("time_span", 1000000.0))
        return True

    def _op_route(self, o):
        """field = input_routing_type and friends, name = the text Live shows in that menu.
        nth picks among tracks that share a name (0 = the first)."""
        x, field = self._at(o["path"]), public(o["field"])
        options = list(getattr(x, "available_%ss" % field))
        same = [r for r in options if r.display_name == o["name"]]
        if len(same) > o.get("nth", 0):
            setattr(x, field, same[o.get("nth", 0)])
            return True
        raise Refused("%r is not one of: %s" % (o["name"], ", ".join(r.display_name for r in options)))

    def _op_envelope(self, o):
        """Automation inside a session clip: steps = [[start, length, value], ...] for the knob at "knob"."""
        clip, knob = self._at(o["path"]), self._at(o["knob"])
        if o.get("clear", True):
            clip.clear_envelope(knob)
        if not o["steps"]:
            return 0
        e = clip.automation_envelope(knob) or clip.create_automation_envelope(knob)
        if e is None:
            raise Refused("Live has no clip automation for this knob here (it only works in session clips)")
        for start, length, value in o["steps"]:
            e.insert_step(float(start), float(length), float(value))
        return len(o["steps"])

    def _op_history(self, o):
        """undo or redo; not a step in the undo history itself."""
        if o["method"] not in ("undo", "redo"):
            raise Refused("history knows undo and redo")
        getattr(self.song(), o["method"])()
        return True

    # --- finding and showing Live's objects --------------------------------------------

    def _at(self, path):
        """song/tracks/3/devices/0 or app/...: attributes and list positions, joined by slashes."""
        parts = str(path).split("/")
        if parts[0] == "song":
            x = self.song()
        elif parts[0] == "app":
            x = Live.Application.get_application()
        else:
            raise Refused("a path starts with song or app, not %r" % parts[0])
        for p in parts[1:]:
            if p.isdigit():
                i = int(p)
                if i >= len(x):
                    raise Refused("%s: there is no number %d, only %d" % (path, i, len(x)))
                x = x[i]
            else:
                x = getattr(x, public(p))
        if x is None:
            raise Refused("%s is empty" % path)
        return x

    def _value(self, v):
        if isinstance(v, dict) and "path" in v:
            return self._at(v["path"])
        if isinstance(v, dict) and "tuple" in v:
            return tuple(self._value(q) for q in v["tuple"])
        return v

    def _fields(self, x, names):
        """Field names as in pluck. "knob@text" gives a knob's value the way Live shows it."""
        return {n: shown(pluck(x, n[:-5]) if n != "@text" else x) if n.endswith("@text") else plain(pluck(x, n)) for n in names}


def public(name):
    if not isinstance(name, str) or not name or name.startswith("_") or not name.replace("_", "a").isalnum():
        raise Refused("%r is not a name that can be used" % (name,))
    return name


def pluck(x, name):
    """a.b goes down one object, a[].b gives b of every item of a. Something this object does not have is None."""
    head, _, rest = name.partition(".")
    every = head.endswith("[]")
    try:
        x = getattr(x, public(head[:-2] if every else head))
    except (AttributeError, RuntimeError):
        return None
    if every:
        return [pluck(q, rest) if rest else q for q in x]
    return pluck(x, rest) if rest and x is not None else x


def shown(knob):
    if knob is None:
        return None
    if isinstance(knob, list):
        return [shown(k) for k in knob]
    return knob.str_for_value(knob.value)


def plain(v):
    """Live's values as something JSON can carry."""
    if v is None or isinstance(v, (bool, str)):
        return v
    if isinstance(v, int):
        return int(v)
    if isinstance(v, float):
        return v if v == v and abs(v) != float("inf") else None
    if isinstance(v, dict):
        return {str(k): plain(q) for k, q in v.items()}
    if hasattr(v, "__iter__"):
        return [plain(q) for q in v]
    if hasattr(v, "display_name"):
        return v.display_name
    out = {"object": type(v).__name__}
    name = getattr(v, "name", None)
    if isinstance(name, str):
        out["name"] = name
    return out
