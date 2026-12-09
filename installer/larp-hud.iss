; larp-hud setup (Inno Setup 6). Build it with installer\build.ps1, which
; passes AppVersion, AppExe and PawnIOSetup on the command line.

#ifndef AppVersion
  #error AppVersion is not defined; build with installer\build.ps1
#endif
#ifndef AppExe
  #define AppExe "..\target\release\larp-hud.exe"
#endif
#ifndef PawnIOSetup
  #define PawnIOSetup "..\target\installer-deps\PawnIO_setup.exe"
#endif

[Setup]
; Never change AppId: upgrades and uninstall find the installed copy by it.
AppId={{6F3C2A8E-4D1B-4E7A-9C55-2B8F0D9A1E47}
AppName=larp-hud
AppVersion={#AppVersion}
AppVerName=larp-hud {#AppVersion}
AppPublisher=larp-hud
AppPublisherURL=https://github.com/coelhomarcus/larp-hud
AppSupportURL=https://github.com/coelhomarcus/larp-hud/issues
DefaultDirName={autopf}\larp-hud
DefaultGroupName=larp-hud
DisableProgramGroupPage=yes
; Installing the PawnIO driver needs administrator rights.
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
; Matches the single-instance mutex in src/win.rs: setup asks to close it.
AppMutex=Local\larp-hud-single-instance
CloseApplications=yes
OutputDir=..\target\installer
OutputBaseFilename=larp-hud-setup-{#AppVersion}
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\larp-hud.exe
UninstallDisplayName=larp-hud
VersionInfoVersion={#AppVersion}
VersionInfoProductName=larp-hud
VersionInfoDescription=larp-hud setup
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "elevated"; Description: "Always run as administrator, without a UAC prompt (enables FPS and CPU temperature)"; GroupDescription: "Administrator rights:"
Name: "pawnio"; Description: "Install the PawnIO driver to show the CPU temperature (signed, from pawnio.eu)"; GroupDescription: "CPU temperature:"
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#AppExe}"; DestDir: "{app}"; DestName: "larp-hud.exe"; Flags: ignoreversion
; The official, unmodified PawnIO setup; extracted only when it will be run.
Source: "{#PawnIOSetup}"; DestDir: "{tmp}"; Flags: dontcopy

[Icons]
Name: "{autoprograms}\larp-hud"; Filename: "{app}\larp-hud.exe"
Name: "{autodesktop}\larp-hud"; Filename: "{app}\larp-hud.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\larp-hud.exe"; Description: "{cm:LaunchProgram,larp-hud}"; Flags: nowait postinstall skipifsilent

[Code]
const
  PawnIOKey = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  ErrorSuccessRebootRequired = 3010;

  { Task Scheduler constants (taskschd.h). }
  TaskPrefix = 'larp-hud-';
  TASK_ACTION_EXEC = 0;
  TASK_CREATE_OR_UPDATE = 6;
  TASK_LOGON_INTERACTIVE_TOKEN = 3;
  TASK_RUNLEVEL_HIGHEST = 1;
  TASK_INSTANCES_IGNORE_NEW = 2;
  TASK_ENUM_HIDDEN = 1;

var
  RebootNeeded: Boolean;

{ PawnIO 2.0.0 or newer is required by the embedded modules. }
function PawnIOInstalled: Boolean;
var
  Version: String;
  Packed: Int64;
begin
  Result := RegQueryStringValue(HKLM64, PawnIOKey, 'DisplayVersion', Version)
    and StrToVersion(Version, Packed)
    and (ComparePackedVersion(Packed, PackVersionComponents(2, 0, 0, 0)) >= 0);
end;

procedure InstallPawnIO;
var
  ResultCode: Integer;
begin
  if PawnIOInstalled then
    Exit;
  if IsArm64 then
  begin
    Log('PawnIO skipped: no CPU temperature modules exist for ARM64.');
    Exit;
  end;
  WizardForm.StatusLabel.Caption := 'Installing the PawnIO driver...';
  ExtractTemporaryFile('PawnIO_setup.exe');
  if not Exec(ExpandConstant('{tmp}\PawnIO_setup.exe'), '-install -silent', '', SW_HIDE,
    ewWaitUntilTerminated, ResultCode) then
    ResultCode := -1;
  Log(Format('PawnIO setup exit code: %d', [ResultCode]));
  if ResultCode = ErrorSuccessRebootRequired then
    RebootNeeded := True
  else if ResultCode <> 0 then
    SuppressibleMsgBox('The PawnIO driver could not be installed (code ' + IntToStr(ResultCode) + ').' + #13#10#13#10 +
      'larp-hud works without it, but the CPU temperature will not be shown. You can install PawnIO later from https://pawnio.eu.',
      mbInformation, MB_OK, IDOK);
end;

{ "Always run as administrator": a per-user scheduled task that starts
  larp-hud with the highest privileges. When larp-hud.exe starts without
  admin rights it runs this task and exits (src/win.rs), so the elevated
  copy starts without a UAC prompt. The name must match
  win::elevated_task_name. }
function ElevatedTaskName: String;
begin
  Result := TaskPrefix + GetUserNameString;
end;

procedure RegisterElevatedTask;
var
  Service, Definition, Action: Variant;
begin
  try
    Service := CreateOleObject('Schedule.Service');
    Service.Connect();
    Definition := Service.NewTask(0);
    Definition.RegistrationInfo.Description := 'Starts larp-hud with administrator rights, without a UAC prompt.';
    Definition.Principal.LogonType := TASK_LOGON_INTERACTIVE_TOKEN;
    Definition.Principal.RunLevel := TASK_RUNLEVEL_HIGHEST;
    { An overlay runs for days, on battery too, at normal priority. }
    Definition.Settings.ExecutionTimeLimit := 'PT0S';
    Definition.Settings.DisallowStartIfOnBatteries := False;
    Definition.Settings.StopIfGoingOnBatteries := False;
    Definition.Settings.MultipleInstances := TASK_INSTANCES_IGNORE_NEW;
    Definition.Settings.Priority := 4;
    Definition.Settings.AllowDemandStart := True;
    Action := Definition.Actions.Create(TASK_ACTION_EXEC);
    Action.Path := ExpandConstant('{app}\larp-hud.exe');
    Action.Arguments := '--from-task';
    Action.WorkingDirectory := ExpandConstant('{app}');
    { No user and password: the task runs as the user who installs. They
      must be Unassigned (VT_EMPTY); the Task Scheduler rejects Null. }
    Service.GetFolder('\').RegisterTaskDefinition(ElevatedTaskName, Definition, TASK_CREATE_OR_UPDATE,
      Unassigned, Unassigned, TASK_LOGON_INTERACTIVE_TOKEN);
    Log('Registered the scheduled task ' + ElevatedTaskName);
  except
    Log('Could not register the elevated task: ' + GetExceptionMessage);
    SuppressibleMsgBox('larp-hud could not be set to run as administrator.' + #13#10#13#10 +
      'Use "Restart as administrator" in the tray menu instead.', mbInformation, MB_OK, IDOK);
  end;
end;

{ Removes the elevated tasks; all users' on uninstall, only the current
  user's when the option is unticked on an upgrade. }
procedure DeleteElevatedTasks(AllUsers: Boolean);
var
  Folder, Tasks: Variant;
  Names: TArrayOfString;
  Name: String;
  I: Integer;
begin
  try
    Folder := CreateOleObject('Schedule.Service');
    Folder.Connect();
    Folder := Folder.GetFolder('\');
    Tasks := Folder.GetTasks(TASK_ENUM_HIDDEN);
    SetArrayLength(Names, 0);
    for I := 1 to Tasks.Count do
    begin
      Name := Tasks.Item(I).Name;
      if (AllUsers and (Pos(TaskPrefix, Name) = 1)) or (Name = ElevatedTaskName) then
      begin
        SetArrayLength(Names, GetArrayLength(Names) + 1);
        Names[GetArrayLength(Names) - 1] := Name;
      end;
    end;
    for I := 0 to GetArrayLength(Names) - 1 do
    begin
      Folder.DeleteTask(Names[I], 0);
      Log('Deleted the scheduled task ' + Names[I]);
    end;
  except
    Log('Could not delete the elevated tasks: ' + GetExceptionMessage);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if WizardIsTaskSelected('pawnio') then
      InstallPawnIO;
    if WizardIsTaskSelected('elevated') then
      RegisterElevatedTask
    else
      DeleteElevatedTasks(False);
  end;
end;

function NeedRestart: Boolean;
begin
  Result := RebootNeeded;
end;

{ PawnIO is left installed: other tools (LibreHardwareMonitor, FanControl...)
  share it, and it has its own entry in Installed apps. The settings in
  %LOCALAPPDATA%\larp-hud are kept too. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
  begin
    RegDeleteValue(HKCU, RunKey, 'larp-hud');
    DeleteElevatedTasks(True);
  end;
end;
