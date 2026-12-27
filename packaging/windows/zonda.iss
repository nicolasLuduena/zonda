; Inno Setup 6 installer script for Zonda (Windows x64).
; Invoked by packaging/windows/stage-bundle.py --installer <path>:
;   ISCC.exe /DMyAppVersion=<ver> /DStageDir=<stage> /DIconFile=<ico> /O<dir> /F<base> zonda.iss

#ifndef MyAppVersion
  #error "MyAppVersion must be defined (e.g. /DMyAppVersion=0.5.0)"
#endif
#ifndef StageDir
  #error "StageDir must be defined"
#endif
#ifndef IconFile
  #error "IconFile must be defined"
#endif

[Setup]
AppId={{B6E14A4D-7E6B-4C94-9C43-4F0D573A8C11}
AppName=Zonda
AppVersion={#MyAppVersion}
AppPublisher=Zonda
AppPublisherURL=https://github.com/nicolasLuduena/zonda
AppSupportURL=https://github.com/nicolasLuduena/zonda
AppUpdatesURL=https://github.com/nicolasLuduena/zonda/releases
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\Zonda
DefaultGroupName=Zonda
DisableProgramGroupPage=yes
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\bin\zonda-ui.exe
UninstallDisplayName=Zonda
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
ChangesEnvironment=yes
OutputBaseFilename=Zonda-{#MyAppVersion}-windows-x64-setup

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "addtopath"; Description: "Add zonda CLI to user PATH"; GroupDescription: "Command-line tools:"

[Files]
Source: "{#StageDir}\bin\*"; DestDir: "{app}\bin"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#StageDir}\share\*"; DestDir: "{app}\share"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\Zonda"; Filename: "{app}\bin\zonda-ui.exe"; IconFilename: "{app}\bin\zonda-ui.exe"
Name: "{autodesktop}\Zonda"; Filename: "{app}\bin\zonda-ui.exe"; IconFilename: "{app}\bin\zonda-ui.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Classes\zonda"; ValueType: string; ValueName: ""; ValueData: "URL:Zonda Protocol"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\zonda"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKA; Subkey: "Software\Classes\zonda\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\bin\zonda-ui.exe,0"
Root: HKA; Subkey: "Software\Classes\zonda\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\bin\zonda-ui.exe"" ""%1"""

[Run]
Filename: "{app}\bin\zonda-ui.exe"; Description: "{cm:LaunchProgram,Zonda}"; Flags: nowait postinstall skipifsilent

[Code]
function NormalizePathEntry(const Entry: string): string;
begin
  Result := RemoveBackslashUnlessRoot(Trim(Entry));
end;

procedure AddDirToUserPath(const DirPath: string);
var
  CurrentPath: string;
  Remaining: string;
  Entry: string;
  NormTarget: string;
  SepPos: Integer;
  NewPath: string;
begin
  NormTarget := NormalizePathEntry(DirPath);
  if NormTarget = '' then
    Exit;

  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', CurrentPath) then
    CurrentPath := '';

  Remaining := CurrentPath;
  while Remaining <> '' do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;

    if CompareText(NormalizePathEntry(Entry), NormTarget) = 0 then
      Exit;
  end;

  if Trim(CurrentPath) = '' then
    NewPath := NormTarget
  else if CurrentPath[Length(CurrentPath)] = ';' then
    NewPath := CurrentPath + NormTarget
  else
    NewPath := CurrentPath + ';' + NormTarget;

  RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', NewPath);
end;

procedure RemoveDirFromUserPath(const DirPath: string);
var
  CurrentPath: string;
  Remaining: string;
  Entry: string;
  NormTarget: string;
  SepPos: Integer;
  NewPath: string;
  Removed: Boolean;
begin
  NormTarget := NormalizePathEntry(DirPath);
  if NormTarget = '' then
    Exit;

  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', CurrentPath) then
    Exit;

  Remaining := CurrentPath;
  NewPath := '';
  Removed := False;

  while Remaining <> '' do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;

    if CompareText(NormalizePathEntry(Entry), NormTarget) = 0 then
    begin
      Removed := True;
    end
    else if Trim(Entry) <> '' then
    begin
      if NewPath <> '' then
        NewPath := NewPath + ';';
      NewPath := NewPath + Entry;
    end;
  end;

  if Removed then
    RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', NewPath);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddDirToUserPath(ExpandConstant('{app}\bin'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveDirFromUserPath(ExpandConstant('{app}\bin'));
end;
