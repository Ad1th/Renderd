# test-installer.ps1 - Installs the Renderd installer, checks it and removes it.
#
# Run it as an administrator on a Windows PC or CI runner that may be changed:
#   .\tools\package-windows\test-installer.ps1 -Setup target\dist\renderd-setup-v1.1.0-x86_64-pc-windows-msvc.exe -Version 1.1.0
#
# It checks, for a current-user install and then an all-users install:
#   - the files, the Start menu entry and the entry in Settings, Apps
#   - that the binaries do not need the Visual C++ runtime DLLs, which a
#     fresh Windows install does not have
#   - that the viewer starts (and, with -CheckBinaryVersion, prints $Version)
#   - that running the installer again (an upgrade) keeps one entry in
#     Settings, Apps and, for all users, one firewall rule
#   - that the uninstaller removes the files, the entry and the firewall rule
Param(
    [Parameter(Mandatory = $true)][string]$Setup,
    [Parameter(Mandatory = $true)][string]$Version,
    # Also check that the viewer reports $Version. Pull request builds use a
    # made-up version, so only release builds pass this.
    [switch]$CheckBinaryVersion
)

$ErrorActionPreference = "Stop"
$Setup = (Resolve-Path $Setup).Path
$Version = $Version.TrimStart("v")
$AppId = "{6B3C2D1E-8F4A-4C7B-9E21-5A0D7F3B9C64}_is1"
$RuleName = "Renderd viewer"
$script:Failures = 0
$script:CheckVersion = $CheckBinaryVersion.IsPresent

function Assert-That([bool]$Condition, [string]$Message) {
    if ($Condition) {
        Write-Host "  ok   $Message"
    } else {
        Write-Host "  FAIL $Message"
        $script:Failures++
    }
}

function Invoke-Setup([string]$Mode, [string]$Log) {
    $Arguments = @("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", $Mode, "/LOG=$Log")
    $Process = Start-Process $Setup -ArgumentList $Arguments -Wait -PassThru
    if ($Process.ExitCode -ne 0) {
        Get-Content $Log -Tail 30
        throw "Setup $Mode exited with $($Process.ExitCode)"
    }
}

function Invoke-Uninstall([string]$App) {
    $Process = Start-Process "$App\unins000.exe" -ArgumentList "/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART" -Wait -PassThru
    Assert-That ($Process.ExitCode -eq 0) "uninstaller exits with 0"
    # The uninstaller finishes from a copy of itself in the temp folder, so
    # the files go a moment after the first process exits.
    for ($i = 0; $i -lt 30 -and (Test-Path "$App\renderd.exe"); $i++) { Start-Sleep -Seconds 2 }
}

# dumpbin comes with the Visual Studio C++ tools.
function Find-Dumpbin {
    $Vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $Vswhere)) { return $null }
    $Found = & $Vswhere -latest -products * -find "VC\Tools\MSVC\**\bin\Hostx64\x64\dumpbin.exe" | Select-Object -First 1
    return $Found
}

function Test-NoVcRuntime([string]$Binary) {
    $Dumpbin = Find-Dumpbin
    if (-not $Dumpbin) {
        Assert-That $false "dumpbin found, to check the DLLs $([IO.Path]::GetFileName($Binary)) needs"
        return
    }
    # The Universal C runtime (api-ms-win-crt-*.dll) is part of Windows 10 and
    # later, which the installer requires. The Visual C++ runtime is not.
    $Imports = & $Dumpbin /nologo /dependents $Binary | Out-String
    $Runtime = [regex]::Matches($Imports, "(?im)^\s*(vcruntime\d+\w*\.dll|msvcp\d+\w*\.dll)\s*$") |
        ForEach-Object { $_.Groups[1].Value }
    Assert-That ($Runtime.Count -eq 0) "$([IO.Path]::GetFileName($Binary)) needs no Visual C++ runtime DLL $($Runtime -join ' ')"
}

function Test-Install([string]$Mode, [string]$App, [string]$UninstallKey, [string]$StartMenu, [bool]$Firewall) {
    Write-Host "==> Install $Mode"
    Invoke-Setup $Mode "$env:TEMP\renderd-install-1.log"

    foreach ($File in @("renderd.exe", "renderd-viewer.exe", "renderd-host.exe", "unins000.exe")) {
        Assert-That (Test-Path "$App\$File") "$App\$File is installed"
    }
    Assert-That (Test-Path "$StartMenu\Renderd.lnk") "Start menu entry exists"
    Assert-That ((Get-ItemProperty $UninstallKey -ErrorAction SilentlyContinue).DisplayVersion -eq $Version) "Settings, Apps shows version $Version"

    Test-NoVcRuntime "$App\renderd.exe"
    Test-NoVcRuntime "$App\renderd-viewer.exe"
    Test-NoVcRuntime "$App\renderd-host.exe"
    Assert-That (@(Get-ChildItem "$App\avcodec-*.dll").Count -eq 1) "the FFmpeg libraries are installed"

    $Output = & "$App\renderd-host.exe" --version
    Assert-That ($LASTEXITCODE -eq 0) "renderd-host --version exits with 0, so it finds the FFmpeg DLLs"

    $Output = & "$App\renderd-viewer.exe" --version
    Assert-That ($LASTEXITCODE -eq 0) "renderd-viewer --version exits with 0"
    if ($script:CheckVersion) {
        Assert-That ("$Output" -match "\b$([regex]::Escape($Version))\b") "renderd-viewer --version prints $Version ($Output)"
    }

    Write-Host "==> Install $Mode again, as an upgrade does"
    Invoke-Setup $Mode "$env:TEMP\renderd-install-2.log"
    Assert-That (@(Get-Item $UninstallKey -ErrorAction SilentlyContinue).Count -eq 1) "one entry in Settings, Apps"
    $Rules = @(Get-NetFirewallRule -DisplayName $RuleName -ErrorAction SilentlyContinue)
    if ($Firewall) {
        Assert-That ($Rules.Count -eq 1) "one firewall rule for the viewer (found $($Rules.Count))"
    } else {
        Assert-That ($Rules.Count -eq 0) "no firewall rule in a current-user install (found $($Rules.Count))"
    }

    Write-Host "==> Uninstall $Mode"
    Invoke-Uninstall $App
    Assert-That (-not (Test-Path "$App\renderd.exe")) "renderd.exe is removed"
    Assert-That (-not (Test-Path "$App\renderd-viewer.exe")) "renderd-viewer.exe is removed"
    Assert-That (-not (Test-Path "$App\renderd-host.exe")) "renderd-host.exe is removed"
    Assert-That (-not (Test-Path "$StartMenu\Renderd.lnk")) "Start menu entry is removed"
    Assert-That (-not (Test-Path $UninstallKey)) "Settings, Apps entry is removed"
    Assert-That (@(Get-NetFirewallRule -DisplayName $RuleName -ErrorAction SilentlyContinue).Count -eq 0) "firewall rule is removed"
}

Test-Install "/CURRENTUSER" `
    "$env:LOCALAPPDATA\Programs\Renderd" `
    "HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\$AppId" `
    "$env:APPDATA\Microsoft\Windows\Start Menu\Programs" `
    $false

Test-Install "/ALLUSERS" `
    "$env:ProgramFiles\Renderd" `
    "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\$AppId" `
    "$env:ProgramData\Microsoft\Windows\Start Menu\Programs" `
    $true

if ($script:Failures -gt 0) {
    Write-Error "$script:Failures check(s) failed"
    exit 1
}
Write-Host "==> All installer checks passed"
