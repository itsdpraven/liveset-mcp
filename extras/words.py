"""Words with their times, for liveset-mcp's `analyze`. Everything stays on this computer.

  pip install faster-whisper
  liveset-mcp words python C:/path/to/words.py [MODEL]

MODEL is base.en if left out (small and quick, English); small, medium or large-v3 know more languages and hear better.
The first run downloads the model.
"""
import json
import sys
import wave

import numpy
from faster_whisper import WhisperModel

model = (sys.argv[1:-1] or ["base.en"])[0]
with wave.open(sys.argv[-1]) as w:  # one channel, 16 kHz, 16 bit
    sound = numpy.frombuffer(w.readframes(w.getnframes()), numpy.int16).astype(numpy.float32) / 32768
heard, _ = WhisperModel(model, device="cpu", compute_type="int8").transcribe(sound, word_timestamps=True, vad_filter=True)
json.dump([[w.word.strip(), round(w.start, 2), round(w.end, 2)] for s in heard for w in s.words], sys.stdout)
