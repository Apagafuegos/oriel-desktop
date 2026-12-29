; The installer for Windows, for one user and without administrator rights.
; Only passkeys in Windows need them, once. See package.ps1 for what comes first.
;   iscc /DVersion=0.1.0 /DThumbprint=… packaging\windows\oriel.iss
#define Root SourcePath + "..\.."

[Setup]
AppId=com.oriel.desktop
AppName=Oriel
AppVersion={#Version}
AppPublisher=Apagafuegos
AppPublisherURL=https://github.com/Apagafuegos/oriel-desktop
DefaultDirName={localappdata}\Programs\Oriel
DisableProgramGroupPage=yes
DisableDirPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
WizardStyle=modern
SetupIconFile=oriel.ico
UninstallDisplayIcon={app}\oriel-desktop.exe
OutputDir={#Root}\dist
OutputBaseFilename=oriel-desktop-{#Version}-windows-x86_64

[Tasks]
Name: "passkeys"; Description: "Use Oriel for passkeys in Windows (an administrator has to allow it once)"; MinVersion: 10.0.26100

[Files]
Source: "{#Root}\target\release\oriel-desktop.exe"; DestDir: "{app}"
Source: "{#Root}\target\release\oriel-nm-host.exe"; DestDir: "{app}"
Source: "{#Root}\LICENSE"; DestDir: "{app}"
Source: "{#Root}\target\package\oriel.msix"; DestDir: "{app}"
Source: "{#Root}\target\package\oriel.cer"; DestDir: "{app}"

[Icons]
Name: "{autoprograms}\Oriel"; Filename: "{app}\oriel-desktop.exe"; AppUserModelID: "com.oriel.desktop"

[Run]
Filename: "{app}\oriel-desktop.exe"; Description: "{cm:LaunchProgram,Oriel}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\oriel-desktop.exe"; Parameters: "--unregister-browsers"; RunOnceId: "browsers"

[Code]
const
  Package = 'Apagafuegos.Oriel';
  Trusted = 'SOFTWARE\Microsoft\SystemCertificates\TrustedPeople\Certificates\{#Thumbprint}';

function PowerShell(Command: String): Boolean;
var
  Code: Integer;
begin
  Result := Exec(ExpandConstant('{sysnative}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' + Command + '"',
    '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

{ Windows asks an administrator, unless there is nothing to do. }
function Certutil(Parameters: String): Boolean;
var
  Code: Integer;
begin
  Result := ShellExec('runas', ExpandConstant('{sysnative}\certutil.exe'), Parameters,
    '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0);
end;

function IsTrusted: Boolean;
begin
  Result := RegKeyExists(HKLM64, Trusted);
end;

procedure AddPackage;
var
  Folder: String;
begin
  if not IsTrusted then begin
    { Nobody would see the question. }
    if WizardSilent and (ExpandConstant('{param:passkeys|0}') <> '1') then
      exit;
    Certutil('-f -addstore TrustedPeople "' + ExpandConstant('{app}\oriel.cer') + '"');
  end;
  Folder := ExpandConstant('{app}');
  StringChangeEx(Folder, '''', '''''', True);
  if not (IsTrusted and PowerShell('$ErrorActionPreference = ''Stop''; Add-AppxPackage -ForceUpdateFromAnyVersion ' +
    '-Path ''' + Folder + '\oriel.msix'' -ExternalLocation ''' + Folder + '''')) then
    SuppressibleMsgBox('Windows did not accept Oriel for passkeys. Everything else works. ' +
      'To try again, run this installer once more.', mbInformation, MB_OK, IDOK);
end;

procedure RemovePackage;
begin
  PowerShell('Get-AppxPackage ' + Package + ' | Remove-AppxPackage');
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  { Older versions of Windows know no such apps. }
  if (CurStep <> ssPostInstall) or (GetWindowsVersion and $FFFF < 26100) then
    exit;
  if WizardIsTaskSelected('passkeys') then
    AddPackage
  else
    RemovePackage;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  { After the app has told Windows and the browsers that it goes. }
  if CurUninstallStep <> usPostUninstall then
    exit;
  RemovePackage;
  if IsTrusted and not UninstallSilent then
    Certutil('-delstore TrustedPeople {#Thumbprint}');
end;
