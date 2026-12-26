# Qwen3-ASR 0.6B live text

This branch pairs the Hex 3.9.1 Windows capture path with a patch for the pinned
[transcribe.cpp revision](https://github.com/anomalyco/transcribe.cpp/commit/e5570b1e4584eacfb075d245366dc22a940e0f6e).
Apply `streaming.patch` in that project. The Rust bindings stay at 0.6.0. A
normal build against the unmodified engine still treats Qwen as offline.
The model, user settings and recordings are excluded from this repository.

## Use the recognizer without Hex

The patch keeps stream begin, feed, finish and reset in
`src/arch/qwen3_asr/stream.cpp`. The stream adapter and the ordinary run
hook share the internal model decoder. The adapter never calls the public
run API while an active stream owns the session.

For another application, stop after the native install step below and
build the [standalone Windows C library](sdk/README.md). It includes a
Python example and a replay test. The application owns audio capture,
threading, the choice of model file, and how each caption replaces the last.

## How the preview works

- Only the standard 0.6B variant, with a 16 kHz frontend and a compatible
  tokenizer, advertises streaming. Hex checks the installed native manifest,
  model capabilities and an actual device probe before enabling live output.
  The default CPU path remains offline. The 1.7B entry is unchanged.
- Each session accepts arbitrary blocks of mono float PCM. Live text stays
  tentative until the recording ends. After the first two preview rounds,
  the decoder rolls back five tokens, trims incomplete UTF-8 at the boundary
  and continues from the earlier text. The language envelope and special
  tokens stay out of the transcript. The full-attention encoder recomputes
  the audio prefix on each pass with fresh decoder KV.
- Faster live text sends 40 ms blocks. The first hypothesis needs 560 ms of
  audio and sufficient activity. Subsequent attempts start at a 320 ms
  interval and back off with inference cost. With Faster live text off,
  Hex groups input into one-second blocks. A slow preview consumes the
  latest accumulated audio. It stops after an 8 s queue overrun or 120 s of
  stream input, or earlier if the context limit is reached.
- Native finalize decodes the whole recording. On Windows the hotkey path
  cancels the preview and uses the original trimmed recording, vocabulary
  and OCR context for an independent final decode. The live text plate
  keeps the latest words visible when a tentative line overflows.

## Build on Windows x64

Start in the Hex repository root in a Visual Studio x64 developer PowerShell.
Use a fresh sibling directory for the backend. Install Git, a recent Rust
MSVC toolchain, Ninja, CMake and the Vulkan SDK with glslc and SPIRV-Headers.
The optional native tests also use uv. Run the steps below in one shell.

```powershell
$hexRoot = (Get-Location).Path
$base = 'e5570b1e4584eacfb075d245366dc22a940e0f6e'
$patch = (Resolve-Path 'native/qwen3-asr/streaming.patch').Path
$native = Join-Path (Split-Path $hexRoot) 'transcribe-qwen-live'
if (Test-Path $native) { throw 'Use a new backend source directory.' }
git clone https://github.com/anomalyco/transcribe.cpp.git $native
if ($LASTEXITCODE) { throw 'Clone failed' }
git -C $native switch --detach $base
if ($LASTEXITCODE) { throw 'Missing pinned revision' }
git -C $native apply --check $patch
if ($LASTEXITCODE) { throw 'Native patch does not match' }
git -C $native apply $patch
if ($LASTEXITCODE) { throw 'Could not apply native patch' }

$id = (Get-FileHash $patch -Algorithm SHA256).Hash.Substring(0,12)
$env:TRANSCRIBE_DIR = Join-Path $native "stage-$id"
$env:CMAKE_PREFIX_PATH = "$env:VULKAN_SDK;$env:CMAKE_PREFIX_PATH"
$env:LIB = "$env:VULKAN_SDK\Lib;$env:LIB"
$build = Join-Path $native 'build'
$flags = @(
    '-G', 'Ninja', '-DCMAKE_BUILD_TYPE=Release',
    '-DCMAKE_C_FLAGS=/DWIN32 /D_WINDOWS /utf-8',
    '-DCMAKE_CXX_FLAGS=/DWIN32 /D_WINDOWS /EHsc /utf-8',
    '-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded',
    '-DTRANSCRIBE_INSTALL=ON', '-DTRANSCRIBE_BUILD_SHARED=OFF',
    '-DTRANSCRIBE_BUILD_TESTS=ON', '-DTRANSCRIBE_BUILD_EXAMPLES=ON',
    '-DTRANSCRIBE_VULKAN=ON', '-DTRANSCRIBE_USE_OPENMP=OFF',
    '-DGGML_NATIVE=OFF', '-DGGML_VULKAN_SHADER_TYPES=f32,f16,q8_0,q5_0',
    '-DGGML_VULKAN_MUL_MAT_ID=OFF',
    "-DVulkan_GLSLC_EXECUTABLE=$env:VULKAN_SDK/Bin/glslc.exe",
    "-DCMAKE_INSTALL_PREFIX=$env:TRANSCRIBE_DIR"
)
cmake -S $native -B $build @flags
if ($LASTEXITCODE) { throw 'Configuration failed' }
cmake --build $build --parallel 3
if ($LASTEXITCODE) { throw 'Native build failed' }
cmake --build $build --target transcribe_qwen3_stream_replay --parallel 3
if ($LASTEXITCODE) { throw 'Replay build failed' }
ctest --test-dir $build --output-on-failure -j 1
if ($LASTEXITCODE) { throw 'Native tests failed' }
cmake --install $build
if ($LASTEXITCODE) { throw 'Install failed' }
$manifest = Get-Content "$env:TRANSCRIBE_DIR/lib/transcribe-link.json" -Raw | ConvertFrom-Json
if (!$manifest.qwen3_asr_06b_streaming) { throw 'Missing stream capability' }

$env:HEX_LOCAL_BUILD = '1'
cargo build --release --locked --bin hex -j 3
if ($LASTEXITCODE) { throw 'Hex build failed' }
```

Keep a distinct install prefix for each revision of the patch. The Rust sys
crate embeds the static library and may keep a cached copy when the library
changes in place. The initial 560 ms probe also guards against an old library.

## File-only smoke test

Provide an authorized 16 kHz mono WAV with at least four seconds of speech
and a cache containing `Qwen3-ASR-0.6B-Q8_0.gguf` and
`silero-vad-v6.2-F32.gguf` with their verification receipts. The helper
copies them to an isolated local profile and validates the model digests.
Use the following example with your own WAV path.

```powershell
$wav = (Resolve-Path .\speech.wav).Path
$exe = (Resolve-Path .\target\release\hex.exe).Path
$cache = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'hex/models'
$model = Join-Path $cache 'Qwen3-ASR-0.6B-Q8_0.gguf'
& "$build/bin/transcribe_qwen3_stream_replay.exe" $model $wav vulkan checks
if ($LASTEXITCODE) { throw 'Native stream check failed' }
$run = @('-NoProfile','-File',"$hexRoot/scripts/qwen-preview.ps1",
         '-Exe',$exe,'-Root',"$hexRoot/target/qwen-profile",'-Wav',$wav,'-Cache',$cache)
powershell.exe @run -Mode Replay
powershell.exe @run -Mode Cpu
```

`Replay` runs the actual Windows capture, live-text publication, clearing
and finish code on the supplied samples. Each `partial` replaces the entire
tentative line. Check `before_release`, `streaming_available`,
`backend.kind`, and `final_matches_offline`. The command performs an
extra offline comparison after measuring release latency. Interactive
dictation does not run that comparison. For an interactive developer session
use `powershell.exe @run -Mode App` with other Hex instances closed. Enable
dictation, Live text and Faster live text in this separate profile.

## Validation of the R2 implementation

On Windows with an RTX 4060 Ti, Vulkan, Q8_0 and forced Chinese, eight
locally synthesized Mandarin and mixed Mandarin/English clips (5, 15, 30
and 60 seconds) all produced text before release. The first visible update
averaged 640 ms from the start of audio. The median interval between content
changes was 420 ms. All eight final texts matched the unmodified native
offline decoder exactly. These are playback measurements after warm-up,
excluding microphone startup, screen painting and paste latency. Pure
silence and two synthetic noise clips produced no text through Hex.

The native suite passed 76 tests with two skips. CPU and Vulkan lifecycle
checks cover irregular feed boundaries, cancellation during decoding,
failure recovery, repeat captures, language and vocabulary options, and
input/context limits. The targeted Hex suite passed 264 tests, with the
ignored real-model replay run separately. The full Rust suite was not run.
