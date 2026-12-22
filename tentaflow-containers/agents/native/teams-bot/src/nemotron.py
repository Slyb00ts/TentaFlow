# ============ File: nemotron.py - Streaming MLX decoder for native meeting audio ============
import json
import struct
import sys

import numpy as np
from mlx_audio.stt import load


def serve():
    model = load(sys.argv[1])
    source = sys.stdin.buffer
    session = None
    print("ready", flush=True)
    while header := source.read(5):
        flags, size = struct.unpack("<BI", header)
        if size > 1_000_000 or size % 2:
            raise ValueError("Invalid PCM frame")
        pcm = source.read(size)
        if len(pcm) != size:
            raise EOFError("Incomplete PCM frame")
        if flags & 1:
            # Never carry a wake word across a speaker change or discarded audio.
            session = model.create_streaming_session(language="pl-PL", transcription_delay_ms=560)
            parts = []
        if session is None:
            raise ValueError("No current utterance")
        samples = np.frombuffer(pcm, dtype="<i2").astype(np.float32) / 32768
        for offset in range(0, len(samples), 1280):
            session.feed(samples[offset:offset + 1280])
            parts.extend(session.step(max_decode_tokens=64))
        if flags & 2:
            session.close()
            while not session.done:
                parts.extend(session.step(max_decode_tokens=64))
            print(json.dumps("".join(parts).strip()), flush=True)
            session = None
        else:
            print(len(parts), flush=True)


if __name__ == "__main__":
    serve()
