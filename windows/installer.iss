; Per-user installer. No user-data paths belong to the install/uninstall manifest.
#ifndef AppVersion
  #error AppVersion is required
#endif
#ifndef BuildDir
  #error BuildDir is required
#endif

[Setup]
AppId={{5D858A18-E720-40F0-AD8F-75EB14640ED9}
AppName=Shellmate
AppVersion={#AppVersion}
AppPublisher=Shellmate
AppPublisherURL=https://github.com/rermrf/shellmate
DefaultDirName={localappdata}\Programs\Shellmate
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputDir={#BuildDir}
OutputBaseFilename=Shellmate-{#AppVersion}-windows-x64-setup
SetupIconFile=Shellmate.ico
UninstallDisplayIcon={app}\Shellmate.exe
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
WizardSizePercent=110
WizardResizable=no
CloseApplications=no
RestartApplications=no
RestartIfNeededByRun=no
SetupMutex=Local\Shellmate.Setup.v1
ChangesAssociations=yes
UninstallDisplayName=Shellmate
UsePreviousTasks=yes

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
chinesesimplified.DesktopShortcut=创建桌面快捷方式
english.DesktopShortcut=Create a desktop shortcut
chinesesimplified.MaintenanceBusy=另一个 Shellmate 安装或卸载正在进行，请完成后重试。
english.MaintenanceBusy=Another Shellmate installation or uninstall is in progress. Finish it and retry.
chinesesimplified.CloseShellmate=请在 Shellmate 中确认退出，再点击“重试”。如果已取消退出，也可以从托盘菜单退出。%n%n安装程序不会强制结束会话；点击“取消”可保留当前版本。
english.CloseShellmate=Confirm quitting in Shellmate, then click Retry. You can also quit from its tray menu.%n%nSetup will not force-close your sessions. Click Cancel to keep the current version.
chinesesimplified.StillRunning=Shellmate 仍在运行或程序文件不可访问。请退出后重试。
english.StillRunning=Shellmate is still running or its files are inaccessible. Quit it and retry.
chinesesimplified.KeepData=卸载将保留连接配置、凭据、历史记录和 AI 会话。
english.KeepData=Connections, credentials, history and AI conversations will be kept.
chinesesimplified.Launch=启动 Shellmate
english.Launch=Launch Shellmate

[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopShortcut}"; Flags: unchecked

[Files]
Source: "{#BuildDir}\shellmate.exe"; DestDir: "{app}"; DestName: "Shellmate.exe"; Flags: ignoreversion
Source: "README.txt"; DestDir: "{app}"; Flags: ignoreversion

; Removal is conditional on the shortcut's current target, not merely on its name.
[Icons]
Name: "{userprograms}\Shellmate"; Filename: "{app}\Shellmate.exe"; WorkingDir: "{%USERPROFILE}"; Flags: uninsneveruninstall; Check: MayWriteShortcut(ExpandConstant('{userprograms}\Shellmate.lnk'))
Name: "{userdesktop}\Shellmate"; Filename: "{app}\Shellmate.exe"; WorkingDir: "{%USERPROFILE}"; Tasks: desktopicon; Flags: uninsneveruninstall; Check: MayWriteShortcut(ExpandConstant('{userdesktop}\Shellmate.lnk'))

[Run]
Filename: "{app}\Shellmate.exe"; Description: "{cm:Launch}"; Flags: nowait postinstall skipifsilent

[Code]
const
  GateName = 'Local\Shellmate.Maintenance.v1';
  MenuOwner = 'Shellmate.ContextMenu.v1';
var
  MaintenanceGate: THandle;

function CreateMutexW(Attributes: LONG_PTR; InitialOwner: BOOL; Name: String): THandle;
  external 'CreateMutexW@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Milliseconds: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function ReleaseMutex(Handle: THandle): BOOL;
  external 'ReleaseMutex@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';
function CreateFileW(Name: String; Access, Share: Cardinal; Security: LONG_PTR;
  Creation, Flags: Cardinal; Template: THandle): THandle;
  external 'CreateFileW@kernel32.dll stdcall';
procedure SHChangeNotify(Event: Integer; Flags: Cardinal; Item1, Item2: LONG_PTR);
  external 'SHChangeNotify@shell32.dll stdcall';

procedure ReleaseMaintenance;
begin
  if MaintenanceGate <> 0 then begin
    ReleaseMutex(MaintenanceGate);
    CloseHandle(MaintenanceGate);
    MaintenanceGate := 0;
  end;
end;

function AcquireMaintenance: Boolean;
var WaitResult: Cardinal;
begin
  Result := True;
  if MaintenanceGate <> 0 then exit;
  MaintenanceGate := CreateMutexW(0, False, GateName);
  if MaintenanceGate = 0 then begin Result := False; exit; end;
  WaitResult := WaitForSingleObject(MaintenanceGate, 5000);
  Result := (WaitResult = 0) or (WaitResult = $80);
  if not Result then begin
    CloseHandle(MaintenanceGate);
    MaintenanceGate := 0;
  end;
end;

function Executable: String;
begin Result := ExpandConstant('{app}\Shellmate.exe'); end;

function FileIsFree: Boolean;
var Handle: THandle;
begin
  Result := True;
  if not FileExists(Executable) then exit;
  // Read and write access, no sharing: a running image or an inaccessible file must block maintenance.
  Handle := CreateFileW(Executable, $C0000000, 0, 0, 3, 0, 0);
  Result := Handle <> THandle(-1);
  if Result then CloseHandle(Handle);
end;

function EnsureStopped(Silent: Boolean): Boolean;
var ExitCode: Integer; Started: Boolean;
begin
  Result := FileIsFree;
  if Result or Silent then exit;
  // This private command only requests the existing confirmation; it never kills a process.
  Started := Exec(Executable, '--quit-for-maintenance', '', SW_HIDE, ewWaitUntilTerminated, ExitCode);
  if Started then Log(Format('Quit request returned %d', [ExitCode]));
  Result := FileIsFree;
  while not Result do begin
    if SuppressibleMsgBox(CustomMessage('CloseShellmate'), mbInformation,
      MB_RETRYCANCEL, IDCANCEL) <> IDRETRY then exit;
    Result := FileIsFree;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not AcquireMaintenance then Result := CustomMessage('MaintenanceBusy')
  else if not EnsureStopped(WizardSilent) then Result := CustomMessage('StillRunning');
  if Result <> '' then ReleaseMaintenance;
end;

function ShortcutTargetsThisInstall(const Filename: String): Boolean;
var Shell, Folder, Item, Link: Variant;
begin
  Result := False;
  if not FileExists(Filename) then exit;
  try
    // WScript.Shell.TargetPath loses characters outside the system ANSI code page.
    // Explorer's ShellLinkObject preserves Unicode paths, including Chinese user names.
    Shell := CreateOleObject('Shell.Application');
    Folder := Shell.NameSpace(ExtractFileDir(Filename));
    Item := Folder.ParseName(ExtractFileName(Filename));
    Link := Item.GetLink;
    Result := CompareText(Link.Path, Executable) = 0;
  except
    Log('Could not read shortcut; preserving: ' + Filename);
  end;
end;

function MayWriteShortcut(Filename: String): Boolean;
begin
  Result := (not FileExists(Filename)) or ShortcutTargetsThisInstall(Filename);
  if not Result then Log('Preserving shortcut to another application: ' + Filename);
end;

procedure RemoveOwnedShortcut(Filename: String);
begin
  if ShortcutTargetsThisInstall(Filename) then
    if not DeleteFile(Filename) then Log('Could not remove shortcut: ' + Filename);
end;

procedure RemoveOwnedMenu(Verb: String);
var Key, Owner, Target: String;
begin
  Key := 'Software\Classes\' + Verb + '\shell\Shellmate';
  if RegQueryStringValue(HKCU, Key, 'ShellmateOwner', Owner) and
    RegQueryStringValue(HKCU, Key, 'ShellmateExecutable', Target) then
    if (Owner = MenuOwner) and (CompareText(Target, Executable) = 0) then
      if not RegDeleteKeyIncludingSubkeys(HKCU, Key) then Log('Could not remove context menu: ' + Key);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    if not WizardIsTaskSelected('desktopicon') then
      RemoveOwnedShortcut(ExpandConstant('{userdesktop}\Shellmate.lnk'));
    // Release before the optional launch on the finish page.
    ReleaseMaintenance;
  end;
end;

procedure DeinitializeSetup;
begin ReleaseMaintenance; end;

function InitializeUninstall: Boolean;
begin
  Result := AcquireMaintenance;
  if not Result then begin
    SuppressibleMsgBox(CustomMessage('MaintenanceBusy'), mbError, MB_OK, IDOK);
    exit;
  end;
  Result := EnsureStopped(UninstallSilent);
  if not Result then begin
    ReleaseMaintenance;
    SuppressibleMsgBox(CustomMessage('StillRunning'), mbError, MB_OK, IDOK);
  end;
end;

procedure InitializeUninstallProgressForm;
begin UninstallProgressForm.StatusLabel.Caption := CustomMessage('KeepData'); end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then begin
    RemoveOwnedShortcut(ExpandConstant('{userprograms}\Shellmate.lnk'));
    RemoveOwnedShortcut(ExpandConstant('{userdesktop}\Shellmate.lnk'));
    RemoveOwnedMenu('Directory');
    RemoveOwnedMenu('Directory\Background');
    RemoveOwnedMenu('Drive');
    SHChangeNotify($08000000, 0, 0, 0);
  end;
end;

procedure DeinitializeUninstall;
begin ReleaseMaintenance; end;
