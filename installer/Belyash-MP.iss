; Built by scripts/Build-Release.ps1. The release tag and archive digest are
; pinned together so an old installer never installs bytes from a newer tag.
#define Product "Belyash music player"
#define Payload "Belyash-MP-win-x64.zip"
#define Bootstrapper "MicrosoftEdgeWebview2Setup.exe"

[Setup]
AppId={{3B653585-2FF9-4E31-B065-4AEA895D4C47}
AppName={#Product}
AppVerName={#Product} {#PlayerVersion}
AppVersion={#PlayerVersion}
AppPublisher=Belyash MP
VersionInfoDescription=Установка Belyash music player
VersionInfoVersion={#PlayerVersion}.0
VersionInfoProductName={#Product}
#ifdef Repository
AppPublisherURL=https://github.com/{#Repository}
AppUpdatesURL=https://github.com/{#Repository}/releases/latest
#endif
DefaultDirName={localappdata}\Programs\Belyash MP
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
DisableWelcomePage=no
DisableDirPage=auto
WizardStyle=modern
SetupIconFile=..\assets\belyash-mp.ico
WizardSmallImageFile=..\assets\belyash-mp.png
UninstallDisplayIcon={app}\Belyash MP.exe
UninstallDisplayName={#Product}
OutputDir={#Output}
OutputBaseFilename=Belyash-MP-Setup
Compression=lzma2
SolidCompression=yes
#ifndef BundleDir
ArchiveExtraction=full
#endif
RestartApplications=no
#ifdef SmokeTest
Uninstallable=no
UsePreviousAppDir=no
CreateAppDir=yes
CloseApplications=no
#else
CloseApplications=yes
#endif

[Languages]
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"

[Messages]
WelcomeLabel1=Установка Belyash MP
#ifdef BundleDir
WelcomeLabel2=Мастер установит Belyash music player {#PlayerVersion} для текущего пользователя.%n%nВсе файлы плеера уже в установщике. Если на компьютере нет Microsoft Edge WebView2, мастер предложит скачать и установить этот компонент.%n%nПеред обновлением закрой Belyash MP.
#else
WelcomeLabel2=Мастер установит Belyash music player {#PlayerVersion} для текущего пользователя.%n%nМастер проверит архив рядом с установщиком или загрузит его из GitHub Releases. Если понадобится Microsoft Edge WebView2, мастер предложит его установить.%n%nПеред обновлением закрой Belyash MP.
#endif

#ifndef SmokeTest
[Tasks]
Name: "desktopicon"; Description: "Создать ярлык на рабочем столе"; GroupDescription: "Ярлыки"; Flags: unchecked

[Icons]
Name: "{userprograms}\Belyash music player"; Filename: "{app}\Belyash MP.exe"; WorkingDir: "{app}"; AppUserModelID: "Belyash.MusicPlayer"
Name: "{userdesktop}\Belyash MP"; Filename: "{app}\Belyash MP.exe"; WorkingDir: "{app}"; Tasks: desktopicon; AppUserModelID: "Belyash.MusicPlayer"

[Run]
Filename: "{app}\Belyash MP.exe"; Description: "Запустить Belyash MP"; WorkingDir: "{app}"; Flags: postinstall nowait skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\Belyash-MP.repository"
#endif

[Files]
#ifndef SmokeTest
Source: "{#Tools}\{#Bootstrapper}"; Flags: dontcopy noencryption
#endif
#ifdef BundleDir
Source: "{#BundleDir}\Belyash MP.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\WebView2Loader.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\WebView2-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BundleDir}\WebView2-NOTICE.txt"; DestDir: "{app}"; Flags: ignoreversion
#else
; A private release can be installed from the two files downloaded by the owner.
Source: "{src}\{#Payload}"; DestDir: "{app}"; ExternalSize: {#UnpackedSize}; Hash: "{#PayloadHash}"; Flags: external extractarchive ignoreversion; Check: UsesLocalArchive
#ifdef SmokeTest
Source: "http://127.0.0.1:{#TestPort}/{#Payload}"; DestDir: "{app}"; DestName: "{#Payload}"; ExternalSize: {#UnpackedSize}; Hash: "{#PayloadHash}"; Flags: external download extractarchive ignoreversion; Check: not UsesLocalArchive
#else
#ifdef Repository
Source: "https://github.com/{#Repository}/releases/download/{#PlayerTag}/{#Payload}"; DestDir: "{app}"; DestName: "{#Payload}"; ExternalSize: {#UnpackedSize}; Hash: "{#PayloadHash}"; Flags: external download extractarchive ignoreversion; Check: not UsesLocalArchive
#else
; Only a local build without an origin uses this page. The GitHub workflow
; always compiles a fixed URL with no user input.
Source: "{code:DownloadUrl}"; DestDir: "{app}"; DestName: "{#Payload}"; ExternalSize: {#UnpackedSize}; Hash: "{#PayloadHash}"; Flags: external download extractarchive ignoreversion; Check: not UsesLocalArchive
#endif
#endif
#endif

[Code]
#ifndef BundleDir
#ifndef SmokeTest
#ifndef Repository
var
  RepositoryPage: TInputQueryWizardPage;
#endif
#endif

function UsesLocalArchive: Boolean;
begin
  Result := FileExists(ExpandConstant('{src}\{#Payload}'));
end;

#ifndef SmokeTest
#ifndef Repository
procedure InitializeWizard;
begin
  RepositoryPage := CreateInputQueryPage(wpWelcome, 'Репозиторий Belyash MP',
    'Локальная сборка без заданного адреса GitHub',
    'Укажи публичный репозиторий с релизом {#PlayerTag} или положи {#Payload} рядом с установщиком и открой его заново.');
  RepositoryPage.Add('Имя владельца и репозитория, например myname/Belyash-MP', False);
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (PageID = RepositoryPage.ID) and UsesLocalArchive;
end;

function NextButtonClick(PageID: Integer): Boolean;
var
  S: String;
  I, Separator: Integer;
begin
  Result := True;
  if PageID <> RepositoryPage.ID then Exit;
  S := Trim(RepositoryPage.Values[0]);
  if Pos('https://github.com/', Lowercase(S)) = 1 then Delete(S, 1, 19);
  if (Length(S) > 0) and (S[Length(S)] = '/') then Delete(S, Length(S), 1);
  Separator := Pos('/', S);
  Result := (Separator > 1) and (Separator < Length(S)) and
    (Pos('/', Copy(S, Separator+1, Length(S))) = 0) and (Pos('..', S) = 0);
  for I := 1 to Length(S) do
    if Pos(S[I], 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-._/') = 0 then Result := False;
  if not Result then MsgBox('Введи адрес в формате myname/Belyash-MP.', mbError, MB_OK)
  else RepositoryPage.Values[0] := S;
end;

function DownloadUrl(Param: String): String;
begin
  Result := 'https://github.com/' + RepositoryPage.Values[0] + '/releases/download/{#PlayerTag}/{#Payload}';
end;
#endif
#endif
#endif

#ifndef SmokeTest
procedure CurStepChanged(CurStep: TSetupStep);
var
  Repo: String;
begin
  if CurStep <> ssPostInstall then Exit;
#ifdef Repository
  Repo := '{#Repository}';
#else
#ifdef BundleDir
  Exit;
#else
  if UsesLocalArchive then Exit;
  Repo := Trim(RepositoryPage.Values[0]);
#endif
#endif
  if Repo <> '' then SaveStringToFile(ExpandConstant('{app}\Belyash-MP.repository'), Repo, False);
end;

function HasWebView2: Boolean;
var
  Version: String;
begin
  Result := (RegQueryStringValue(HKLM32, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Version)
    or RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', Version))
    and (Version <> '') and (Version <> '0.0.0.0');
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ExitCode: Integer;
begin
  Result := '';
  if HasWebView2 then Exit;
  Result := 'Для Belyash MP нужен Microsoft Edge WebView2 Runtime. Установи его с сайта Microsoft и повтори установку Belyash MP.';
  if SuppressibleMsgBox('Для входа в VK требуется Microsoft Edge WebView2. Скачать и установить компонент Microsoft?', mbConfirmation, MB_YESNO, IDNO) <> IDYES then Exit;
  ExtractTemporaryFile('{#Bootstrapper}');
  if Exec(ExpandConstant('{tmp}\{#Bootstrapper}'), '/silent /install', '', SW_SHOW, ewWaitUntilTerminated, ExitCode) then
    if HasWebView2 then Result := '';
end;
#endif
