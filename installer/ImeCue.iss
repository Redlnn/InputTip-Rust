; ImeCue Inno Setup 6/7 Installer Script
; Build locally (from repo root):
;   iscc installer\ImeCue.iss
; Build in CI with dynamic version & generated icon:
;   iscc /DAppVersion=0.1.0 /DAppIcon=dist\app.ico installer\ImeCue.iss

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef BinDir
  #define BinDir "..\target\release"
#endif
#ifndef RepoRoot
  #define RepoRoot ".."
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif

[Setup]
AppId={{7E8C3B91-4A6D-4F2E-9C1A-5B8D2E3F4A10}}
AppName=ImeCue
AppVersion={#AppVersion}
AppVerName=ImeCue {#AppVersion}
AppPublisher=Redlnn
AppPublisherURL=https://github.com/Redlnn/ImeCue
AppSupportURL=https://github.com/Redlnn/ImeCue/issues
AppUpdatesURL=https://github.com/Redlnn/ImeCue/releases
DefaultDirName={autopf}\ImeCue
DefaultGroupName=ImeCue
DisableProgramGroupPage=yes
LicenseFile={#RepoRoot}\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir={#OutputDir}
OutputBaseFilename=ImeCue-Setup-windows-x64
#ifdef AppIcon
SetupIconFile={#AppIcon}
#endif
UninstallDisplayIcon={app}\ime-cue.exe
UninstallDisplayName=ImeCue
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ShowLanguageDialog=no
LanguageDetectionMethod=uilanguage
CloseApplications=yes
CloseApplicationsFilter=*.exe

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Default.isl,Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
english.RemoveUserConfigPrompt=Do you also want to remove your ImeCue configuration and saved window settings?
chinesesimplified.RemoveUserConfigPrompt=是否同时删除 ImeCue 配置文件与窗口位置记录？

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; Keep ime-cue.exe first so PrepareToInstall can extract and invoke `--exit` immediately.
Source: "{#BinDir}\ime-cue.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\ime-cue-settings.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; Expose a single user-facing entry point; clicking it while running opens the settings window.
Name: "{autoprograms}\ImeCue"; Filename: "{app}\ime-cue.exe"; AppUserModelID: "Redlnn.ImeCue"
Name: "{autodesktop}\ImeCue"; Filename: "{app}\ime-cue.exe"; AppUserModelID: "Redlnn.ImeCue"; Tasks: desktopicon

[Run]
Filename: "{app}\ime-cue.exe"; Description: "{cm:LaunchProgram,ImeCue}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
procedure StopRunningImeCueSetup(const HelperExe: String);
var
  ResultCode: Integer;
begin
  if not FileExists(HelperExe) then
    Exit;
  if not ExecAsOriginalUser(HelperExe, '--exit', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    Exec(HelperExe, '--exit', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  TempExe: String;
  InstalledExe: String;
begin
  Result := '';
  try
    ExtractTemporaryFile('ime-cue.exe');
    TempExe := ExpandConstant('{tmp}\ime-cue.exe');
    StopRunningImeCueSetup(TempExe);
  except
    InstalledExe := ExpandConstant('{app}\ime-cue.exe');
    StopRunningImeCueSetup(InstalledExe);
  end;
end;

function InitializeUninstall(): Boolean;
var
  InstalledExe: String;
  ResultCode: Integer;
begin
  Result := True;
  InstalledExe := AddBackslash(ExtractFileDir(ExpandConstant('{uninstallexe}'))) + 'ime-cue.exe';
  if FileExists(InstalledExe) then
    Exec(InstalledExe, '--exit', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  UserDataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'ImeCue');
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'ImeCue');

    UserDataDir := ExpandConstant('{userappdata}\ImeCue');
    if (not UninstallSilent) and DirExists(UserDataDir) then
    begin
      if MsgBox(CustomMessage('RemoveUserConfigPrompt'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(UserDataDir, True, True, True);
    end;
  end;
end;
