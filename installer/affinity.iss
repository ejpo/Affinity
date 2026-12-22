; Affinity installer (Inno Setup 6). CI builds it with:
;   ISCC.exe /DAppVersion=0.4.0 /DBinDir=..\target\release installer\affinity.iss
; Paths are relative to this file.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef BinDir
  #define BinDir "..\target\release"
#endif

[Setup]
AppId={{8C5288D8-DE84-4F02-A021-5BF531351718}
AppName=Affinity
AppVersion={#AppVersion}
AppVerName=Affinity {#AppVersion}
AppPublisher=Ethan O'Donnell
AppPublisherURL=https://github.com/ejpo/Affinity
AppSupportURL=https://github.com/ejpo/Affinity/issues
; Program Files, so only administrators can change the installed files.
DefaultDirName={autopf}\AffinityTool
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\dist
OutputBaseFilename=Affinity-v{#AppVersion}-setup
LicenseFile=..\LICENSE
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\Affinity.exe
UninstallDisplayName=Affinity
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
; Close a running Affinity so its files can be replaced.
CloseApplications=yes
RestartApplications=no

[Files]
Source: "{#BinDir}\affinity_tool.exe"; DestDir: "{app}"; DestName: "Affinity.exe"; Flags: ignoreversion
Source: "{#BinDir}\affinity-helper.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\assets\THIRD_PARTY_LICENSES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Affinity"; Filename: "{app}\Affinity.exe"

[Run]
Filename: "{app}\Affinity.exe"; Description: "Start Affinity"; Flags: nowait postinstall skipifsilent runasoriginaluser
; After a one-click update from inside Affinity (silent, /UPDATE=1): start it
; again as the user. Affinity starts this installer through a UAC prompt, so
; Setup is elevated from the start and runasoriginaluser would start it
; elevated too, which Affinity refuses. Handing it to Explorer, which already
; runs as the logged-on user, starts it unelevated. (Letting Setup elevate itself instead would put
; an unelevated copy in the user's temp folder in charge of what gets
; elevated, after the hash check.) postinstall, so it runs last, after the
; system helper (if on) is set up again.
Filename: "{win}\explorer.exe"; Parameters: """{app}\Affinity.exe"""; Description: "Start Affinity"; Flags: nowait postinstall; Check: StartAfterUpdate

[UninstallRun]
; Removes the optional system helper (its service and settings), if it was on.
Filename: "{app}\affinity-helper.exe"; Parameters: "uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "RemoveSystemHelper"

[UninstallDelete]
; The system helper's log (LOG_DIR in helper/src/lib.rs), and where versions
; before 0.5.0 kept it.
Type: filesandordirs; Name: "{app}\log"
Type: files; Name: "{app}\helper*.log"
Type: files; Name: "{app}\commands*.log"
; Where the helper downloads updates to (UPDATE_DIR in helper/src/lib.rs).
Type: filesandordirs; Name: "{app}\update"

[Code]
const
  // SERVICE_NAME in helper/src/service.rs.
  HelperService = 'AffinityToolHelper';
  // What ran the helper before 0.5.0.
  OldHelperTask = 'AffinityTool system helper';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  RunValue = 'AffinityTool';

function StartAfterUpdate: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:update|0}') = '1');
end;

function HelperIsSetUp: Boolean;
begin
  Result := RegValueExists(HKLM64, 'SOFTWARE\AffinityTool', 'HelperPath');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  // A running system helper keeps affinity-helper.exe locked; stop it.
  // It is set up again after the files are replaced. "net stop" waits until
  // the service has stopped; its process needs a moment longer to go.
  Exec(ExpandConstant('{sys}\net.exe'), 'stop ' + HelperService, '', SW_HIDE, ewWaitUntilTerminated, Code);
  if Code = 0 then
    Sleep(1000);
  Exec(ExpandConstant('{sys}\schtasks.exe'), '/End /TN "' + OldHelperTask + '"', '', SW_HIDE,
    ewWaitUntilTerminated, Code);
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  // If the system helper is on, re-register the new version and start it.
  if (CurStep = ssPostInstall) and HelperIsSetUp then
    Exec(ExpandConstant('{app}\affinity-helper.exe'), 'install', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Command: String;
begin
  // Affinity's own "Start with Windows" entry, if it points at this copy.
  if (CurUninstallStep = usPostUninstall) and RegQueryStringValue(HKCU, RunKey, RunValue, Command) then
    if Pos(Lowercase(ExpandConstant('{app}')), Lowercase(Command)) > 0 then
      RegDeleteValue(HKCU, RunKey, RunValue);
end;
