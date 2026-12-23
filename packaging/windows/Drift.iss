#define AppExe "DriftExplorer.exe"
#define Launcher "DriftLauncher.exe"
#ifdef TestId
  #define Identity "Drift.Test." + TestId
  #define InstallKey "Software\DriftTest-" + TestId
  #define Verb InstallKey + "\TestVerb"
#else
  #define Identity "Drift.Windows.x64"
  #define InstallKey "Software\Drift\Installation"
  #define Verb "Software\Classes\CLSID\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\shell\OpenNewWindow\command"
#endif

[Setup]
AppId={#Identity}
AppName=Drift
AppVersion={#Version}
VersionInfoVersion={#Version}
AppPublisher=pgsounds9006
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
#ifdef TestId
DefaultDirName={localappdata}\DriftTest-{#TestId}
#else
DefaultDirName={localappdata}\Programs\Drift
#endif
UsePreviousAppDir=no
DisableDirPage=yes
DisableProgramGroupPage=yes
UninstallFilesDir={code:ConfigDir}
UninstallDisplayIcon={code:ConfigDir}\{#Launcher}
SetupIconFile=..\..\crates\drift\resources\drift.ico
OutputDir={#Stage}
OutputBaseFilename=DriftSetup
WizardStyle=modern
Compression=lzma2/fast
SolidCompression=yes
AppMutex={#Identity}.Running
SetupMutex={#Identity}.Setup
CloseApplications=no
RestartApplications=no
#ifdef TestId
CreateUninstallRegKey=no
#endif

[Languages]
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"

[Messages]
SetupAppRunningError=Drift가 실행 중입니다.%n%n파일 작업을 마치고 Drift를 종료한 뒤 확인을 누르세요. 빠른 실행을 켰다면 트레이에서 Drift를 종료하세요.
UninstallAppRunningError=파일 작업을 마치고 Drift를 종료한 뒤 확인을 누르세요. 빠른 실행을 켰다면 트레이에서 Drift를 종료하세요.

[Files]
Source: "..\..\crates\drift\locales\*.ftl"; DestDir: "{app}\locales"; Flags: ignoreversion
Source: "{#Bin}\{#Launcher}"; DestDir: "{code:ConfigDir}"; Flags: ignoreversion
#ifndef LocalUpdate
Source: "{#Stage}\update.pub"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\config.toml"; DestDir: "{code:ConfigDir}"; Flags: onlyifdoesntexist uninsneveruninstall
#endif
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bin}\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Registry]
Root: HKCU; Subkey: "{#InstallKey}"; ValueType: string; ValueName: "ImageSHA256"; ValueData: "{#GetSHA256OfFile(Bin + "\" + AppExe)}"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKCU; Subkey: "{#InstallKey}"; ValueType: string; ValueName: "Directory"; ValueData: "{app}"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKCU; Subkey: "{#InstallKey}"; ValueType: string; ValueName: "LauncherDirectory"; ValueData: "{code:ConfigDir}"; Flags: uninsdeletevalue uninsdeletekeyifempty
; Only clean up the legacy value on uninstall. The first upgraded run imports it.
Root: HKCU; Subkey: "{#InstallKey}"; ValueType: none; ValueName: "Source"; Flags: uninsdeletevalue uninsdeletekeyifempty
Root: HKCU; Subkey: "{#InstallKey}"; ValueType: none; ValueName: "LaunchFromAbsent.v1"; Flags: uninsdeletevalue uninsdeletekeyifempty

#ifndef TestId
[Icons]
Name: "{userprograms}\Drift"; Filename: "{app}\{#AppExe}"; WorkingDir: "{%USERPROFILE}"

[Run]
Filename: "{app}\{#AppExe}"; WorkingDir: "{%USERPROFILE}"; Flags: nowait; Check: ResumeWindow
Filename: "{app}\{#AppExe}"; Parameters: "--background"; WorkingDir: "{%USERPROFILE}"; Flags: nowait; Check: ResumeTray
Filename: "{app}\{#AppExe}"; WorkingDir: "{%USERPROFILE}"; Description: "Drift 실행"; Flags: nowait postinstall skipifsilent
#endif

[Code]
var
  PreviousLog: String;

function ResumeMode: String;
begin
  Result := 'closed';
  if not WizardSilent then Exit;
  Result := ExpandConstant('{param:DriftResume|}');
  // Older hosts can request the tray but cannot distinguish Update now from Quit.
  if (Result = '') and (ExpandConstant('{param:DriftResumeTray|0}') = '1') then
    Result := 'tray';
end;

function ResumeWindow: Boolean;
begin
  Result := ResumeMode = 'window';
end;

function ResumeTray: Boolean;
begin
  Result := ResumeMode = 'tray';
end;

function ConfigDir(Param: String): String;
var
  Base, Drive: String;
begin
  // Reuse the original log across upgrades even when Setup was launched
  // with a different environment. Test packages never use the live profile.
  if RegQueryStringValue(HKCU, '{#InstallKey}', 'LauncherDirectory', Result) and
     (ExtractFileDrive(Result) <> '') then Exit;
#ifdef TestId
  Base := GetEnv('DRIFT_TEST_CONFIG_HOME');
#else
  Base := GetEnv('XDG_CONFIG_HOME');
#endif
  StringChangeEx(Base, '/', '\', True);
  Drive := ExtractFileDrive(Base);
  if (Drive = '') or ((Length(Drive) = 2) and (Copy(Base, 3, 1) <> '\')) then
#ifdef TestId
    Base := ExpandConstant('{app}\..\DriftTest-Config-{#TestId}');
#else
    Base := ExpandConstant('{userappdata}');
#endif
  Result := ExpandFileName(AddBackslash(Base) + 'Drift');
end;

function ReferencesDrift: Boolean;
var
  Command: String;
begin
  if RegValueExists(HKCU64, '{#InstallKey}', 'QuickLaunch.v1') then
  begin
    Result := True;
    Exit;
  end;
  Result := RegValueExists(HKCU64, '{#Verb}', '');
  if Result and RegQueryStringValue(HKCU64, '{#Verb}', '', Command) then
    Result := (Pos(Uppercase(ExtractFileDir(ExpandConstant('{uninstallexe}')) + '\{#Launcher}'), Uppercase(Command)) > 0) or
              (Pos(Uppercase(ExpandConstant('{app}\{#AppExe}')), Uppercase(Command)) > 0);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Tool: String;
  ResultCode: Integer;
begin
  if CurUninstallStep <> usUninstall then Exit;
  if not ReferencesDrift then Exit;
  Tool := ExtractFileDir(ExpandConstant('{uninstallexe}')) + '\{#Launcher}';
  if not FileExists(Tool) then Tool := ExpandConstant('{app}\{#AppExe}');
  Exec(Tool, '--restore-defaults', ExtractFileDir(Tool), SW_HIDE, ewWaitUntilTerminated, ResultCode);
  if ReferencesDrift then
  begin
    SuppressibleMsgBox('Drift 실행 설정을 해제할 수 없어 제거를 중단했습니다. 설치 파일로 복구한 뒤 설정 → 일반에서 빠른 실행과 Win+E를 꺼 주세요.', mbError, MB_OK, IDOK);
    Abort;
  end;
end;

// Older installers kept the uninstall log in the app directory. Preserve
// the working uninstaller until Setup has accepted and extended this log.
function CarryUninstallLog: Boolean;
var
  OldBase, Dest, Existing: String;
begin
  Result := True;
  OldBase := ExpandConstant('{app}\unins000');
  Dest := ConfigDir('') + '\unins000.dat';
  if not FileExists(OldBase + '.dat') or FileExists(Dest) then Exit;
#ifndef TestId
  if not RegQueryStringValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#Identity}_is1',
      'UninstallString', Existing) or (CompareText(RemoveQuotes(Existing), OldBase + '.exe') <> 0) then Exit;
#endif
  Result := ForceDirectories(ConfigDir('')) and CopyFile(OldBase + '.dat', Dest, True);
  if Result then PreviousLog := OldBase;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and (PreviousLog <> '') and
     (CompareText(ExpandConstant('{uninstallexe}'), ConfigDir('') + '\unins000.exe') = 0) then
  begin
    DeleteFile(PreviousLog + '.exe');
    DeleteFile(PreviousLog + '.dat');
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Previous, Target: Int64;
begin
  Result := '';
#ifndef TestId
  if CompareText(ExpandConstant('{app}'), ExpandConstant('{localappdata}\Programs\Drift')) <> 0 then
    Result := '사용자별 Drift 설치 경로를 확인하세요.'
  else
#endif
#ifdef LocalUpdate
  if not FileExists(ExpandConstant('{app}\{#AppExe}')) then
    Result := '기존 Drift 설치본이 필요합니다.'
  else
#endif
  if CheckForMutexes('{#Identity}.Running') then
    Result := '파일 작업을 마치고 Drift를 종료하세요. 빠른 실행을 켰다면 트레이에서 종료하세요.'
  else if GetPackedVersion(ExpandConstant('{app}\{#AppExe}'), Previous) and
          StrToVersion('{#Version}', Target) and
          (ComparePackedVersion(Previous, Target) > 0) then
    Result := '더 최신 버전의 Drift가 설치되어 있습니다.'
  else if not CarryUninstallLog then
    Result := '기존 Drift 제거 기록을 유지할 수 없어 설치를 중단했습니다.';
end;
