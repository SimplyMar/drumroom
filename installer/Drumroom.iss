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
begin
  if (CurStep <> ssPostInstall) or not WizardIsComponentSelected('runtime') then
    Exit;

  WizardForm.StatusLabel.Caption := 'Downloading and preparing the local AI runtime...';
  while True do
  begin
    if Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
      '-NoProfile -ExecutionPolicy Bypass -File "' +
      ExpandConstant('{app}\installer\install-runtime.ps1') + '"',
      ExpandConstant('{app}'), SW_SHOWNORMAL, ewWaitUntilTerminated, ResultCode) then
      if ResultCode = 0 then
        Exit;
    if WizardSilent then
    begin
      RuntimeFailed := True;
      Log('Local AI setup failed. See runtime-setup.log in the application data folder.');
      Exit;
    end;
    if MsgBox('Local AI setup did not finish. Retry now, or use "Set up or repair local AI" from Start later.' +
      ' Log: ' + ExpandConstant('{localappdata}\Drumroom\runtime-setup.log'),
      mbError, MB_RETRYCANCEL) <> IDRETRY then
      Exit;
  end;
end;
