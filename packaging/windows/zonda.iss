; Inno Setup 6 installer script for Zonda (Windows x64).
; Invoked by packaging/windows/stage-bundle.py --installer <path>:
;   ISCC.exe /DMyAppVersion=<ver> /DStageDir=<stage> /DIconFile=<ico> /DVcRedistFile=<vc_redist.x64.exe>
;     /DVcRedistMinMajor=<maj> /DVcRedistMinMinor=<min> /O<dir> /F<base> zonda.iss

#ifndef MyAppVersion
  #error "MyAppVersion must be defined (e.g. /DMyAppVersion=0.5.0)"
#endif
#ifndef StageDir
  #error "StageDir must be defined"
#endif
#ifndef IconFile
  #error "IconFile must be defined"
#endif
#ifndef VcRedistFile
  #error "VcRedistFile must be defined (path to Microsoft-signed vc_redist.x64.exe)"
#endif
#ifndef VcRedistMinMajor
  #error "VcRedistMinMajor must be defined (major version of VcRedistFile)"
#endif
#ifndef VcRedistMinMinor
  #error "VcRedistMinMinor must be defined (minor version of VcRedistFile)"
#endif
#define VcRedistSha256 GetSHA256OfFile(VcRedistFile)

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
Source: "{#VcRedistFile}"; DestDir: "{tmp}"; DestName: "vc_redist.x64.exe"; Flags: dontcopy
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
const
  VC_REDIST_REG_KEY = 'SOFTWARE\Microsoft\VisualStudio\14.0\VC\Runtimes\x64';
  VC_REDIST_URL = 'https://aka.ms/vc14/vc_redist.x64.exe';
  VC_REDIST_SHA256 = '{#VcRedistSha256}';
  VC_REDIST_MIN_MAJOR = {#VcRedistMinMajor};
  VC_REDIST_MIN_MINOR = {#VcRedistMinMinor};
  WIN_ERROR_CANCELLED = 1223;
  MSI_ERROR_PRODUCT_VERSION = 1638;
  MSI_ERROR_SUCCESS_REBOOT_REQUIRED = 3010;
  PROCESS_STILL_ACTIVE = 259;

var
  // Setup discards PrepareToInstall's NeedsRestart when it returns '', so NeedRestart reports this.
  VcRedistNeedsRestart: Boolean;

function IsVcRedistInstalled(): Boolean;
var
  Installed: Cardinal;
  Major: Cardinal;
  Minor: Cardinal;
begin
  Result := False;
  if not FileExists(ExpandConstant('{sys}\vcruntime140.dll')) or
    not FileExists(ExpandConstant('{sys}\vcruntime140_1.dll')) or
    not FileExists(ExpandConstant('{sys}\msvcp140.dll')) then
    Exit;

  if not RegQueryDWordValue(HKLM64, VC_REDIST_REG_KEY, 'Installed', Installed) then
    Exit;
  if Installed <> 1 then
    Exit;

  if not RegQueryDWordValue(HKLM64, VC_REDIST_REG_KEY, 'Major', Major) then
    Exit;
  if not RegQueryDWordValue(HKLM64, VC_REDIST_REG_KEY, 'Minor', Minor) then
    Exit;

  Result := (Major > VC_REDIST_MIN_MAJOR) or
    ((Major = VC_REDIST_MIN_MAJOR) and (Minor >= VC_REDIST_MIN_MINOR));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  RedistPath: string;
  RedistParams: string;
  ResultCode: Integer;
begin
  Result := '';
  // packaging/windows/smoke-installer.ps1 reads this line.
  Log('Bundled vc_redist.x64.exe SHA-256: ' + VC_REDIST_SHA256);
  if IsVcRedistInstalled() then
  begin
    Log('Microsoft Visual C++ x64 Redistributable is already installed; skipping vc_redist.x64.exe.');
    Exit;
  end;

  Log('Microsoft Visual C++ x64 Redistributable is missing or outdated; extracting bundled vc_redist.x64.exe.');
  ExtractTemporaryFile('vc_redist.x64.exe');
  RedistPath := ExpandConstant('{tmp}\vc_redist.x64.exe');

  // Interactive installs show the prerequisite's own progress window; it never asks anything.
  if WizardSilent() then
    RedistParams := '/install /quiet /norestart'
  else
    RedistParams := '/install /passive /norestart';

  try
    if CompareText(GetSHA256OfFile(RedistPath), VC_REDIST_SHA256) <> 0 then
    begin
      Result :=
        'The extracted Microsoft Visual C++ x64 Redistributable installer is damaged or was modified.' + #13#10 + #13#10 +
        'Please download Zonda Setup again, or install the redistributable manually from:' + #13#10 +
        VC_REDIST_URL;
      Exit;
    end;

    if IsAdmin() then
    begin
      if not Exec(RedistPath, RedistParams, ExpandConstant('{sys}'), SW_SHOW, ewWaitUntilTerminated, ResultCode) then
      begin
        Result :=
          'Failed to launch the bundled Microsoft Visual C++ x64 Redistributable installer (' +
          SysErrorMessage(ResultCode) + ').' + #13#10 + #13#10 +
          'Please install the Microsoft Visual C++ Redistributable (x64) manually from:' + #13#10 +
          VC_REDIST_URL + #13#10 + #13#10 +
          'Then run Zonda Setup again.';
        Exit;
      end;
    end
    else
    begin
      // Per-user install (PrivilegesRequired=lowest): elevate only for vc_redist.x64.exe.
      if not ShellExec('runas', RedistPath, RedistParams, ExpandConstant('{sys}'), SW_SHOW, ewWaitUntilTerminated, ResultCode) then
      begin
        if ResultCode = WIN_ERROR_CANCELLED then
        begin
          Result :=
            'Administrator approval was declined while installing the required Microsoft Visual C++ x64 Redistributable.' + #13#10 + #13#10 +
            'Zonda cannot launch without the x64 Visual C++ runtime. Run Setup again and approve the prompt, or install it from:' + #13#10 +
            VC_REDIST_URL;
        end
        else
        begin
          Result :=
            'Failed to launch the bundled Microsoft Visual C++ x64 Redistributable installer with elevation (' +
            SysErrorMessage(ResultCode) + ').' + #13#10 + #13#10 +
            'Please install the Microsoft Visual C++ Redistributable (x64) manually from:' + #13#10 +
            VC_REDIST_URL + #13#10 + #13#10 +
            'Then run Zonda Setup again.';
        end;
        Exit;
      end;
    end;

    // With ewWaitUntilTerminated, ShellExec returns the child's exit code just like Exec. It leaves
    // PROCESS_STILL_ACTIVE when Windows gives it no process handle; the check below then decides.
    Log('vc_redist.x64.exe exited with code ' + IntToStr(ResultCode));
    if ResultCode = MSI_ERROR_SUCCESS_REBOOT_REQUIRED then
    begin
      VcRedistNeedsRestart := True;
      NeedsRestart := True;
    end
    else if (ResultCode <> 0) and (ResultCode <> MSI_ERROR_PRODUCT_VERSION) and
      (ResultCode <> PROCESS_STILL_ACTIVE) then
    begin
      Result :=
        'The Microsoft Visual C++ x64 Redistributable installer failed with exit code ' +
        IntToStr(ResultCode) + '.' + #13#10 + #13#10 +
        'Zonda requires the x64 Visual C++ runtime to launch. Please install it manually from:' + #13#10 +
        VC_REDIST_URL + #13#10 + #13#10 +
        'Then run Zonda Setup again.';
      Exit;
    end;

    if not IsVcRedistInstalled() then
    begin
      Result :=
        'The Microsoft Visual C++ x64 Redistributable is still not available after running the prerequisite installer.' + #13#10 + #13#10 +
        'Zonda requires the x64 Visual C++ runtime (VCRUNTIME140.dll) to launch. Please install it manually from:' + #13#10 +
        VC_REDIST_URL + #13#10 + #13#10 +
        'Then run Zonda Setup again.';
      Exit;
    end;

    Log('Verified Microsoft Visual C++ x64 Redistributable installation succeeded.');
  finally
    DeleteFile(RedistPath);
  end;
end;

function NeedRestart(): Boolean;
begin
  Result := VcRedistNeedsRestart;
end;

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
