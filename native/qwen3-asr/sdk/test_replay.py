"""Exercise the public C ABI with caller-supplied synthetic speech, never a microphone."""
import argparse
import ctypes as c
from array import array
from itertools import cycle
from pathlib import Path
import sys
import threading
import wave

from example import QwenLive


def samples(path):
    with wave.open(str(path), "rb") as wav:
        if (wav.getnchannels(), wav.getframerate(), wav.getsampwidth(), wav.getcomptype()) != (1, 16000, 2, "NONE"):
            raise ValueError("Expected mono PCM16 at 16 kHz")
        raw = array("h")
        raw.frombytes(wav.readframes(wav.getnframes()))
    if sys.byteorder != "little":
        raw.byteswap()
    return array("f", (v / 32768 for v in raw))


def expect(code, expected):
    if code != expected:
        raise AssertionError(f"Unexpected SDK status {code}, wanted {expected}")


def lifecycle(live, pcm):
    lib, h = live.lib, live.handle
    expect(lib.qwen_live_feed(h, None, 0), -2)
    expect(lib.qwen_live_finalize(h), -2)
    expect(lib.qwen_live_begin(h, b"invalid", None, 0), -1)
    expect(lib.qwen_live_begin(h, b"zh", None, 1), -1)
    live.begin()
    expect(lib.qwen_live_begin(h, b"zh", None, 0), -2)
    live.feed([])
    assert not live.snapshot()[1]
    expect(lib.qwen_live_feed(h, None, 1), -1)
    bad = (c.c_float * 1)(float("nan"))
    assert lib.qwen_live_feed(h, bad, 1) != 0
    assert not live.snapshot()[1]
    live.feed(pcm[:8959])
    assert live.snapshot()[1] == ""
    live.feed(pcm[8959:8960])
    live.feed(pcm[8960:32000])
    rev, text = live.snapshot()
    assert rev > 0 and text and "\ufffd" not in text and "\x00" not in text
    required = c.c_size_t()
    tiny = c.create_string_buffer(b"Z", 1)
    expect(lib.qwen_live_copy_text(h, tiny, 1, c.byref(required), None), -3)
    assert tiny.raw == b"Z" and required.value == len(text.encode()) + 1
    assert live.snapshot() == (rev, text)
    live.request_cancel()
    expect(lib.qwen_live_finalize(h), -5)
    live.reset()
    live.begin("auto", ["Qwen", "中文"])
    live.feed(pcm[:32000])
    assert live.finalize()
    expect(lib.qwen_live_feed(h, None, 0), -2)
    live.reset()
    live.begin()
    live.feed([0.0])
    assert live.finalize() == ""
    live.reset()
    live.begin()
    # 120 s of silent PCM fits. The next sample is rejected before decoding.
    zeros = (c.c_float * (120 * 16000))()
    expect(lib.qwen_live_feed(h, zeros, len(zeros)), 0)
    assert not live.snapshot()[1]
    assert lib.qwen_live_feed(h, zeros, 1) != 0
    live.reset()
    live.begin()
    # Block the owner in a real inference while another thread raises the flag.
    buf = (c.c_float * len(pcm)).from_buffer(pcm)
    worker = threading.Timer(0.005, live.request_cancel)
    worker.start()
    try:
        status = lib.qwen_live_feed(h, buf, len(pcm))
    finally:
        worker.join()
    expect(status, -5)
    live.reset()


def replay(live, pcm):
    live.begin()
    cursor, partials, changes, last_rev, previous = 0, 0, 0, -1, ""
    first = None
    for block in cycle((1, 319, 32, 8621, 413, 2, 971, 4281, 11203, 65)):
        end = min(cursor + block, len(pcm))
        live.feed(pcm[cursor:end])
        rev, text = live.snapshot()
        assert rev >= last_rev
        assert all(s not in text for s in ("\ufffd", "\x00", "<asr_text>", "<|im_"))
        if text != previous and text and end < len(pcm):
            if first is None:
                first = end / 16000
            partials += 1
            changes += int(bool(previous) and not text.startswith(previous))
        previous, last_rev, cursor = text, rev, end
        if end == len(pcm):
            break
    final = live.finalize()
    assert partials and final
    assert live.snapshot()[1] == final
    live.reset()
    return dict(first_audio_s=first, updates=partials, revisions=changes, final=final)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dll", type=Path)
    parser.add_argument("model", type=Path)
    parser.add_argument("wav", type=Path, help="5–15 seconds of clear Mandarin, speaking in the first second")
    parser.add_argument("--backend", choices=["auto", "cpu", "vulkan"], default="vulkan")
    args = parser.parse_args()
    pcm = samples(args.wav)
    if not 5 * 16000 <= len(pcm) <= 15 * 16000:
        parser.error("Provide 5 to 15 seconds of speech for this lifecycle test")
    with QwenLive(args.dll, args.model, args.backend) as live:
        lifecycle(live, pcm)
        a = replay(live, pcm)
        b = replay(live, pcm)
        assert a["final"] == b["final"]
        print("PASS", a)


if __name__ == "__main__":
    main()
