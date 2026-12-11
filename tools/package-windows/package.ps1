# package.ps1 - Builds the Renderd installer for Windows with Inno Setup.
#
# Build the binaries first:
#   cargo build --release --target x86_64-pc-windows-msvc -p renderd-desktop -p renderd-viewer -p renderd-host
# and put the FFmpeg DLLs beside them (get-ffmpeg.ps1 fetches them). Then:
#   .\tools\package-windows\package.ps1 -Version 1.1.0 -Target x86_64-pc-windows-msvc
#
# The installer is written to target\dist. Inno Setup 6.3 or newer must be
# installed (winget install JRSoftware.InnoSetup, or choco install innosetup).
# Pass -WebView2 with the path of MicrosoftEdgeWebview2Setup.exe to let the
# installer add WebView2 on the few PCs that do not have it.
Param(
    [Parameter(Mandatory = $true)][string]$Version,
    [string]$Target = "x86_64-pc-windows-msvc",
    [string]$CargoProfile = "release",
    [string]$OutputName = "",
    [string]$WebView2 = ""
)

$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$WorkspaceRoot = Resolve-Path "$ScriptDir\..\.."
$Version = $Version.TrimStart("v")

switch ($Target) {
    "x86_64-pc-windows-msvc" { $Arch = "x64" }
    "aarch64-pc-windows-msvc" { $Arch = "arm64" }
    default { Write-Error "Unsupported target $Target"; exit 1 }
}

# Cargo writes the dev profile to a folder named debug.
$ProfileDir = if ($CargoProfile -eq "dev") { "debug" } else { $CargoProfile }
$BinDir = "$WorkspaceRoot\target\$Target\$ProfileDir"
foreach ($Binary in @("renderd.exe", "renderd-viewer.exe", "renderd-host.exe")) {
    if (-not (Test-Path "$BinDir\$Binary")) {
        Write-Error "$BinDir\$Binary not found. Build it first: cargo build --profile $CargoProfile --target $Target -p renderd-desktop -p renderd-viewer -p renderd-host"
        exit 1
    }
}

# Find the Inno Setup compiler.
$Iscc = (Get-Command iscc.exe -ErrorAction SilentlyContinue).Source
if (-not $Iscc) {
    foreach ($Dir in @("${env:ProgramFiles(x86)}\Inno Setup 6", "$env:ProgramFiles\Inno Setup 6", "$env:LOCALAPPDATA\Programs\Inno Setup 6")) {
        if (Test-Path "$Dir\ISCC.exe") { $Iscc = "$Dir\ISCC.exe"; break }
    }
}
if (-not $Iscc) {
    Write-Error "ISCC.exe not found. Install Inno Setup 6.3 or newer."
    exit 1
}

if ($OutputName -eq "") {
    $OutputName = "renderd-setup-v$Version-$Target"
}
$DistDir = "$WorkspaceRoot\target\dist"
New-Item -ItemType Directory -Force -Path $DistDir | Out-Null

# Windows file versions are four numbers, so drop a suffix like -pr.12.
$NumericVersion = ($Version -split "[-+]")[0]

$Defines = @(
    "/DAppVersion=$Version",
    "/DNumericVersion=$NumericVersion",
    "/DArch=$Arch",
    "/DBinDir=$BinDir",
    "/DOutputDir=$DistDir",
    "/DOutputName=$OutputName"
)
if ($WebView2 -ne "") {
    if (-not (Test-Path $WebView2)) {
        Write-Error "WebView2 bootstrapper not found at $WebView2"
        exit 1
    }
    $Defines += "/DWebView2=$(Resolve-Path $WebView2)"
}

Write-Host "==> Building the Renderd installer"
Write-Host "    Compiler:    $Iscc"
Write-Host "    Binaries:    $BinDir"
Write-Host "    Destination: $DistDir\$OutputName.exe"

& $Iscc /Q @Defines "$ScriptDir\renderd.iss"
if ($LASTEXITCODE -ne 0) {
    Write-Error "ISCC failed with exit code $LASTEXITCODE"
    exit $LASTEXITCODE
}

Write-Host "==> Installer built at $DistDir\$OutputName.exe"
