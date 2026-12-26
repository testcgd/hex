# Run in a fresh PowerShell process. No machine- or user-wide environment changes.
[CmdletBinding()]
param(
    [ValidateSet('Replay','App','Setup','Cpu','Offline')][string]$Mode = 'Replay',
    [string]$Wav,
    [string]$Exe,
    [string]$Root,
    [switch]$NoGamePause,
    [string]$GameExecutables,
    [switch]$StandardArgmax,
    [string]$Cache = (Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'hex\models')
)
$ErrorActionPreference = 'Stop'
# Use this host's built-in cmdlets even if cmd.exe inherited a different
# PowerShell edition's module path.
$env:PSModulePath = (Join-Path $PSHOME 'Modules') + [IO.Path]::PathSeparator + $env:PSModulePath
# Windows PowerShell 5.1 sets PSScriptRoot after parameter defaults are bound.
if (!$Wav) { $Wav = Join-Path $PSScriptRoot 'fixtures\zh-05s.wav' }
if (!$Exe) { $Exe = Join-Path $PSScriptRoot 'bin\hex.exe' }
if (!$Root) { $Root = Join-Path $PSScriptRoot 'profile' }
$Root = [IO.Path]::GetFullPath($Root)
$Cache = [IO.Path]::GetFullPath($Cache)
$Exe = [IO.Path]::GetFullPath($Exe)
if ($Mode -eq 'Cpu') { $Root = Join-Path $Root 'cpu' }
$Support = Join-Path $Root 'support'
$ModelDir = Join-Path $Support 'models'
if ($ModelDir -eq $Cache -or [IO.Path]::GetFullPath($Support) -eq (Join-Path $env:APPDATA 'hex')) {
    throw 'Use a separate development profile.'
}
$env:USERPROFILE = Join-Path $Root 'home'
$env:HOME = $env:USERPROFILE
$env:LOCALAPPDATA = Join-Path $Root 'home\AppData\Local'
$env:APPDATA = Join-Path $Root 'home\AppData\Roaming'
$env:TEMP = Join-Path $Root 'temp'
$env:TMP = $env:TEMP
$env:HF_HOME = Join-Path $Root 'hf'
$env:HF_HUB_CACHE = Join-Path $env:HF_HOME 'hub'
$env:XDG_CONFIG_HOME = Join-Path $Root 'config'
$env:XDG_DATA_HOME = Join-Path $Root 'data'
$env:XDG_STATE_HOME = Join-Path $Root 'state'
$env:XDG_CACHE_HOME = Join-Path $Root 'cache'
Get-ChildItem Env: | Where-Object Name -Match '^HEX_' | ForEach-Object {
    [Environment]::SetEnvironmentVariable($_.Name, $null, 'Process')
}
$env:HEX_APPLICATION_SUPPORT_DIR = $Support
$env:HEX_DISABLE_UPDATES = '1'
$env:HEX_NO_AUDIO = '1'
if (!$StandardArgmax) {
    $env:GGML_VK_QWEN_WIDE_ARGMAX = '1'
} else {
    $env:GGML_VK_QWEN_WIDE_ARGMAX = '0'
}
if ($Mode -eq 'App') {
    $env:HEX_QWEN_GAME_PAUSE = if ($NoGamePause) { '0' } else { '1' }
    if ($PSBoundParameters.ContainsKey('GameExecutables')) {
        $env:HEX_QWEN_GAME_EXES = if ($GameExecutables) { $GameExecutables } else { ';' }
    }
}
$paths = @($Support,$ModelDir,$env:LOCALAPPDATA,$env:APPDATA,$env:TEMP,$env:HF_HUB_CACHE)
New-Item -ItemType Directory -Path $paths -Force | Out-Null
foreach ($name in 'Qwen3-ASR-0.6B-Q8_0.gguf','silero-vad-v6.2-F32.gguf') {
    $src = Join-Path $Cache $name
    $dest = Join-Path $ModelDir $name
    if (!(Test-Path -LiteralPath $dest)) {
        if (!(Test-Path -LiteralPath $src -PathType Leaf)) { throw "Missing cached model $name" }
        Copy-Item -LiteralPath $src -Destination $dest -ErrorAction Stop
    }
    $expected = if ($name.StartsWith('Qwen')) {
        'f081b2d5e23bd669d92cc331d722a8a0681943b8e6f34b48996fd5c319b5acd8'
    } else {
        '0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6'
    }
    $hash = [System.Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($dest)
    try {
        $digest = [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '')
    } finally {
        $stream.Dispose()
        $hash.Dispose()
    }
    if ($digest -ne $expected) { throw "The isolated $name does not match the catalog." }
    # The file CLI checks the existing receipt against model size, hash and
    # last-write time. Keep the two catalog receipts with the verified copies.
    if (!(Test-Path -LiteralPath "$dest.verified.json") -and
         (Test-Path -LiteralPath "$src.verified.json" -PathType Leaf)) {
        Copy-Item -LiteralPath "$src.verified.json" -Destination "$dest.verified.json"
    }
}
$settings = Join-Path $Support 'settings.json'
if (!(Test-Path -LiteralPath $settings)) {
    $device = if ($Mode -eq 'Cpu') { 'cpu' } else { 'auto' }
    $config = [ordered]@{
        transcription = @{model='qwen3_asr06_b'; language='zh'}
        transcription_device = $device
        labs = @{live_text=$true; faster_live_text=$true}
        enable_on_launch = $false
        sound_effects = $false
    }
    [IO.File]::WriteAllText($settings, ($config | ConvertTo-Json -Depth 5), [Text.UTF8Encoding]::new($false))
}
if ($Mode -eq 'Setup') { return }
if (!(Test-Path -LiteralPath $Exe -PathType Leaf)) { throw 'Missing preview executable.' }
if ($Mode -eq 'App') {
    # Interactive only on explicit user launch. Never stop an existing Hex.
    if (Get-Process -Name hex -ErrorAction SilentlyContinue) {
        throw 'Please quit the other Hex from its tray before opening this interactive preview.'
    }
    Start-Process -FilePath $Exe -ArgumentList 'app' -WorkingDirectory $Root
    return
}
$Wav = (Resolve-Path -LiteralPath $Wav).Path
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
if ($Mode -eq 'Offline') {
    & $Exe transcribe $Wav --model qwen3_asr06_b --language zh --json | ForEach-Object { $_ }
} else {
    & $Exe stream-bench $Wav --model qwen3_asr06_b --language zh --speed 1 | ForEach-Object { $_ }
}
exit $LASTEXITCODE
