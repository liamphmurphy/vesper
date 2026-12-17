"""Speak the VesperReader transport over stdio using a seekable, anonymous recording."""
import os
import sys
import gi

gi.require_version("Gst", "1.0")
from gi.repository import Gst


def play(source, sink="autoaudiosink"):
    Gst.init(None)
    # Only accept the recording's MPEG-4 audio track. Never resolve a playlist or URI.
    pipeline = Gst.parse_launch(
        f"filesrc location=/proc/self/fd/{source} ! qtdemux name=m "
        f"m.audio_0 ! queue ! decodebin ! audioconvert ! audioresample ! {sink}"
    )
    bus = pipeline.get_bus()
    playing = False
    try:
        pipeline.set_state(Gst.State.PAUSED)
        if pipeline.get_state(8 * Gst.SECOND)[0] != Gst.StateChangeReturn.SUCCESS:
            raise RuntimeError("Audio unavailable")
        ok, duration = pipeline.query_duration(Gst.Format.TIME)
        if not ok or duration < Gst.MSECOND:
            raise RuntimeError("Missing audio duration")
        for line in sys.stdin.buffer:
            cmd = line.strip()
            if cmd.isdigit():
                target = min(int(cmd) * Gst.MSECOND, duration - 1)
                if not pipeline.seek_simple(Gst.Format.TIME, Gst.SeekFlags.FLUSH | Gst.SeekFlags.ACCURATE, target):
                    raise RuntimeError("Cannot seek")
                playing = True
            elif cmd in (b"resume", b"pause"):
                playing = cmd == b"resume"
            pipeline.set_state(Gst.State.PLAYING if playing else Gst.State.PAUSED)
            pipeline.get_state(2 * Gst.SECOND)
            if bus.pop_filtered(Gst.MessageType.ERROR | Gst.MessageType.EOS):
                playing = False
                pipeline.set_state(Gst.State.PAUSED)
                pipeline.seek_simple(Gst.Format.TIME, Gst.SeekFlags.FLUSH, 0)
            ok, position = pipeline.query_position(Gst.Format.TIME)
            print(max(0, position // Gst.MSECOND) if ok else 0, duration // Gst.MSECOND, int(playing), flush=True)
    finally:
        pipeline.set_state(Gst.State.NULL)


if __name__ == "__main__":
    size = int.from_bytes(sys.stdin.buffer.read(8), "big")
    with os.fdopen(os.memfd_create("meeting"), "wb") as audio:
        while size:
            chunk = sys.stdin.buffer.read(min(size, 65536))
            if not chunk:
                raise EOFError()
            audio.write(chunk)
            size -= len(chunk)
        audio.flush()
        play(audio.fileno())
