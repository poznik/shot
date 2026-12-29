; The Windows installer of Shot, compiled by tools/installer-win.py with Inno Setup 6.
;
; Per user, no administrator rights: Shot goes to %LOCALAPPDATA%\Programs\Shot, the folder the
; 1.0 README suggested for the portable shot.exe, so an update over it keeps start at login.
; The installer adds a Start menu shortcut and an entry in Settings > Apps; it never touches the
; settings in %APPDATA%\Shot or the shots in Pictures\Shot, and neither does the uninstaller.

#ifndef Version
  #error Pass /DVersion=x.y.z (tools/installer-win.py does)
#endif
#ifndef Exe
  #define Exe "..\target\release\shot.exe"
#endif
#ifndef Icon
  #error Pass /DIcon=<path to shot.ico> (tools/installer-win.py writes it)
#endif

[Setup]
; Never change it: Windows finds the installed Shot by it.
AppId={{486D4483-1143-487B-B437-BE91779EE346}
AppName=Shot
AppVersion={#Version}
AppVerName=Shot {#Version}
AppPublisher=Nikolay Pozharskiy
AppPublisherURL=https://github.com/poznik/shot
AppSupportURL=https://github.com/poznik/shot/issues
AppUpdatesURL=https://github.com/poznik/shot/releases
VersionInfoVersion={#Version}
VersionInfoDescription=Shot installer
PrivilegesRequired=lowest
DefaultDirName={autopf}\Shot
DisableDirPage=auto
DisableProgramGroupPage=yes
DisableReadyPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 22H2 (SPEC §9).
MinVersion=10.0.19045
SetupIconFile={#Icon}
UninstallDisplayIcon={app}\shot.exe
UninstallDisplayName=Shot
; All installed files and shortcuts are present in each full package. Do not append the
; old uninstaller's recursive LocalAppData deletion rule to the new uninstall log.
UninstallLogMode=overwrite
WizardStyle=modern
ShowLanguageDialog=no
LanguageDetectionMethod=uilanguage
Compression=lzma2/max
SolidCompression=yes
OutputBaseFilename=Shot-{#Version}-windows-x64-setup
; Setup and Uninstall both ask for a normal exit through the tray. This also covers
; portable copies and previous versions. Keep waiting if an editor cannot save.
AppMutex=Local\Shot.Instance
CloseApplications=no
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[Messages]
ru.SetupAppRunningError=%1 уже запущен.%n%nДождитесь сохранения снимков, нажмите правой кнопкой на значок Shot в трее и выберите «Выход». Затем нажмите «ОК», чтобы продолжить установку.
ru.UninstallAppRunningError=%1 ещё работает.%n%nДождитесь сохранения снимков, нажмите правой кнопкой на значок Shot в трее и выберите «Выход». Затем нажмите «ОК», чтобы продолжить удаление.
en.SetupAppRunningError=%1 is running.%n%nWait for your screenshots to finish saving, then right-click the Shot tray icon and choose Exit (Выход). Click OK to continue installation.
en.UninstallAppRunningError=%1 is running.%n%nWait for your screenshots to finish saving, then right-click the Shot tray icon and choose Exit (Выход). Click OK to continue uninstalling.

[Files]
Source: "{#Exe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Shot"; Filename: "{app}\shot.exe"

[Run]
Filename: "{app}\shot.exe"; Description: "{cm:LaunchProgram,Shot}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Never recursively remove a directory the owner can also choose for their captures.
Type: files; Name: "{localappdata}\Shot\shot.log"
Type: dirifempty; Name: "{localappdata}\Shot"

[Code]
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ApprovedKey = 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run';
  RunValue = 'Shot';

function InstalledExe: String;
begin
  Result := ExpandConstant('{app}\shot.exe');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  { Shot could have started while the user was going through the wizard. }
  if CheckForMutexes('Local\Shot.Instance') or (FindWindowByClassName('ShotTray') <> 0) then
    Result := FmtMessage(SetupMessage(msgSetupAppRunningError), ['Shot'])
  else
    Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  { Start at login stays as it was, now for the installed copy. }
  if (CurStep = ssPostInstall) and RegValueExists(HKCU, RunKey, RunValue) then
    RegWriteStringValue(HKCU, RunKey, RunValue, '"' + InstalledExe + '"');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  if CurUninstallStep <> usUninstall then
    Exit;
  { Start at login goes only if it starts this copy. }
  if RegQueryStringValue(HKCU, RunKey, RunValue, Command)
    and SameText(RemoveQuotes(Command), InstalledExe) then
  begin
    RegDeleteValue(HKCU, RunKey, RunValue);
    RegDeleteValue(HKCU, ApprovedKey, RunValue);
  end;
end;
