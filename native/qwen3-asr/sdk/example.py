"""Replay a user-specified 16 kHz mono PCM16 WAV through qwen_live.dll."""

import argparse
from array import array
import ctypes as c
from pathlib import Path
import sys
import time
import wave


class QwenLive:
    def __init__(self, dll, model, backend="auto"):
        self.lib = c.CDLL(str(Path(dll).resolve()))
        handle = c.c_void_p
        i32 = c.c_int32
        size = c.c_size_t
        signatures = {
            "abi_version": (c.c_uint32, []),
            "status_string": (c.c_char_p, [i32]),
            "create": (i32, [c.c_char_p, i32, c.POINTER(handle)]),
            "destroy": (None, [handle]),
            "begin": (i32, [handle, c.c_char_p, c.POINTER(c.c_char_p), size]),
            "feed": (i32, [handle, c.POINTER(c.c_float), size]),
            "copy_text": (i32, [handle, c.POINTER(c.c_char), size, c.POINTER(size), c.POINTER(i32)]),
            "finalize": (i32, [handle]),
            "request_cancel": (None, [handle]),
            "reset": (i32, [handle]),
        }
        for name, (restype, argtypes) in signatures.items():
            func = getattr(self.lib, "qwen_live_" + name)
            func.restype, func.argtypes = restype, argtypes
        if self.lib.qwen_live_abi_version() != 1:
            raise RuntimeError("Unsupported qwen_live ABI version")
        self.handle = handle()
        device = {"auto": 0, "cpu": 1, "vulkan": 2}[backend]
        self.check(self.lib.qwen_live_create(str(Path(model).resolve()).encode(), device, c.byref(self.handle)))

    def check(self, code):
        if code:
            message = self.lib.qwen_live_status_string(code).decode("utf-8", errors="replace")
            raise RuntimeError(f"qwen_live error {code}: {message}")

    def __enter__(self):
        return self

    def __exit__(self, *unused):
        self.close()

    def close(self):
        if self.handle:
            self.lib.qwen_live_destroy(self.handle)
            self.handle = c.c_void_p()

    def begin(self, language="zh", vocabulary=()):
        terms = (c.c_char_p * len(vocabulary))(*(term.encode() for term in vocabulary))
        self.check(self.lib.qwen_live_begin(self.handle, language.encode(), terms, len(terms)))

    def feed(self, samples):
        """Feed any sized iterable of finite mono floats at 16 kHz."""
        values = array("f", samples)
        if values:
            buf = (c.c_float * len(values)).from_buffer(values)
            self.check(self.lib.qwen_live_feed(self.handle, buf, len(values)))
        else:
            self.check(self.lib.qwen_live_feed(self.handle, None, 0))

    def snapshot(self):
        size, rev = c.c_size_t(), c.c_int32()
        self.check(self.lib.qwen_live_copy_text(self.handle, None, 0, c.byref(size), c.byref(rev)))
        buf = c.create_string_buffer(size.value)
        self.check(self.lib.qwen_live_copy_text(self.handle, buf, len(buf), c.byref(size), c.byref(rev)))
        return rev.value, buf.raw[:size.value - 1].decode("utf-8")

    def finalize(self):
        self.check(self.lib.qwen_live_finalize(self.handle))
        return self.snapshot()[1]

    def request_cancel(self):
        """May be called on another thread while feed/finalize is working; join before close/reset."""
        self.lib.qwen_live_request_cancel(self.handle)

    def reset(self):
        self.check(self.lib.qwen_live_reset(self.handle))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("dll")
    parser.add_argument("model")
    parser.add_argument("wav")
    parser.add_argument("--backend", choices=["auto", "cpu", "vulkan"], default="auto")
    parser.add_argument("--language", choices=["zh", "auto"], default="zh")
    parser.add_argument("--term", action="append", default=[], help="Optional vocabulary hint; repeat for more")
    parser.add_argument("--realtime", action="store_true", help="Deliver samples at the WAV playback rate")
    args = parser.parse_args()

    with wave.open(args.wav, "rb") as wav:
        if (wav.getnchannels(), wav.getframerate(), wav.getsampwidth(), wav.getcomptype()) != (1, 16000, 2, "NONE"):
            parser.error("WAV must contain uncompressed 16 kHz mono signed PCM16")
        with QwenLive(args.dll, args.model, args.backend) as live:
            live.begin(args.language, args.term)
            sent, previous, start = 0, "", time.monotonic()
            while data := wav.readframes(320):
                pcm = array("h")
                pcm.frombytes(data)
                if sys.byteorder != "little":
                    pcm.byteswap()
                sent += len(pcm)
                if args.realtime:
                    time.sleep(max(0, start + sent / 16000 - time.monotonic()))
                live.feed(sample / 32768.0 for sample in pcm)
                revision, text = live.snapshot()
                if text != previous:
                    print(f"{sent / 16000:7.2f}s  [{revision}]  {text}", flush=True)
                    previous = text
            print("final:", live.finalize())


if __name__ == "__main__":
    main()
