# get-ffmpeg.ps1 - Downloads the FFmpeg the Windows host encodes with.
#
#   .\tools\package-windows\get-ffmpeg.ps1 -Target x86_64-pc-windows-msvc
#
# Fetches the LGPL shared build of FFmpeg 8.1 from BtbN/FFmpeg-Builds (the
# build FFmpeg's own download page links for Windows) and unpacks it into
# target\ffmpeg\<target>. It then prints FFMPEG_DIR. In GitHub Actions it
# also sets FFMPEG_DIR for the next steps and puts the DLLs on PATH, so tests
# can load them.
#
# The LGPL build has no GPL parts (no x264 or x265). The host encodes with the
# GPU encoders it carries: NVENC, AMF, Quick Sync and Media Foundation.
Param(
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$Release = "latest",
    [string]$Series = "8.1"
)

$ErrorActionPreference = "Stop"

switch ($Target) {
    "x86_64-pc-windows-msvc" { $Platform = "win64" }
    "aarch64-pc-windows-msvc" { $Platform = "winarm64" }
    default { Write-Error "Unsupported target $Target"; exit 1 }
}

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$WorkspaceRoot = Resolve-Path "$ScriptDir\..\.."
$Name = "ffmpeg-n$Series-latest-$Platform-lgpl-shared-$Series"
$Url = "https://github.com/BtbN/FFmpeg-Builds/releases/download/$Release/$Name.zip"
$Root = "$WorkspaceRoot\target\ffmpeg\$Target"
$Dir = "$Root\$Name"

if (-not (Test-Path "$Dir\lib\avcodec.lib")) {
    New-Item -ItemType Directory -Force -Path $Root | Out-Null
    $Zip = "$Root\$Name.zip"
    Write-Host "==> Downloading $Url"
    Invoke-WebRequest -Uri $Url -OutFile $Zip -UseBasicParsing
    Expand-Archive -Path $Zip -DestinationPath $Root -Force
    Remove-Item $Zip
}
foreach ($File in @("lib\avcodec.lib", "lib\avutil.lib", "lib\swscale.lib", "include\libavcodec\avcodec.h")) {
    if (-not (Test-Path "$Dir\$File")) { Write-Error "$Dir\$File is missing"; exit 1 }
}

Write-Host "FFMPEG_DIR=$Dir"
if ($env:GITHUB_ENV) {
    "FFMPEG_DIR=$Dir" >> $env:GITHUB_ENV
    "$Dir\bin" >> $env:GITHUB_PATH
}
