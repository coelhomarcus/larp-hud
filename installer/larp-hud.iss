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

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('pawnio') then
    InstallPawnIO;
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
    RegDeleteValue(HKCU, RunKey, 'larp-hud');
end;
