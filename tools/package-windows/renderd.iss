; renderd.iss - Inno Setup script for the Renderd installer on Windows.
;
; The installer puts the desktop app (renderd.exe), the viewer
; (renderd-viewer.exe), the host (renderd-host.exe) and the FFmpeg libraries
; the host encodes with in one folder, because the app looks for the viewer
; and the host beside its own executable. It adds a Start menu entry, an optional desktop
; icon and an uninstaller.
;
; Build it with tools\package-windows\package.ps1, which passes these defines:
;   AppVersion  version without the leading v, like 1.1.0
;   NumericVersion  AppVersion without a suffix like -pr.12
;   Arch        x64 or arm64
;   BinDir      folder that holds renderd.exe, renderd-viewer.exe,
;               renderd-host.exe and the FFmpeg DLLs
;   OutputDir   folder to write the installer to
;   OutputName  installer file name without .exe
;   WebView2    path of MicrosoftEdgeWebview2Setup.exe (optional)

#ifndef AppVersion
  #error AppVersion is not defined
#endif
#ifndef NumericVersion
  #define NumericVersion AppVersion
#endif
#ifndef Arch
  #error Arch is not defined
#endif
#ifndef BinDir
  #error BinDir is not defined
#endif
#ifndef OutputDir
  #define OutputDir "."
#endif
#ifndef OutputName
  #define OutputName "renderd-setup"
#endif

#define RepoRoot AddBackslash(SourcePath) + "..\.."

[Setup]
; The AppId must never change: Windows uses it to find an older install to
; upgrade or remove.
AppId={{6B3C2D1E-8F4A-4C7B-9E21-5A0D7F3B9C64}
AppName=Renderd
AppVersion={#AppVersion}
AppVerName=Renderd {#AppVersion}
AppPublisher=Renderd
AppPublisherURL=https://github.com/Ad1th/Renderd
AppSupportURL=https://github.com/Ad1th/Renderd/issues
AppUpdatesURL=https://github.com/Ad1th/Renderd/releases
AppCopyright=MIT licence
VersionInfoVersion={#NumericVersion}
VersionInfoProductName=Renderd
VersionInfoDescription=Renderd installer
DefaultDirName={autopf}\Renderd
DefaultGroupName=Renderd
DisableProgramGroupPage=yes
DisableDirPage=auto
; Install for the current user by default, so no administrator rights are
; needed. The first page lets the user pick "all users" instead.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
#endif
MinVersion=10.0.17763
OutputDir={#OutputDir}
OutputBaseFilename={#OutputName}
SetupIconFile={#RepoRoot}\crates\renderd-desktop\icons\icon.ico
UninstallDisplayIcon={app}\renderd.exe
UninstallDisplayName=Renderd
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Close a running copy of the app before the files are replaced.
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#BinDir}\renderd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\renderd-viewer.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\renderd-host.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\avcodec-*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\avutil-*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\swscale-*.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\swresample-*.dll"; DestDir: "{app}"; Flags: ignoreversion
#ifdef WebView2
Source: "{#WebView2}"; DestDir: "{tmp}"; DestName: "MicrosoftEdgeWebview2Setup.exe"; Flags: deleteafterinstall; Check: NeedsWebView2
#endif

[Icons]
Name: "{autoprograms}\Renderd"; Filename: "{app}\renderd.exe"
Name: "{autodesktop}\Renderd"; Filename: "{app}\renderd.exe"; Tasks: desktopicon

[Run]
#ifdef WebView2
; The app draws its window with WebView2. Windows 11 always has it and most
; Windows 10 PCs get it with Edge, so this only runs on the few that do not.
Filename: "{tmp}\MicrosoftEdgeWebview2Setup.exe"; Parameters: "/silent /install"; StatusMsg: "Installing Microsoft Edge WebView2..."; Flags: waituntilterminated; Check: NeedsWebView2
#endif
; The viewer receives the video over UDP. In an all-users install, let it
; through Windows Firewall on private networks so Windows does not ask later.
; Remove the rule an earlier install added first, so an upgrade keeps one rule.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""Renderd viewer"" program=""{app}\renderd-viewer.exe"""; Flags: runhidden waituntilterminated; Check: IsAdminInstallMode
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""Renderd viewer"" dir=in action=allow program=""{app}\renderd-viewer.exe"" enable=yes profile=private"; Flags: runhidden waituntilterminated; Check: IsAdminInstallMode
; The host takes connections from viewers, so it gets the same rule.
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""Renderd host"" program=""{app}\renderd-host.exe"""; Flags: runhidden waituntilterminated; Check: IsAdminInstallMode
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall add rule name=""Renderd host"" dir=in action=allow program=""{app}\renderd-host.exe"" enable=yes profile=private"; Flags: runhidden waituntilterminated; Check: IsAdminInstallMode
Filename: "{app}\renderd.exe"; Description: "{cm:LaunchProgram,Renderd}"; Flags: nowait postinstall skipifsilent
; The app's own updater runs this installer silently with /relaunch=1 and
; quits; start the new version when the files are in place.
Filename: "{app}\renderd.exe"; Flags: nowait skipifnotsilent; Check: RelaunchAfterUpdate

[UninstallRun]
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""Renderd viewer"" program=""{app}\renderd-viewer.exe"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveFirewallRule"; Check: IsAdminInstallMode
Filename: "{sys}\netsh.exe"; Parameters: "advfirewall firewall delete rule name=""Renderd host"" program=""{app}\renderd-host.exe"""; Flags: runhidden waituntilterminated; RunOnceId: "RemoveHostFirewallRule"; Check: IsAdminInstallMode

[Code]
const
  WebView2ClientKey = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  WebView2ClientKeyWow = 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

{ True when the registry value holds a real WebView2 version. }
function HasVersion(RootKey: Integer; SubKey: String): Boolean;
var
  Version: String;
begin
  Result := RegQueryStringValue(RootKey, SubKey, 'pv', Version)
    and (Version <> '') and (Version <> '0.0.0.0');
end;

{ True when the app's updater asked for the app to start again. }
function RelaunchAfterUpdate: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;

{ Microsoft documents these keys as the way to find the WebView2 runtime. }
function NeedsWebView2: Boolean;
begin
  Result := not (HasVersion(HKLM, WebView2ClientKeyWow)
    or HasVersion(HKLM, WebView2ClientKey)
    or HasVersion(HKCU, WebView2ClientKey));
end;
