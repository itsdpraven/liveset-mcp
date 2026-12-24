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

VERSION = "0.4.0"
MAX_LINE = 32 * 1024 * 1024
MAX_CLIENTS = 4
TICK_BUDGET = 0.060  # seconds of Live's main thread one tick may use for follow-up requests
LINGER = 0.006  # how long to wait for the next request of a client that is mid-conversation
READS = ("hello", "get", "list", "dir", "manual", "notes", "text", "curve", "job")  # operations that change nothing


def session_file():
    if sys.platform == "win32":
        base = os.environ.get("LOCALAPPDATA") or os.path.expanduser("~\\AppData\\Local")
    else:
        base = os.path.expanduser("~/Library/Application Support")
    return os.path.join(base, "liveset-mcp", "session.json")


def create_instance(c_instance):
    return LivesetMCP(c_instance)


# Live's own little objects that a call may need as an argument: {"new": "Clip.WarpMarker", "with": {...}}
CONVERSIONS = (
    "audio_to_midi_clip", "create_drum_rack_from_audio_clip", "create_midi_track_from_drum_pad", "create_midi_track_with_simpler",
    "is_convertible_to_midi", "move_devices_on_track_to_new_drum_rack_pad", "sliced_simpler_to_drum_rack",
)
MAKES = ("Clip.WarpMarker", "Clip.MidiNoteSpecification", "Envelope.EnvelopeEvent")
NOTE_FIELDS = ("pitch", "start_time", "duration", "velocity", "mute", "probability", "velocity_deviation", "release_velocity")


class Refused(Exception):
    """A request that makes no sense; the message goes back to the client."""


