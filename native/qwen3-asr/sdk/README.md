# Qwen Live C SDK

`qwen_live.dll` exposes local, streaming recognition with the standard Qwen3-ASR 0.6B GGUF. The DLL statically links the patched transcribe.cpp and ggml libraries. A caller supplies the model path and the PCM samples. No Hex instance, microphone, Python package, or network service is needed by the DLL.

## Build on Windows x64

Use an x64 MSVC developer shell, CMake 3.21 or later, Ninja, and a **Release, static /MT transcribe.cpp stage with the 0.6B streaming patch**. The stage contains `include/transcribe.h`, `lib/transcribe-link.json` and the archives named in that manifest. Set `VULKAN_SDK` to a Vulkan SDK containing `Lib/vulkan-1.lib` when using the supplied Vulkan stage. A normal release built from upstream 0.6.0 does not implement these stream hooks.

```powershell
$stage = (Resolve-Path .\stage).Path
cmake -S .\native\qwen3-asr\sdk -B .\sdk-build -G Ninja -DCMAKE_BUILD_TYPE=Release "-DTRANSCRIBE_STAGE=$stage"
cmake --build .\sdk-build --parallel 1
cmake --install .\sdk-build --prefix .\sdk-install
```

The install tree contains `bin/qwen_live.dll`, the C header in `include/`, the x64 import library in `lib/`, and this example in `share/qwen_live/`. Applications using C/C++ include `qwen_live.h` and link the import library. Other languages can call the named exports using the Windows x64 C ABI. A Vulkan-linked DLL requires an x64 Vulkan loader (`vulkan-1.dll`, normally provided by a graphics driver) even for CPU inference. Environments without that loader need a CPU-only static transcribe stage and a build of this wrapper against that stage. The model file is supplied separately.

## Use

1. Check `qwen_live_abi_version() == 1`. Call `qwen_live_create(model_path_utf8, backend, &handle)` once. Backend constants are `QWEN_LIVE_AUTO`, `QWEN_LIVE_CPU` and `QWEN_LIVE_VULKAN`. Auto uses the native device-selection policy and may select CPU. Handle creation verifies the loaded architecture, variant, sample rate and streaming capability. Loading a model and allocating the session can take time.
2. Call `qwen_live_begin(handle, "zh", terms, count)`. Use `"auto"` or NULL for language detection. Terms are optional nonempty UTF-8 vocabulary hints. Pass NULL and 0 for no hints. Both language and vocabulary apply to the same recording, including its final recognition.
3. Feed finite 16 kHz mono float32 samples, normally in [-1, 1], in any block sizes. Counts are **samples**, not bytes. A zero-sample feed is accepted. A work-producing feed runs inference synchronously on the caller's thread. For a live UI, feed on a worker and send copied text to the UI; preserve audio order. The native preview stream retains at most 120 seconds (1,920,000 samples), and the model context also limits input. Overlong recordings require separate application-level handling.
4. Call `qwen_live_copy_text(handle, NULL, 0, &required, &revision)` and allocate `required` bytes, **including the terminating NUL**. Call it again with the destination buffer. The revision pointer is optional. When capacity is insufficient, the call returns `QWEN_LIVE_BUFFER_TOO_SMALL`, reports the required size and leaves the buffer untouched. Replace the displayed string as a whole. Revisions can advance without any visible change, and early snapshots may be empty.
5. Call `qwen_live_finalize(handle)`, then copy the full result via the same snapshot API. Finalization passes the accumulated audio through the native complete-recording decode and may revise any earlier word. A successful empty transcript is valid. The SDK does not apply Hex's silence filters, vocabulary management, UI, automatic chunking or text post-processing.
6. Call `qwen_live_reset(handle)` before starting another recording on the same handle. Reset also abandons an active capture or recovers after a terminal stream error. Call `qwen_live_destroy(handle)` exactly once after all users of the handle have stopped. The handle owns its model and session. The caller owns its PCM, strings and snapshot buffers.

All operations on one handle must be serialized except `qwen_live_request_cancel(handle)`. A control thread can request cancellation while the worker is generating. The flag is checked at native cancellation points. An in-flight GPU dispatch may finish first, and a request racing successful completion can arrive too late. On cancellation the worker sees `QWEN_LIVE_CANCELLED`; join outstanding callers, then reset before reuse. Never reset or destroy while a call or a cancellation request is running. Cancellation during model loading is unavailable because the handle is returned only after loading succeeds.

Check every status-bearing call. Zero means success, a negative value is one of the constants in the header, and a positive value is a native transcribe status. `qwen_live_status_string` returns a borrowed explanation. Failed finalization is reported as an error, without labeling a partial as final. Invalid argument and buffer sizing errors can be corrected by the caller. Reset is the recovery path for a failed stream. All native handles, C++ objects and memory allocations remain inside the DLL.

## File replay with Python

Use a 64-bit Python 3.8+ interpreter and a 16 kHz mono uncompressed signed PCM16 WAV. The example uses `ctypes` and `wave` from the standard library. It can replay as fast as inference permits or pace the blocks to wall-clock time.

```powershell
python .\sdk-install\share\qwen_live\example.py .\sdk-install\bin\qwen_live.dll .\models\Qwen3-ASR-0.6B-Q8_0.gguf .\fixtures\zh.wav --backend vulkan --language zh --term 火星 --realtime
```

The printed timestamps show input-audio positions. Measure elapsed time separately for latency. For Python integration, import `QwenLive` from the example, call `begin`, `feed`, `snapshot`, and `finalize`, and use the context manager to close the handle.

Run `test_replay.py` with the same three paths and `--backend vulkan` or `--backend cpu`. Use 5 to 15 seconds of clear Chinese speech starting in the first second. The test covers short buffers, irregular PCM sizes, incomplete frames, nonfinite samples, language and vocabulary hints, the two-minute stream limit, cancellation during inference, reset, and consecutive sessions.
