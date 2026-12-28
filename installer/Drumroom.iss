#ifndef AppVersion
  #error Supply AppVersion with ISCC /DAppVersion=...
#endif
#ifndef BuildDir
  #error Supply BuildDir with ISCC /DBuildDir=...
#endif

[Setup]
AppId=SimplyMar.Drumroom
AppName=Drumroom
AppVersion={#AppVersion}
AppPublisher=SimplyMar
AppPublisherURL=https://github.com/SimplyMar/drumroom
AppSupportURL=https://github.com/SimplyMar/drumroom/issues
AppUpdatesURL=https://github.com/SimplyMar/drumroom/releases
DefaultDirName={localappdata}\Programs\Drumroom
DefaultGroupName=Drumroom
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
DisableProgramGroupPage=yes
OutputBaseFilename=Drumroom-Setup-{#AppVersion}-win-x64
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
UninstallDisplayIcon={app}\Drumroom.exe
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Types]
Name: "full"; Description: "Full setup with local AI"
Name: "playback"; Description: "Offline kit and saved sessions"

[Components]
Name: "studio"; Description: "Drumroom"; Types: full playback; Flags: fixed
Name: "runtime"; Description: "Download the local AI and media tools (internet required, several GB)"; Types: full

[Files]
Source: "{#BuildDir}\drumroom.exe"; DestDir: "{app}"; DestName: "Drumroom.exe"; Flags: ignoreversion
Source: "..\vendor\maolan-asio\LICENSE"; DestDir: "{app}"; DestName: "maolan-asio-LICENSE.txt"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\setup-worker.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\worker\worker.py"; DestDir: "{app}\worker"; Flags: ignoreversion
Source: "..\worker\attention.py"; DestDir: "{app}\worker"; Flags: ignoreversion
Source: "..\worker\requirements.txt"; DestDir: "{app}\worker"; Flags: ignoreversion
Source: "install-runtime.ps1"; DestDir: "{app}\installer"; Flags: ignoreversion
Source: "{#BuildDir}\madmom-0.16.1-cp312-cp312-win_amd64.whl"; DestDir: "{app}\installer"; Flags: ignoreversion

[Icons]
Name: "{group}\Drumroom"; Filename: "{app}\Drumroom.exe"
Name: "{group}\Set up or repair local AI"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -File ""{app}\installer\install-runtime.ps1"" -Interactive"; WorkingDir: "{app}"
Name: "{autodesktop}\Drumroom"; Filename: "{app}\Drumroom.exe"; Tasks: desktopicon

[Run]
Filename: "https://support.stevenslatedrums.com/hc/en-us/articles/360043323793-How-to-install-SSD5-5-Free-on-Windows-using-the-Slate-Audio-Center"; Description: "Open optional SSD 5.5 Free installation guide (Slate account required)"; Flags: shellexec unchecked nowait postinstall skipifsilent
Filename: "{app}\Drumroom.exe"; Description: "Launch Drumroom"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\tools"
Type: filesandordirs; Name: "{app}\worker\.venv"
Type: filesandordirs; Name: "{app}\worker\models"
Type: filesandordirs; Name: "{app}\worker\__pycache__"

[Code]
var
  RuntimeFailed: Boolean;

function GetCustomSetupExitCode: Integer;
begin
  Result := 0;
  if RuntimeFailed then
    Result := 1;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  Details: AnsiString;
  FailureFile, Reason, LogFile: String;
begin
  if (CurStep <> ssPostInstall) or not WizardIsComponentSelected('runtime') then
    Exit;

  WizardForm.StatusLabel.Caption := 'Downloading and preparing the local AI runtime...';
  FailureFile := ExpandConstant('{tmp}\ai-error.txt');
  LogFile := ExpandConstant('{localappdata}\Drumroom\runtime-setup.log');
  if Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -ExecutionPolicy Bypass -File "' +
    ExpandConstant('{app}\installer\install-runtime.ps1') + '" -FailureFile "' + FailureFile + '"',
    ExpandConstant('{app}'), SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode) then
  begin
    if ResultCode = 0 then
      Exit;
    Reason := 'PowerShell exited with code ' + IntToStr(ResultCode) + '.';
    if LoadStringFromFile(FailureFile, Details) then
      Reason := Copy(UTF8Decode(Details), 1, 450);
  end
  else
    Reason := 'Cannot start Windows PowerShell. ' + SysErrorMessage(ResultCode);

  Log('Local AI setup failed. ' + Reason);
  RuntimeFailed := WizardSilent;
  if not WizardSilent then
    MsgBox('Drumroom is installed. Local AI setup did not finish.' + #13#10#13#10 +
      Reason + #13#10#13#10 +
      'You can play drums and saved sessions now. To resume AI setup, open Start > Drumroom > Set up or repair local AI.' + #13#10#13#10 +
      'Setup log: ' + LogFile, mbInformation, MB_OK);
end;
