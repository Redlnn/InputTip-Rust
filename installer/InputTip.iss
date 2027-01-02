; InputTip Inno Setup 6 Installer Script
; Build locally (from repo root):
;   iscc installer\InputTip.iss
; Build in CI with dynamic version & generated icon:
;   iscc /DAppVersion=0.1.0 /DAppIcon=dist\app.ico installer\InputTip.iss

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
AppName=InputTip
AppVersion={#AppVersion}
AppVerName=InputTip {#AppVersion}
AppPublisher=Redlnn
AppPublisherURL=https://github.com/Redlnn/InputTip-Rust
AppSupportURL=https://github.com/Redlnn/InputTip-Rust/issues
AppUpdatesURL=https://github.com/Redlnn/InputTip-Rust/releases
DefaultDirName={autopf}\InputTip
DefaultGroupName=InputTip
DisableProgramGroupPage=yes
LicenseFile={#RepoRoot}\LICENSE
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir={#OutputDir}
OutputBaseFilename=InputTip-Setup-windows-x64
#ifdef AppIcon
SetupIconFile={#AppIcon}
#endif
UninstallDisplayIcon={app}\input-tip.exe
UninstallDisplayName=InputTip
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
english.RemoveUserConfigPrompt=Do you also want to remove your InputTip configuration and saved window settings?
chinesesimplified.RemoveUserConfigPrompt=是否同时删除 InputTip 配置文件与窗口位置记录？

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
; Keep input-tip.exe first so PrepareToInstall can extract and invoke `--exit` immediately.
Source: "{#BinDir}\input-tip.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\input-tip-settings.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; Expose a single user-facing entry point; clicking it while running opens the settings window.
Name: "{autoprograms}\InputTip"; Filename: "{app}\input-tip.exe"; AppUserModelID: "Redlnn.InputTip"
Name: "{autodesktop}\InputTip"; Filename: "{app}\input-tip.exe"; AppUserModelID: "Redlnn.InputTip"; Tasks: desktopicon

[Run]
Filename: "{app}\input-tip.exe"; Description: "{cm:LaunchProgram,InputTip}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
procedure StopRunningInputTipSetup(const HelperExe: String);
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
    ExtractTemporaryFile('input-tip.exe');
    TempExe := ExpandConstant('{tmp}\input-tip.exe');
    StopRunningInputTipSetup(TempExe);
  except
    InstalledExe := ExpandConstant('{app}\input-tip.exe');
    StopRunningInputTipSetup(InstalledExe);
  end;
end;

function InitializeUninstall(): Boolean;
var
  InstalledExe: String;
  ResultCode: Integer;
begin
  Result := True;
  InstalledExe := AddBackslash(ExtractFileDir(ExpandConstant('{uninstallexe}'))) + 'input-tip.exe';
  if FileExists(InstalledExe) then
    Exec(InstalledExe, '--exit', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  UserDataDir: String;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'InputTipRs');
    RegDeleteValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run', 'InputTipRs');

    UserDataDir := ExpandConstant('{userappdata}\InputTipRs');
    if (not UninstallSilent) and DirExists(UserDataDir) then
    begin
      if MsgBox(CustomMessage('RemoveUserConfigPrompt'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
        DelTree(UserDataDir, True, True, True);
    end;
  end;
end;