class LivesetMCP(ControlSurface):
    _job = None  # something that takes longer than one moment, see _start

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
        if self._job is not None and self._job["timer"] is not None:
            self._finish("Live closed the set")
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
        changes = any(o.get("op") not in READS + ("history", "reload") for o in ops)
        # Live locks its window while a dialog is open, so that nobody changes the set behind it. A script still could,
        # and Live crashes when, for example, a track disappears that the export window shows. Only answering is fine.
        if any(o.get("op") not in READS and o.get("path") != "app" for o in ops):
            if getattr(Live.Application.get_application(), "open_dialog_count", 0):
                raise Refused("a dialog is open in Live. Finish or cancel it first; changing the set behind it can crash Live")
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
        live = "%d.%d.%d" % (a.get_major_version(), a.get_minor_version(), a.get_bugfix_version())
        return {"bridge": VERSION, "live": live, "library": os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))}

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

    def _op_manual(self, o):
        """What Live itself says about an object, or about the classes of a module: {name: [kind, text]}."""
        if "path" in o:
            return manual(type(self._at(o["path"])))
        x = Live
        for name in [n for n in o.get("of", "").split(".") if n]:
            x = getattr(x, public(name))
        if isinstance(x, type):
            return manual(x)
        return {n: ["class" if isinstance(getattr(x, n), type) else "module", ""] for n in dir(x) if not n.startswith("_")}

    def _op_reload(self, o):
        """Takes over a newer version of this file, as `liveset-mcp install` puts it beside Live. Saves restarting Live."""
        path = os.path.splitext(__file__)[0] + ".py"
        with open(path, encoding="utf-8") as f:
            code = compile(f.read(), path, "exec")
        # In this module's own place, so that Live also gets the new class when it opens the next set.
        exec(code, globals())
        self.__class__ = LivesetMCP
        return VERSION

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
        if o.get("whole"):
            return [{f: plain(getattr(n, f)) for f in ("note_id",) + NOTE_FIELDS} for n in found]
        return [[n.pitch, n.start_time, n.duration, n.velocity, bool(n.mute), n.probability] for n in found]

    def _op_change_notes(self, o):
        """notes = [{"note_id": 7, "velocity": 90.0, ...}, ...]: these notes change and stay the same notes."""
        c = self._at(o["path"])
        wanted = {n["note_id"]: n for n in o["notes"]}
        found = c.get_notes_by_id(tuple(wanted))
        for n in found:
            for f in NOTE_FIELDS:
                if f in wanted[n.note_id]:
                    setattr(n, f, wanted[n.note_id][f])
        c.apply_note_modifications(found)
        return len(found)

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
        """Automation inside a session clip for the knob at "knob": steps = [[start, length, value], ...]
        or points = [[beat, value], ...] with straight lines between them."""
        clip, knob = self._at(o["path"]), self._at(o["knob"])
        if o.get("clear", True):
            clip.clear_envelope(knob)
        return draw(clip, knob, o)

    def _op_draw(self, o):
        """Automation in the arrangement: lanes = [{"knob": path, "points": [[beat, value], ...]}, ...] for the beats
        from "from" to "to" of the track at "path".

        Live only lets scripts draw inside session clips. But a session clip that is copied into the arrangement
        brings its automation along, and that stays when the clip is deleted. The clips that were there are kept
        aside meanwhile and put back."""
        track, song = self._at(o["path"]), self.song()
        start, end = float(o["from"]), float(o["to"])
        slots = list(track.clip_slots)
        if track.is_foldable or not slots:
            raise Refused("only MIDI and audio tracks can hold clips")
        empty = next((s for s in slots if not s.has_clip), None)
        added = empty is None
        if added:
            song.create_scene(-1)
            empty = track.clip_slots[len(track.clip_slots) - 1]
        far = Far(self, [track], end)
        try:
            if track.has_midi_input:
                empty.create_clip(end - start)
            else:
                empty.create_audio_clip(o["silence"])
                empty.clip.warping = True
                empty.clip.looping = True
                empty.clip.loop_start = 0.0
                empty.clip.loop_end = end - start
            clip = empty.clip
            if abs(clip.length - (end - start)) > 0.001:
                raise Refused("Live made a clip of %s beats instead of %s" % (clip.length, end - start))
            for lane in o["lanes"]:
                draw(clip, self._at(lane["knob"]), {"points": [[p[0] - start, p[1]] for p in lane["points"]]})
            kept = [(far.keep(track, c), c.start_time) for c in list(track.arrangement_clips) if c.start_time < end and c.end_time > start]
            track.delete_clip(track.duplicate_clip_to_arrangement(clip, start))
            for c, at in kept:
                track.duplicate_clip_to_arrangement(c, at)
        finally:
            far.clean()
            if empty.has_clip:
                empty.delete_clip()
            if added:
                song.delete_scene(len(song.scenes) - 1)
        return True

    def _op_pieces(self, o):
        """Cuts, moves and copies in the arrangement: take = [[from, to, destination], ...] makes a copy of that part
        of the clip at "path" at each destination, on the track at "to" if given. With "move" the clip itself goes."""
        clip = self._at(o["path"])
        track = clip.canonical_parent
        target = self._at(o["to"]) if o.get("to") else track
        start, end = clip.start_time, clip.end_time
        far = Far(self, [track, target], max([t[2] + t[1] - t[0] for t in o["take"]] or [0.0]))
        try:
            parts = []
            for a, b, to in o["take"]:
                a, b = max(float(a), start), min(float(b), end)
                if b - a < 0.0001:
                    raise Refused("the clip goes from %s to %s; there is nothing of it between %s and %s" % (start, end, a, b))
                parts.append((far.keep(target, clip, a, b), float(to)))
            if o.get("move"):
                track.delete_clip(clip)
            return [plain(target.duplicate_clip_to_arrangement(c, to).start_time) for c, to in parts]
        finally:
            far.clean()

    def _op_gain(self, o):
        """Sets "gain" of an audio clip or a sample to the decibels Live shows."""
        x, low, high = self._at(o["path"]), 0.0, 1.0
        for _ in range(24):
            x.gain = (low + high) / 2
            text = x.gain_display_string
            text = text() if callable(text) else text
            try:
                now = float(text.split()[0].replace("\u2212", "-"))
            except ValueError:
                now = -1000.0  # Live writes -inf
            low, high = (x.gain, high) if now < o["db"] else (low, x.gain)
        text = x.gain_display_string
        return text() if callable(text) else text

    # --- things that take a while ------------------------------------------------------

    def _start(self, step, end, every):
        """Calls step() every few milliseconds until it returns False, then end()."""
        if self._job is not None and self._job["timer"] is not None:
            raise Refused("something else is still going on")
        self._job = {"end": end, "error": None, "result": None}

        def tick():
            try:
                if step() is False:
                    self._finish(None)
            except Exception as e:
                self._finish("%s: %s" % (type(e).__name__, e))

        self._job["timer"] = Live.Base.Timer(callback=tick, interval=every, repeat=True)
        self._job["timer"].start()

    def _finish(self, error):
        job = self._job
        job["timer"].stop()
        job["timer"] = None
        job["error"] = error
        try:
            job["result"] = job["end"]()
        except Exception as e:
            job["error"] = error or "%s: %s" % (type(e).__name__, e)

    def _op_job(self, o):
        """How far the last curve or ride is."""
        if self._job is None:
            raise Refused("nothing was started")
        if self._job["timer"] is not None:
            return {"running": True, "at": self.song().current_song_time}
        if self._job["error"]:
            raise Refused(self._job["error"])
        return {"running": False, "result": self._job["result"]}

    def _op_curve(self, o):
        """What knobs do in the arrangement: goes to every beat of "times" while Live is stopped and reads them.
        Live needs a moment to follow, so this is a job. Its result: [[value, text] of every knob] for every time."""
        song, knobs, times, out = self.song(), [self._at(k) for k in o["knobs"]], [float(t) for t in o["times"]], []
        if song.is_playing:
            raise Refused("Live is playing; stop it first")
        was, turn = song.current_song_time, [0]

        def step():
            i = turn[0]
            turn[0] += 1
            if i:
                out.append([[k.value, k.str_for_value(k.value)] for k in knobs])
            if i == len(times):
                return False
            song.current_song_time = times[i]

        def end():
            song.current_song_time = was
            return out

        self._start(step, end, 12)
        return True

    def _op_cues(self, o):
        """Adds and removes locators: add = [[beat, name], ...], remove = [beat, ...]. Live only does this at the play
        position and follows it with a delay, so this is a job. Between two lines of its grid Live takes the nearest
        line, where it may even delete the locator that is there. So the outcome is checked and, if wrong, undone."""
        song = self.song()
        if song.is_playing:
            raise Refused("Live is playing; stop it first")
        todo = [(float(b), None) for b in o.get("remove", [])] + [(float(b), n) for b, n in o.get("add", [])]
        was = song.current_song_time
        now = lambda: {round(c.time, 3): c.name for c in song.cue_points}

        def work():
            """Yields how many seconds to wait before it goes on."""
            for beat, name in todo:
                place, before = round(beat, 3), now()
                wanted = dict(before)
                if name is None:
                    wanted.pop(place, None)
                else:
                    wanted[place] = name
                for patience in (0.15, 0.6):
                    if set(now()) == set(wanted):
                        break
                    song.current_song_time = beat
                    yield patience
                    song.set_or_delete_cue()
                    yield 0.1
                    if set(now()) != set(wanted):
                        song.set_or_delete_cue()  # it hit another place; the same again takes that back
                        yield 0.1
                right = set(now()) == set(wanted)
                names = wanted if right else before
                for c in song.cue_points:
                    called = names.get(round(c.time, 3), c.name)
                    if c.name != called:
                        c.name = called
                if not right:
                    raise Refused("Live only takes locators on the lines of its grid, and beat %s is between two. Nothing was changed there" % beat)

        going, due = work(), [0.0]

        def step():
            if time.time() < due[0]:
                return True
            wait = next(going, None)
            if wait is None:
                return False
            due[0] = time.time() + wait

        def end():
            song.current_song_time = was

        self._start(step, end, 12)
        return True

    def _op_ride(self, o):
        """Records knob movements into the arrangement while it plays from "from" to "to": the way for the main track,
        returns and groups, which cannot hold clips. lanes as in draw. Nobody hears it."""
        song, start, end = self.song(), float(o["from"]), float(o["to"])
        lanes = [(self._at(l["knob"]), l["points"]) for l in o["lanes"]]
        if song.is_playing or song.record_mode:
            raise Refused("Live is playing or recording; stop it first")
        if all(k.automation_state == 0 for k, _ in lanes):
            # Without older automation Live would hold the first and the last value for the rest of the song, so
            # the ride starts a little earlier and ends a little later, with the knob where it was.
            early, late = max(0.0, start - 0.5), end + 0.5
            lanes = [(k, ([[early, k.value], [start, k.value]] if start > 0 else []) + p + [[end, k.value], [late, k.value]]) for k, p in lanes]
            start, end = early, late
        tracks = list(song.tracks)
        keep = [(song, f, getattr(song, f)) for f in ("loop", "punch_in", "punch_out", "metronome", "start_time", "current_song_time", "session_automation_record")]
        keep += [(t, "arm", t.arm) for t in tracks if t.can_be_armed] + [(t, "solo", t.solo) for t in tracks + list(song.return_tracks)]
        # Only a silent track is on solo: mutes and volumes would be recorded, solo is not.
        song.create_audio_track(-1)
        silent = song.tracks[len(song.tracks) - 1]
        for t in tracks + list(song.return_tracks):
            t.solo = False
            if t in tracks and t.can_be_armed:
                t.arm = False
        silent.solo = True
        for f, v in (("loop", False), ("punch_in", False), ("punch_out", False), ("metronome", False), ("start_time", start), ("current_song_time", start)):
            setattr(song, f, v)
        for knob, points in lanes:
            knob.value = at(points, start)
        state = {"playing": False, "turn": 0}
        jumps = {q[0] for _, points in lanes for p, q in zip(points, points[1:]) if p[0] == q[0]}

        def step():
            state["turn"] += 1
            if state["turn"] < 8:  # the new track and the solo need a moment
                return None
            if not state["playing"]:
                state["playing"] = True
                song.session_automation_record = True
                song.record_mode = True
                for knob, _ in lanes:
                    knob.begin_gesture()
                song.start_playing()
                # Only a change is recorded, so there has to be one at the very start.
                for knob, points in lanes:
                    v, bit = at(points, start), (knob.max - knob.min) * 0.001
                    knob.value = v - bit if v - bit >= knob.min else v + bit
                    knob.value = v
                return None
            now, called = song.current_song_time, time.time()
            if now >= end or (state["turn"] > 30 and not song.is_playing):
                return False
            # Live only calls about every 80 ms, so a jump that is due before the next call is waited for.
            soon = min(end, now + 0.09 * song.tempo / 60.0)
            for beat in [now] + sorted(j for j in jumps if now < j < soon):
                time.sleep(max(0.0, (beat - song.current_song_time) * 60.0 / song.tempo - (time.time() - called)))
                for knob, points in lanes:
                    v = at(points, beat)
                    if knob.value != v:
                        knob.value = v

        def finish():
            for knob, points in lanes:
                if state["playing"]:
                    knob.end_gesture()
            reached = song.current_song_time
            song.stop_playing()
            song.record_mode = False
            song.session_automation_record = False
            silent.solo = False
            song.delete_track(list(song.tracks).index(silent))
            for x, f, v in keep:
                if getattr(x, f) != v:
                    setattr(x, f, v)
            song.re_enable_automation()
            return {"recorded to": reached}

        self._start(step, finish, 2)
        return True

    def _op_convert(self, o):
        """Live's own conversions: sound into notes, a loop into a drum rack, a clip into a Simpler. Some finish later."""
        if o["how"] not in CONVERSIONS:
            raise Refused("cannot convert %r" % (o["how"],))
        args = [self._value(a) for a in o.get("args", [])]
        if "notes" in o:
            args.append(getattr(Live.Conversions.AudioToMidiType, public(o["notes"] + "_to_midi")))
        return plain(getattr(Live.Conversions, o["how"])(self.song(), *args))

    def _op_to_slot(self, o):
        """A copy of an arrangement clip in an empty slot. Live has no command for that, so the clip is made again."""
        clip, slot = self._at(o["path"]), self._at(o["to"])
        if slot.has_clip:
            raise Refused("that slot is not empty")
        if clip.is_midi_clip:
            slot.create_clip(max(clip.loop_end - clip.loop_start, 0.25))
            new, fields = slot.clip, ()
            spec = Live.Clip.MidiNoteSpecification
            new.add_new_notes(tuple(spec(**{f: getattr(n, f) for f in NOTE_FIELDS}) for n in clip.get_all_notes_extended()))
        else:
            slot.create_audio_clip(clip.file_path)
            new, fields = slot.clip, ("warping", "warp_mode", "gain", "pitch_coarse", "pitch_fine", "ram_mode")
        try:
            for f in fields + ("name", "color", "groove", "signature_numerator", "signature_denominator"):
                if getattr(clip, f, None) is not None:
                    setattr(new, f, getattr(clip, f))
            if not clip.is_midi_clip and clip.warping:
                same_warp(clip, new)
            new.looping = True  # only then do both pairs of places exist
            for a, b in (("loop_start", "loop_end"), ("start_marker", "end_marker")):
                pair = ((b, getattr(clip, b)), (a, getattr(clip, a)))
                for f, v in pair if pair[0][1] > getattr(new, a) else pair[::-1]:
                    setattr(new, f, v)
            new.looping = clip.looping
        except Exception:
            slot.delete_clip()
            raise
        return True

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
        if isinstance(v, dict) and v.get("new") in MAKES:
            module, kind = v["new"].split(".")
            return getattr(getattr(Live, module), kind)(**{public(k): self._value(q) for k, q in v.get("with", {}).items()})
        return v

    def _fields(self, x, names):
        """Field names as in pluck. "knob@text" gives a knob's value the way Live shows it, "@id" a number that is only its own."""
        def field(n):
            if n == "@id":
                return x._live_ptr
            if n.endswith("@text"):
                return shown(x if n == "@text" else pluck(x, n[:-5]))
            return plain(pluck(x, n))

        return {n: field(n) for n in names}


