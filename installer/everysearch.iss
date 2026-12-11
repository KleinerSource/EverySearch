; EverySearch Windows Installer (Inno Setup 6.7.4+)
;
; Build from repo root via:
;   iscc /DAppVersion=0.1.0 /DSourceApp=..\target\release\everysearch.exe /DSourceCli=..\target\release\es.exe /O..\dist installer\everysearch.iss

#if Ver < EncodeVer(6,7,4)
  #error Inno Setup 6.7.4 or later is required
#endif

#ifndef AppVersion
  #define AppVersion "0.4.10"
#endif
#ifndef Arch
  #define Arch "x64"
#endif
#ifndef SourceApp
  #error Pass /DSourceApp=<path to everysearch.exe>
#endif
#ifndef SourceCli
  #error Pass /DSourceCli=<path to es.exe>
#endif

#define CleanVersion Copy(AppVersion, 1, Pos("-", AppVersion + "-") - 1)

[Setup]
AppId={{9E3A64C1-4E58-49E2-A193-4D7A7D560C18}
AppName=EverySearch
AppVersion={#AppVersion}
AppVerName=EverySearch {#AppVersion}
AppPublisher=EverySearch contributors
AppPublisherURL=https://github.com/KleinerSource/EverySearch
AppSupportURL=https://github.com/KleinerSource/EverySearch/issues
AppUpdatesURL=https://github.com/KleinerSource/EverySearch/releases
VersionInfoVersion={#CleanVersion}
VersionInfoProductName=EverySearch
VersionInfoDescription=EverySearch Global File Search Setup
DefaultDirName={autopf}\EverySearch
DisableProgramGroupPage=yes
DisableReadyPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
OutputBaseFilename=everysearch-{#AppVersion}-{#Arch}-setup
SetupIconFile=..\assets\everysearch.ico
UninstallDisplayIcon={app}\everysearch.exe
UninstallDisplayName=EverySearch
WizardStyle=modern dynamic
WizardSizePercent=100
Compression=lzma2/max
SolidCompression=yes
ChangesEnvironment=yes
CloseApplications=force
CloseApplicationsFilter=everysearch.exe,es.exe
RestartApplications=no

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "zhcn"; MessagesFile: "compiler:Default.isl,ChineseSimplified.isl"

[Messages]
en.SelectTasksLabel2=Select the additional tasks you would like Setup to perform while installing [name], then click Install.
zhcn.SelectTasksLabel2=选择安装 [name] 时希望执行的附加任务，然后点击“安装”。

[CustomMessages]
en.TaskAddToPath=Add es.exe installation folder to PATH
en.TaskAutoStart=Launch EverySearch silently in tray when Windows starts
en.TaskInstallService=Install EverySearchIndex service for NTFS $MFT & USN journal (Admin install only)
en.KeepSettings=Keep your EverySearch settings, filters and bookmarks for next time?
zhcn.TaskAddToPath=将 es.exe 安装目录添加到系统/用户 PATH 环境变量
zhcn.TaskAutoStart=Windows 启动时自动静默运行 EverySearch（最小化到托盘）
zhcn.TaskInstallService=安装 EverySearchIndex 后台服务以高速读取 NTFS $MFT 与 USN 日志（仅管理员模式）
zhcn.KeepSettings=是否保留您的 EverySearch 设置、自定义过滤器与书签供下次安装使用？

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "addtopath"; Description: "{cm:TaskAddToPath}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "autostart"; Description: "{cm:TaskAutoStart}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked
Name: "installservice"; Description: "{cm:TaskInstallService}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked; Check: IsAdminInstallMode

[Files]
Source: "{#SourceApp}"; DestDir: "{app}"; DestName: "everysearch.exe"; Flags: ignoreversion
Source: "{#SourceCli}"; DestDir: "{app}"; DestName: "es.exe"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\EverySearch"; Filename: "{app}\everysearch.exe"; AppUserModelID: "KleinerSource.EverySearch"
Name: "{autodesktop}\EverySearch"; Filename: "{app}\everysearch.exe"; AppUserModelID: "KleinerSource.EverySearch"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "EverySearch"; ValueData: """{app}\everysearch.exe"" --startup"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\everysearch.exe"; Parameters: "--indexd install"; Tasks: installservice; Check: IsAdminInstallMode; Flags: runhidden waituntilterminated
Filename: "{app}\everysearch.exe"; Description: "{cm:LaunchProgram,EverySearch}"; Flags: nowait postinstall skipifsilent runasoriginaluser
Filename: "{app}\everysearch.exe"; Check: LaunchAfterUpdate; Flags: nowait runasoriginaluser

[Code]
var
  KeepSettings: Boolean;

function HasParam(Name: String): Boolean;
begin
  Result := Pos(Uppercase(Name), Uppercase(GetCmdTail)) > 0;
end;

function LaunchAfterUpdate: Boolean;
begin
  Result := WizardSilent and HasParam('/LAUNCH');
end;

function EnvRootKey: Integer;
begin
  if IsAdminInstallMode then
    Result := HKEY_LOCAL_MACHINE
  else
    Result := HKEY_CURRENT_USER;
end;

function EnvSubKey: String;
begin
  if IsAdminInstallMode then
    Result := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
  else
    Result := 'Environment';
end;

procedure AddDirToPath(Dir: String);
var
  OldPath, UpperOld, UpperDir: String;
begin
  if not RegQueryStringValue(EnvRootKey, EnvSubKey, 'Path', OldPath) then
    OldPath := '';
  UpperOld := ';' + Uppercase(OldPath) + ';';
  UpperDir := ';' + Uppercase(Dir) + ';';
  if Pos(UpperDir, UpperOld) > 0 then
    Exit;
  if (OldPath <> '') and (OldPath[Length(OldPath)] <> ';') then
    OldPath := OldPath + ';';
  RegWriteExpandStringValue(EnvRootKey, EnvSubKey, 'Path', OldPath + Dir);
end;

procedure RemoveDirFromPath(Dir: String);
var
  OldPath, NewPath, Seg, Rest, TargetUpper: String;
  P: Integer;
begin
  if not RegQueryStringValue(EnvRootKey, EnvSubKey, 'Path', OldPath) then
    Exit;
  TargetUpper := Uppercase(Dir);
  Rest := OldPath;
  NewPath := '';
  while Rest <> '' do
  begin
    P := Pos(';', Rest);
    if P > 0 then
    begin
      Seg := Copy(Rest, 1, P - 1);
      Rest := Copy(Rest, P + 1, Length(Rest));
    end
    else
    begin
      Seg := Rest;
      Rest := '';
    end;
    if (Seg <> '') and (Uppercase(Seg) <> TargetUpper) then
    begin
      if NewPath <> '' then
        NewPath := NewPath + ';';
      NewPath := NewPath + Seg;
    end;
  end;
  if NewPath <> OldPath then
    RegWriteExpandStringValue(EnvRootKey, EnvSubKey, 'Path', NewPath);
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if CurPageID = wpSelectTasks then
    WizardForm.NextButton.Caption := SetupMessage(msgButtonInstall);
end;

procedure UpgradeExistingAutoStart;
var
  Existing: String;
begin
  if RegQueryStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'EverySearch', Existing) then
  begin
    if (Trim(Existing) <> '') and (Pos('--STARTUP', Uppercase(Existing)) = 0) then
      RegWriteStringValue(HKEY_CURRENT_USER, 'Software\Microsoft\Windows\CurrentVersion\Run', 'EverySearch', '"' + ExpandConstant('{app}\everysearch.exe') + '" --startup');
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if WizardIsTaskSelected('addtopath') then
      AddDirToPath(ExpandConstant('{app}'));
    UpgradeExistingAutoStart;
  end;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  if FileExists(ExpandConstant('{app}\everysearch.exe')) then
    Exec(ExpandConstant('{app}\everysearch.exe'), '--quit', '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Params: String;
  Code, I: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    if HasParam('/KEEPSETTINGS') then
      KeepSettings := True
    else if HasParam('/REMOVESETTINGS') then
      KeepSettings := False
    else if UninstallSilent then
      KeepSettings := True
    else
      KeepSettings := MsgBox(CustomMessage('KeepSettings'), mbConfirmation, MB_YESNO) = IDYES;

    Params := '--uninstall --quiet';
    if KeepSettings then
      Params := Params + ' --keep-settings';
    if FileExists(ExpandConstant('{app}\everysearch.exe')) then
      Exec(ExpandConstant('{app}\everysearch.exe'), Params, '', SW_HIDE, ewWaitUntilTerminated, Code);

    for I := 1 to 20 do
    begin
      if not FileExists(ExpandConstant('{app}\everysearch.exe')) then
        Break;
      if DeleteFile(ExpandConstant('{app}\everysearch.exe')) then
        Break;
      Sleep(250);
    end;
  end
  else if CurUninstallStep = usPostUninstall then
  begin
    RemoveDirFromPath(ExpandConstant('{app}'));
  end;
end;
