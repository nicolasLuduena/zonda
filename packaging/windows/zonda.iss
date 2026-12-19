#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

#ifndef SourceDir
  #define SourceDir "dist"
#endif

#ifndef OutputDir
  #define OutputDir "out"
#endif

[Setup]
AppId={{9F6C3E18-4D2B-4B7A-9C1E-7A4D8F2E5B01}
AppName=Zonda
AppVersion={#MyAppVersion}
AppVerName=Zonda {#MyAppVersion}
AppPublisher=Zonda
DefaultDirName={autopf}\Zonda
DefaultGroupName=Zonda
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename=Zonda-Setup-{#MyAppVersion}-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
CloseApplicationsFilter=*.exe,*.dll
UninstallDisplayIcon={app}\Zonda.exe

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"

[Files]
Source: "{#SourceDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Zonda"; Filename: "{app}\Zonda.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Zonda"; Filename: "{app}\Zonda.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\Zonda.exe"; Description: "{cm:LaunchProgram,Zonda}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\zonda.exe"; Parameters: "daemon stop"; Flags: runhidden; RunOnceId: "StopZondad"

[Code]
procedure CurStepChanged(CurStep: TSetupStep);
var
  ZondaCli: String;
  ResultCode: Integer;
begin
  if CurStep = ssInstall then
  begin
    ZondaCli := ExpandConstant('{app}\zonda.exe');
    if FileExists(ZondaCli) then
    begin
      Exec(ZondaCli, 'daemon stop', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    end;
  end;
end;