class Far:
    """A place behind the end of the arrangement where clips can wait or be cut without touching anything."""

    def __init__(self, script, tracks, end):
        ends = [c.end_time for t in tracks for c in t.arrangement_clips] + [end, script.song().last_event_time]
        self.at = (int(max(ends)) // 4 + 8) * 4.0
        self.mine = []

    def keep(self, track, clip, start=None, end=None):
        """A copy of a clip, or of the part between two beats. Whatever is put on top of a clip cuts it, so the ends
        are cut off with copies of the clip itself: that works for every kind of clip, looped or not."""
        first, last = clip.start_time, clip.end_time
        start, end, size = first if start is None else start, last if end is None else end, last - first
        at = (int(self.at + size) // 4 + 2) * 4.0
        self.at = at + 2 * size
        self.mine.append((track, at - size, self.at))
        copy = track.duplicate_clip_to_arrangement(clip, at)
        if end < last:
            track.delete_clip(track.duplicate_clip_to_arrangement(clip, at + end - first))
        if start > first:
            track.delete_clip(track.duplicate_clip_to_arrangement(clip, at + start - first - size))
            copy = next(c for c in track.arrangement_clips if abs(c.start_time - (at + start - first)) < 0.001)
        return copy

    def clean(self):
        for track, start, end in self.mine:
            for c in [c for c in track.arrangement_clips if start <= c.start_time < end]:
                track.delete_clip(c)


def at(points, beat):
    """The height of a line through [[beat, value], ...] at one beat. Two points at the same beat are a jump."""
    before = points[0]
    for p in points:
        if p[0] > beat:
            if p[0] == before[0] or beat < before[0]:
                return p[1]
            return before[1] + (p[1] - before[1]) * (beat - before[0]) / (p[0] - before[0])
        before = p
    return before[1]


def draw(clip, knob, o):
    if not o.get("steps") and not o.get("points"):
        return 0
    e = clip.automation_envelope(knob) or clip.create_automation_envelope(knob)
    if e is None:
        raise Refused("Live has no automation for this knob here")
    for start, length, value in o.get("steps", []):
        e.insert_step(float(start), float(length), float(value))
    points = o.get("points", [])
    if points:
        e.delete_events_in_range(-1.0, clip.length + 1.0)
    for beat, value in points:
        e.create_event(Live.Envelope.EnvelopeEvent(time=float(beat), value=float(value)))
    return len(o.get("steps", [])) + len(points)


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


def same_warp(clip, new):
    """Gives one audio clip the warp markers of another one with the same file."""
    want = [(m.sample_time, m.beat_time) for m in clip.warp_markers][:-1]  # the last one only holds the tempo of the end
    have = [(m.sample_time, m.beat_time) for m in new.warp_markers][:-1]
    near = lambda m, all: any(abs(m[0] - q[0]) < 1.0 and abs(m[1] - q[1]) < 0.0001 for q in all)
    if len(want) == len(have) and all(near(m, have) for m in want):
        return
    for m in reversed(have[1:]):
        new.remove_warp_marker(m[1])
    for sample, beat in want:
        if not near((sample, beat), have[:1]):
            new.add_warp_marker(Live.Clip.WarpMarker(sample_time=sample, beat_time=beat))


def shown(knob):
    if knob is None:
        return None
    if isinstance(knob, list):
        return [shown(k) for k in knob]
    return knob.str_for_value(knob.value)


def manual(kind):
    """Names, kinds and the text Live's makers wrote. "C++ signature" lines only repeat the first line."""
    out = {}
    for name in dir(kind):
        if name.startswith("_") or name.endswith("_listener"):
            continue
        member = getattr(kind, name)
        what = "value" if isinstance(member, property) else "class" if isinstance(member, type) else "method"
        if what == "value" and member.fset is not None:
            what = "value, can be set"
        text = (member.__doc__ or "").split("C++ signature")[0]
        out[name] = [what, "" if what == "class" else " ".join(text.split())]
    return out


def plain(v):
    """Live's values as something JSON can carry."""
    if v is None or isinstance(v, (bool, str)):
        return v
    if isinstance(v, int):
        return int(v)
    if isinstance(v, float):
        return round(v, 7) if v == v and abs(v) != float("inf") else None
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
