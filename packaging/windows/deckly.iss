; Inno Setup script for deckly-setup-windows-x64.exe. Built by
; `cargo dev dist --target x86_64-pc-windows-msvc --setup`, which passes the
; defines below; do not run ISCC on it by hand.
;
; Installs for the current user (no administrator rights) into
; %LOCALAPPDATA%\Programs\Deckly. Silent installs (/VERYSILENT) start Deckly
; afterwards only with /LAUNCH=1, which Deckly's own updater passes.

#ifndef AppVersion
  #error AppVersion is not defined
#endif
#ifndef SourceDir
  #error SourceDir is not defined
#endif
#ifndef OutputDir
  #error OutputDir is not defined
#endif

[Setup]
; Never change AppId: Windows recognises updates of Deckly by it.
AppId={{6FBB25A8-2160-4C30-A7B9-DDE2B6057C12}
AppName=Deckly
AppVersion={#AppVersion}
AppVerName=Deckly {#AppVersion}
AppPublisher=Deckly
AppPublisherURL=https://github.com/deckly-app/Deckly
AppSupportURL=https://github.com/deckly-app/Deckly/issues
AppUpdatesURL=https://github.com/deckly-app/Deckly/releases
DefaultDirName={autopf}\Deckly
DefaultGroupName=Deckly
DisableProgramGroupPage=yes
DisableDirPage=auto
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=deckly-setup-windows-x64
SetupIconFile={#SourceDir}\deckly.ico
UninstallDisplayIcon={app}\deckly.ico
UninstallDisplayName=Deckly
LicenseFile={#SourceDir}\LICENSE
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; Closes a running Deckly (and its plugin pages) before replacing files.
CloseApplications=force
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs

[Icons]
Name: "{autoprograms}\Deckly"; Filename: "{app}\deckly.exe"; IconFilename: "{app}\deckly.ico"
Name: "{autodesktop}\Deckly"; Filename: "{app}\deckly.exe"; IconFilename: "{app}\deckly.ico"; Tasks: desktopicon

[Registry]
; deckly: links open Deckly on a plugin's Marketplace page. Deckly writes the
; same values itself when it was not installed by this setup
; (crates/deckly/src/os/scheme/windows.rs). Another program that has the
; links already keeps them.
Root: HKCU; Subkey: "Software\Classes\deckly"; ValueType: string; ValueData: "URL:Deckly"; Flags: uninsdeletekey; Check: LinksAreFree
Root: HKCU; Subkey: "Software\Classes\deckly"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""; Check: LinksAreFree
Root: HKCU; Subkey: "Software\Classes\deckly\DefaultIcon"; ValueType: string; ValueData: "{app}\deckly.ico"; Check: LinksAreFree
; Last, as the check above reads it.
Root: HKCU; Subkey: "Software\Classes\deckly\shell\open\command"; ValueType: string; ValueData: """{app}\deckly.exe"" ""%1"""; Check: LinksAreFree

[Run]
Filename: "{app}\deckly.exe"; Description: "{cm:LaunchProgram,Deckly}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\deckly.exe"; Flags: nowait; Check: LaunchAfterSilentInstall

[Code]
{ Whether no program opens deckly: links, or a Deckly does. }
function LinksAreFree: Boolean;
var
  Command: String;
begin
  Result := not RegQueryStringValue(HKEY_CLASSES_ROOT, 'deckly\shell\open\command', '', Command)
    or (Pos('\deckly.exe"', Lowercase(Command)) > 0);
end;

function LaunchAfterSilentInstall: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:LAUNCH|0}') = '1');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  { Deckly's "Open automatically at login" writes this value; remove it with
    the program so Windows does not try to start a missing file. }
  if CurUninstallStep = usPostUninstall then
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Deckly');
end;
