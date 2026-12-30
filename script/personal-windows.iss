[Setup]
AppId={{B8F3C9E1-7A42-4D56-9E1B-2C8A5F4D9E31}
AppName=Zed Personal
AppVerName=Zed Personal {#Version}
AppPublisher=J3vb (Personal Zed Fork)
DefaultGroupName=Zed Personal
DisableProgramGroupPage=yes
DisableReadyPage=yes
AllowNoIcons=yes
OutputDir={#OutputDir}
OutputBaseFilename={#AppSetupName}
Compression=lzma
SolidCompression=yes
UninstallLogMode=append
AppMutex=Zed-Personal-Instance-Mutex
SetupMutex=Zed-Personal-Setup-Mutex
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\ZedPersonal.exe
ChangesEnvironment=true
MinVersion=10.0.16299
AppVersion={#Version}
VersionInfoVersion={#Version}
WizardStyle=modern
CloseApplications=force
DefaultDirName={localappdata}\Programs\Zed Personal
PrivilegesRequired=lowest
ArchitecturesAllowed={#InnoArch}
ArchitecturesInstallIn64BitMode={#InnoArch}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[UninstallDelete]
Type: filesandordirs; Name: "{app}\x64"
Type: filesandordirs; Name: "{app}\arm64"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked
Name: "addtopath"; Description: "Add zed-personal CLI to PATH"; GroupDescription: "Other:"; Flags: unchecked

[Files]
Source: "{#StagingDir}\ZedPersonal.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\bin\zed-personal.exe"; DestDir: "{app}\bin"; Flags: ignoreversion
Source: "{#StagingDir}\conpty.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\onnxruntime.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\sherpa-onnx-c-api.dll"; DestDir: "{app}"; Flags: ignoreversion
#ifexist StagingDir + "\x64\OpenConsole.exe"
Source: "{#StagingDir}\x64\OpenConsole.exe"; DestDir: "{app}\x64"; Flags: ignoreversion
#endif
#ifexist StagingDir + "\arm64\OpenConsole.exe"
Source: "{#StagingDir}\arm64\OpenConsole.exe"; DestDir: "{app}\arm64"; Flags: ignoreversion
#endif

[Icons]
Name: "{group}\Zed Personal"; Filename: "{app}\ZedPersonal.exe"; AppUserModelID: "J3vb.Zed.Personal"
Name: "{autodesktop}\Zed Personal"; Filename: "{app}\ZedPersonal.exe"; Tasks: desktopicon; AppUserModelID: "J3vb.Zed.Personal"

[Run]
Filename: "{app}\ZedPersonal.exe"; Description: "Launch Zed Personal"; Flags: nowait postinstall skipifsilent

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{code:AddToPath|{app}\bin}"; Tasks: addtopath; Check: NeedsAddToPath(ExpandConstant('{app}\bin'))
; Zed adds this itself, see "Open Zed when Windows starts" on the My PCs page.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Zed-Personal"; Flags: dontcreatekey uninsdeletevalue

[Code]
procedure Explode(var Dest: TArrayOfString; Text: String; Separator: String);
var
  i, p: Integer;
begin
  i := 0;
  repeat
    SetArrayLength(Dest, i + 1);
    p := Pos(Separator, Text);
    if p > 0 then begin
      Dest[i] := Copy(Text, 1, p - 1);
      Text := Copy(Text, p + Length(Separator), Length(Text));
      i := i + 1;
    end else begin
      Dest[i] := Text;
      Text := '';
    end;
  until Length(Text) = 0;
end;

function NeedsAddToPath(path: string): boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', OrigPath) then begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + path + ';', ';' + OrigPath + ';') = 0;
end;

function AddToPath(path: string): string;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', OrigPath) or (Length(OrigPath) = 0) then begin
    Result := path;
    exit;
  end;
  if OrigPath[Length(OrigPath)] = ';' then
    Result := OrigPath + path
  else
    Result := OrigPath + ';' + path;
end;

// Zed quits before it starts an update, so reopen it here, also when the update failed.
procedure DeinitializeSetup();
var
  RelaunchPath: string;
  ResultCode: Integer;
begin
  RelaunchPath := ExpandConstant('{param:RELAUNCH}');
  if (RelaunchPath <> '') and FileExists(RelaunchPath) then begin
    Exec(RelaunchPath, '', '', SW_SHOWNORMAL, ewNoWait, ResultCode);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path: string;
  InstalledPath: string;
  Parts: TArrayOfString;
  NewPath: string;
  i: Integer;
begin
  if CurUninstallStep <> usUninstall then begin
    exit;
  end;
  if not RegQueryStringValue(HKCU, 'Environment', 'Path', Path) then begin
    exit;
  end;
  NewPath := '';
  InstalledPath := ExpandConstant('{app}\bin');
  Explode(Parts, Path, ';');
  for i := 0 to GetArrayLength(Parts) - 1 do begin
    if (Length(Parts[i]) > 0) and (CompareText(Parts[i], InstalledPath) <> 0) then begin
      if Length(NewPath) > 0 then
        NewPath := NewPath + ';';
      NewPath := NewPath + Parts[i];
    end;
  end;
  RegWriteExpandStringValue(HKCU, 'Environment', 'Path', NewPath);
end;
