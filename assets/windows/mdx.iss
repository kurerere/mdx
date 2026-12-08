#ifndef AppVersion
  #define AppVersion "0.1.5"
#endif
#ifndef AppVersionNumeric
  #define AppVersionNumeric "0.1.5.0"
#endif
#ifndef AppBinary
  #define AppBinary "..\..\target\release\mdx.exe"
#endif
#ifndef AppIcon
  #define AppIcon "..\icon.ico"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "mdx-setup"
#endif
#ifndef AppArch
  #define AppArch "x64compatible"
#endif

[Setup]
AppId={{8E6B3C7A-4F2D-4A91-9B5E-7C1D2E3F4A5B}
AppName=mdx
AppVersion={#AppVersion}
AppVerName=mdx {#AppVersion}
AppPublisher=kurerere
AppPublisherURL=https://github.com/kurerere/mdx
AppSupportURL=https://github.com/kurerere/mdx/issues
AppUpdatesURL=https://github.com/kurerere/mdx/releases
DefaultDirName={autopf}\mdx
DefaultGroupName=mdx
DisableProgramGroupPage=yes
AllowNoIcons=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed={#AppArch}
ArchitecturesInstallIn64BitMode={#AppArch}
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#AppIcon}
UninstallDisplayIcon={app}\mdx.exe
UninstallDisplayName=mdx
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ShowLanguageDialog=auto
MinVersion=10.0
ChangesAssociations=yes
ChangesEnvironment=yes
CloseApplications=yes
CloseApplicationsFilter=mdx.exe
RestartApplications=yes
VersionInfoVersion={#AppVersionNumeric}
VersionInfoCompany=kurerere
VersionInfoDescription=mdx Setup
VersionInfoProductName=mdx
VersionInfoProductVersion={#AppVersionNumeric}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
#ifdef HasChineseSimplified
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
#endif

[CustomMessages]
english.TaskDesktopIcon=Create a desktop shortcut
english.TaskAssociateMd=Register mdx for .md and .markdown files
english.TaskContextMenu=Add "Open with mdx" to Explorer context menu for Markdown files
english.TaskAddToPath=Add mdx to PATH (run "mdx" from terminal)
english.OpenWithMdx=Open with mdx
english.LaunchApp=Launch mdx
english.GroupIntegration=System integration:
#ifdef HasChineseSimplified
chinesesimplified.TaskDesktopIcon=创建桌面快捷方式
chinesesimplified.TaskAssociateMd=注册 .md 与 .markdown 文件关联
chinesesimplified.TaskContextMenu=为 Markdown 文件添加“使用 mdx 打开”右键菜单
chinesesimplified.TaskAddToPath=将 mdx 加入 PATH（支持在终端直接运行 mdx）
chinesesimplified.OpenWithMdx=使用 mdx 打开
chinesesimplified.LaunchApp=启动 mdx
chinesesimplified.GroupIntegration=系统集成:
#endif

[Tasks]
Name: "desktopicon"; Description: "{cm:TaskDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "associate_md"; Description: "{cm:TaskAssociateMd}"; GroupDescription: "{cm:GroupIntegration}"
Name: "contextmenu"; Description: "{cm:TaskContextMenu}"; GroupDescription: "{cm:GroupIntegration}"
Name: "addtopath"; Description: "{cm:TaskAddToPath}"; GroupDescription: "{cm:GroupIntegration}"

[Files]
Source: "{#AppBinary}"; DestDir: "{app}"; DestName: "mdx.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\mdx"; Filename: "{app}\mdx.exe"
Name: "{autodesktop}\mdx"; Filename: "{app}\mdx.exe"; Tasks: desktopicon

[Registry]
; App Paths (allows running mdx.exe via Win+R / ShellExecute)
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\mdx.exe"; ValueType: string; ValueName: ""; ValueData: "{app}\mdx.exe"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Microsoft\Windows\CurrentVersion\App Paths\mdx.exe"; ValueType: string; ValueName: "Path"; ValueData: "{app}"

; File associations (matches src/default_editor.rs)
Root: HKA; Subkey: "Software\Classes\mdx.Markdown"; ValueType: string; ValueName: ""; ValueData: "Markdown Document"; Flags: uninsdeletekey; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\mdx.Markdown"; ValueType: string; ValueName: "FriendlyTypeName"; ValueData: "Markdown Document"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\mdx.Markdown\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\mdx.exe"",0"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\mdx.Markdown\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\mdx.exe"" ""%1"""; Tasks: associate_md

Root: HKA; Subkey: "Software\Classes\Applications\mdx.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "mdx"; Flags: uninsdeletekey; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Applications\mdx.exe\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\mdx.exe"",0"; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Applications\mdx.exe\SupportedTypes"; ValueType: string; ValueName: ".md"; ValueData: ""; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Applications\mdx.exe\SupportedTypes"; ValueType: string; ValueName: ".markdown"; ValueData: ""; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\Applications\mdx.exe\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\mdx.exe"" ""%1"""; Tasks: associate_md

Root: HKA; Subkey: "Software\Classes\.md\OpenWithProgids"; ValueType: string; ValueName: "mdx.Markdown"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate_md
Root: HKA; Subkey: "Software\Classes\.markdown\OpenWithProgids"; ValueType: string; ValueName: "mdx.Markdown"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate_md

Root: HKA; Subkey: "Software\mdx"; Flags: uninsdeletekeyifempty; Tasks: associate_md
Root: HKA; Subkey: "Software\mdx\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "mdx"; Flags: uninsdeletekey; Tasks: associate_md
Root: HKA; Subkey: "Software\mdx\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Markdown editor and previewer"; Tasks: associate_md
Root: HKA; Subkey: "Software\mdx\Capabilities\FileAssociations"; ValueType: string; ValueName: ".md"; ValueData: "mdx.Markdown"; Tasks: associate_md
Root: HKA; Subkey: "Software\mdx\Capabilities\FileAssociations"; ValueType: string; ValueName: ".markdown"; ValueData: "mdx.Markdown"; Tasks: associate_md
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "mdx"; ValueData: "Software\mdx\Capabilities"; Flags: uninsdeletevalue; Tasks: associate_md

; Explorer context menu
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.md\shell\mdx"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenWithMdx}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.md\shell\mdx"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\mdx.exe"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.md\shell\mdx\command"; ValueType: string; ValueName: ""; ValueData: """{app}\mdx.exe"" ""%1"""; Tasks: contextmenu

Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.markdown\shell\mdx"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenWithMdx}"; Flags: uninsdeletekey; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.markdown\shell\mdx"; ValueType: string; ValueName: "Icon"; ValueData: """{app}\mdx.exe"",0"; Tasks: contextmenu
Root: HKA; Subkey: "Software\Classes\SystemFileAssociations\.markdown\shell\mdx\command"; ValueType: string; ValueName: ""; ValueData: """{app}\mdx.exe"" ""%1"""; Tasks: contextmenu

[UninstallDelete]
Type: files; Name: "{app}\mdx.old.exe"
Type: files; Name: "{app}\.mdx-update-new.exe"

[Run]
Filename: "{app}\mdx.exe"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\mdx.exe"; Flags: nowait skipifnotsilent runasoriginaluser; Check: ShouldAutoRelaunch

[Code]
function CmdLineParamExists(const Value: string): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), Value) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function ShouldAutoRelaunch: Boolean;
begin
  Result := CmdLineParamExists('/RELAUNCH');
end;

function NormalizePathEntry(S: string): string;
begin
  Result := Trim(S);
  while (Length(Result) > 0) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
  Result := Uppercase(Result);
end;

procedure GetEnvRegLocation(var RootKey: Integer; var SubKey: string);
begin
  if IsAdminInstallMode then
  begin
    RootKey := HKEY_LOCAL_MACHINE;
    SubKey := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  end
  else
  begin
    RootKey := HKEY_CURRENT_USER;
    SubKey := 'Environment';
  end;
end;

procedure EnvAddPath(PathToAdd: string);
var
  RootKey: Integer;
  SubKey: string;
  CurrentPath: string;
  Remaining: string;
  Entry: string;
  TargetNorm: string;
  SepPos: Integer;
begin
  GetEnvRegLocation(RootKey, SubKey);
  if not RegQueryStringValue(RootKey, SubKey, 'Path', CurrentPath) then
    CurrentPath := '';

  TargetNorm := NormalizePathEntry(PathToAdd);
  if TargetNorm = '' then
    Exit;

  Remaining := CurrentPath;
  while Length(Remaining) > 0 do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos = 0 then
    begin
      Entry := Remaining;
      Remaining := '';
    end
    else
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end;

    if NormalizePathEntry(Entry) = TargetNorm then
      Exit;
  end;

  CurrentPath := Trim(CurrentPath);
  while (Length(CurrentPath) > 0) and (CurrentPath[Length(CurrentPath)] = ';') do
    Delete(CurrentPath, Length(CurrentPath), 1);

  if CurrentPath = '' then
    CurrentPath := PathToAdd
  else
    CurrentPath := CurrentPath + ';' + PathToAdd;

  RegWriteExpandStringValue(RootKey, SubKey, 'Path', CurrentPath);
end;

procedure EnvRemovePath(PathToRemove: string);
var
  RootKey: Integer;
  SubKey: string;
  CurrentPath: string;
  Remaining: string;
  Entry: string;
  NewPath: string;
  TargetNorm: string;
  SepPos: Integer;
  Changed: Boolean;
begin
  GetEnvRegLocation(RootKey, SubKey);
  if not RegQueryStringValue(RootKey, SubKey, 'Path', CurrentPath) then
    Exit;

  TargetNorm := NormalizePathEntry(PathToRemove);
  if TargetNorm = '' then
    Exit;

  NewPath := '';
  Changed := False;
  Remaining := CurrentPath;
  while Length(Remaining) > 0 do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos = 0 then
    begin
      Entry := Remaining;
      Remaining := '';
    end
    else
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end;

    if NormalizePathEntry(Entry) = TargetNorm then
    begin
      Changed := True;
    end
    else if Trim(Entry) <> '' then
    begin
      if NewPath = '' then
        NewPath := Entry
      else
        NewPath := NewPath + ';' + Entry;
    end;
  end;

  if Changed then
    RegWriteExpandStringValue(RootKey, SubKey, 'Path', NewPath);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    EnvAddPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    EnvRemovePath(ExpandConstant('{app}'));
end;
