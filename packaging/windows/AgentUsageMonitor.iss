; Inno Setup 6 script for AgentUsageMonitor (Windows x64, per-user).
;
; Build with packaging\windows\build-installer.ps1, which compiles the release
; binaries, stages the static AUM icon and passes the version from Cargo.toml.
; Manual build (from this folder):
;   ISCC.exe /DAppVersion=0.6.0 /DStageDir=..\..\rust\target\installer\stage AgentUsageMonitor.iss
;
; Policy for this release:
; - Per-user install under %LOCALAPPDATA%\Programs; no administrator rights.
; - Start Menu shortcut only; no desktop shortcut.
; - Optional per-user Windows sign-in launch, disabled by default; no automatic update installation or telemetry.
; - Provider (Codex/Claude) marks are embedded inside agent-usage-monitor.exe
;   by build.rs from the tracked original SVGs in
;   rust/agent-monitor-ui/assets/providers/; no loose logo files are
;   installed. Provenance and distribution approval: docs/design/brand-assets.md.
;   The user's %APPDATA%\Agent Usage Monitor\provider-icons folder is never
;   touched.
; - Settings are kept on upgrade and uninstall unless the user explicitly
;   chooses to remove them during uninstall.
; - The Claude Code status-line bridge stays opt-in and is managed in AUM Settings.
; - Installer version parsing supports strict major.minor.patch versions only;
;   suffixes are rejected safely.

#if Ver < EncodeVer(6, 7, 3)
  #error This installer requires Inno Setup 6.7.3 or newer.
#endif

#ifndef AppVersion
  #define AppVersion "0.6.0"
#endif
#ifndef StageDir
  #define StageDir "..\..\rust\target\installer\stage"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\rust\target\installer"
#endif

  #define AppName "AgentUsageMonitor"
  #define AppIdValue "{{11666F0A-E4E2-413E-B875-2472A4EFDB84}"
  #define AumDefaultDirName "{autopf}\AgentUsageMonitor"
  #define StartMenuGroup "AgentUsageMonitor"
  #define AppUserModelID "Valenticus.AgentUsageMonitor"
  #define AppMutexName "Local\AgentUsageMonitor.Singleton"
  #define InstallerMutexName "Local\AgentUsageMonitor.Setup"
  #define UninstallKey "Software\Microsoft\Windows\CurrentVersion\Uninstall\{11666F0A-E4E2-413E-B875-2472A4EFDB84}_is1"
  #define MigrationKey "Software\Valenticus\AgentUsageMonitor\InstallerMigration"
  #define RunKey "Software\Microsoft\Windows\CurrentVersion\Run"
  #define RunValueName "AgentUsageMonitor"
  #define AppDataDirectory "{userappdata}\Agent Usage Monitor"
  ; An ISPP expression: {#...} inside a #define string literal is not expanded.
  #define OutputBaseFilename "AgentUsageMonitor-" + AppVersion + "-win-x64-setup"

#define AppExe "agent-usage-monitor.exe"
#define BridgeExe "agent-usage-monitor-claude-bridge.exe"
#define RepoUrl "https://github.com/valenticus/agent-usage-monitor"
#define LegacyMigrationCutoff "0.3.0"

[Setup]
; Never change AppId: it links upgrades and the uninstall entry.
AppId={#AppIdValue}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=Valentyn Fetisov
AppPublisherURL={#RepoUrl}
AppSupportURL={#RepoUrl}/issues
AppUpdatesURL={#RepoUrl}/releases
AppCopyright=Copyright (c) 2026 Valentyn Fetisov
VersionInfoVersion={#AppVersion}.0
VersionInfoProductName={#AppName}
VersionInfoDescription={#AppName} Setup
PrivilegesRequired=lowest
DefaultDirName={#AumDefaultDirName}
DefaultGroupName={#StartMenuGroup}
DisableProgramGroupPage=yes
DisableDirPage=yes
UsePreviousAppDir=yes
DisableWelcomePage=yes
DisableReadyPage=yes
; A successful interactive install closes Setup and launches AUM. Inno still
; shows its native Finished page whenever a restart is required.
DisableFinishedPage=yes
; Always offer the language list in interactive Setup (Inno never shows it for
; /SILENT or /VERYSILENT). It preselects the Windows UI language when supported,
; otherwise the first entry (English). Not the previous install's language.
ShowLanguageDialog=yes
UsePreviousLanguage=no
; Larger than Inno's 120% default so the full license stays easy to read; the
; progress view is resized separately to its compact layout.
WizardSizePercent=125
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 1809 or later (toast AppUserModelID registration, DWM APIs).
MinVersion=10.0.17763
LicenseFile={#StageDir}\LICENSE
SetupIconFile={#StageDir}\aum.ico
; The compact layout draws the AUM icon itself (from aum.ico) and hides Inno's
; header panel, so no generic wizard artwork is embedded.
WizardSmallImageFile=
UninstallDisplayIcon={app}\{#AppExe}
UninstallDisplayName={#AppName}
; The custom guard waits for a manual tray Exit. Setup never sends window
; messages or asks Restart Manager to close an AUM process.
SetupMutex={#InstallerMutexName}
CloseApplications=no
RestartApplications=no
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern dynamic windows11 hidebevels

[Languages]
; English is first: Inno's fallback when Windows uses an unsupported language.
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "ukrainian"; MessagesFile: "compiler:Languages\Ukrainian.isl"
Name: "polish"; MessagesFile: "compiler:Languages\Polish.isl"
Name: "russian"; MessagesFile: "compiler:Languages\Russian.isl"

[CustomMessages]
ukrainian.RemoveSettings=Видалити також збережені дані AgentUsageMonitor?
english.RemoveSettings=Also delete saved AgentUsageMonitor data?
polish.RemoveSettings=Czy usunąć również zapisane dane AgentUsageMonitor?
russian.RemoveSettings=Удалить также сохранённые данные AgentUsageMonitor?
ukrainian.VersionCheckFailed=Не вдалося безпечно перевірити встановлену версію. Файли не змінено.
english.VersionCheckFailed=The installed version could not be safely verified. No files were changed.
polish.VersionCheckFailed=Nie można bezpiecznie zweryfikować zainstalowanej wersji. Pliki nie zostały zmienione.
russian.VersionCheckFailed=Не удалось безопасно проверить установленную версию. Файлы не изменены.
ukrainian.InstallPathMismatch=Шлях не відповідає наявному встановленню AgentUsageMonitor. Скасуйте встановлення та запустіть Setup знову з параметром /DIR="правильний шлях". Файли не змінено.
english.InstallPathMismatch=This path does not match the existing AgentUsageMonitor installation. Cancel Setup, then restart it with /DIR="correct path". No files were changed.
polish.InstallPathMismatch=Ta ścieżka nie odpowiada istniejącej instalacji AgentUsageMonitor. Anuluj instalację, a następnie uruchom Setup ponownie z parametrem /DIR="właściwa ścieżka". Pliki nie zostały zmienione.
russian.InstallPathMismatch=Этот путь не соответствует существующей установке AgentUsageMonitor. Отмените установку и запустите Setup снова с параметром /DIR="правильный путь". Файлы не изменены.
ukrainian.InstallPathOccupied=У цій папці є виконуваний файл AUM, версію якого не можна безпечно перевірити. Скасуйте встановлення та запустіть Setup знову з параметром /DIR="інший шлях". Файли не змінено.
english.InstallPathOccupied=This folder contains an AUM executable whose version cannot be verified safely. Cancel Setup and restart it with /DIR="another path". No files were changed.
polish.InstallPathOccupied=Ten folder zawiera plik AUM, którego wersji nie można bezpiecznie sprawdzić. Anuluj instalację i uruchom Setup ponownie z parametrem /DIR="inna ścieżka". Pliki nie zostały zmienione.
russian.InstallPathOccupied=В этой папке находится исполняемый файл AUM, версию которого нельзя безопасно проверить. Отмените установку и запустите Setup снова с параметром /DIR="другой путь". Файлы не изменены.
ukrainian.DowngradeBlocked=Встановлена версія %1 новіша за цю версію %2. Пониження версії заблоковано.
english.DowngradeBlocked=Installed version %1 is newer than this version %2. Downgrades are blocked.
polish.DowngradeBlocked=Zainstalowana wersja %1 jest nowsza niż wersja %2. Obniżenie wersji zablokowano.
russian.DowngradeBlocked=Установленная версия %1 новее этой версии %2. Понижение версии запрещено.
ukrainian.RunningBlocker=Запущено Agent Usage Monitor. Цей інсталятор не закриватиме програму. Вийдіть через меню піктограми в треї; встановлення продовжиться автоматично. Якщо запущено Store або Portable версію, скасуйте встановлення, якщо не хочете закривати її.
english.RunningBlocker=An Agent Usage Monitor instance is running. Setup will not close it. Exit from its tray menu; installation will continue automatically. If this is the Store or Portable copy and you do not want to close it, cancel setup.
polish.RunningBlocker=Agent Usage Monitor jest uruchomiony. Instalator go nie zamknie. Zakończ działanie z menu ikony w zasobniku; instalacja będzie kontynuowana automatycznie. Jeśli działa wersja Store lub Portable i nie chcesz jej zamykać, anuluj instalację.
russian.RunningBlocker=Запущен Agent Usage Monitor. Установщик не будет закрывать программу. Выйдите через меню значка в трее; установка продолжится автоматически. Если запущена Store- или Portable-версия и вы не хотите её закрывать, отмените установку.
ukrainian.RunningStillBlocked=Agent Usage Monitor усе ще працює. Вийдіть через меню піктограми в треї, щоб продовжити, або скасуйте встановлення.
english.RunningStillBlocked=Agent Usage Monitor is still running. Exit from its tray menu to continue, or cancel setup.
polish.RunningStillBlocked=Agent Usage Monitor nadal działa. Zakończ działanie z menu ikony w zasobniku, aby kontynuować, lub anuluj instalację.
russian.RunningStillBlocked=Agent Usage Monitor всё ещё работает. Выйдите через меню значка в трее, чтобы продолжить, или отмените установку.
ukrainian.UninstallRunningBlocker=Agent Usage Monitor усе ще працює. Вийдіть через меню піктограми в треї та повторіть видалення. Програма не буде закрита автоматично.
english.UninstallRunningBlocker=Agent Usage Monitor is still running. Exit from its tray menu, then run uninstall again. The app will not be closed automatically.
polish.UninstallRunningBlocker=Agent Usage Monitor nadal działa. Zakończ działanie z menu ikony w zasobniku i ponownie uruchom deinstalator. Aplikacja nie zostanie zamknięta automatycznie.
russian.UninstallRunningBlocker=Agent Usage Monitor всё ещё работает. Выйдите через меню значка в трее и запустите удаление снова. Программа не будет закрыта автоматически.
ukrainian.UninstallRunningWait=Запущено Agent Usage Monitor. Вийдіть через меню піктограми в треї; видалення продовжиться автоматично. Натисніть «Скасувати», щоб перервати видалення.
english.UninstallRunningWait=Agent Usage Monitor is running. Exit from its tray menu; uninstall will continue automatically. Select Cancel to stop uninstalling.
polish.UninstallRunningWait=Agent Usage Monitor jest uruchomiony. Zakończ działanie z menu ikony w zasobniku; deinstalacja będzie kontynuowana automatycznie. Wybierz Anuluj, aby przerwać.
russian.UninstallRunningWait=Запущен Agent Usage Monitor. Выйдите через меню значка в трее; удаление продолжится автоматически. Нажмите «Отмена», чтобы прервать удаление.
ukrainian.UninstallStillBlocked=Agent Usage Monitor усе ще працює. Вийдіть через меню піктограми в треї, щоб продовжити видалення, або скасуйте його.
english.UninstallStillBlocked=Agent Usage Monitor is still running. Exit from its tray menu to continue uninstalling, or cancel uninstall.
polish.UninstallStillBlocked=Agent Usage Monitor nadal działa. Zakończ działanie z menu ikony w zasobniku, aby kontynuować deinstalację, lub ją anuluj.
russian.UninstallStillBlocked=Agent Usage Monitor всё ещё работает. Выйдите через меню значка в трее, чтобы продолжить удаление, или отмените его.
ukrainian.UninstallMutexFailure=Не вдалося перевірити або зарезервувати екземпляр AUM. Видалення скасовано без змін.
english.UninstallMutexFailure=The AUM instance could not be checked or reserved safely. Uninstall was canceled without changes.
polish.UninstallMutexFailure=Nie można było bezpiecznie sprawdzić ani zarezerwować instancji AUM. Deinstalację anulowano bez zmian.
russian.UninstallMutexFailure=Не удалось безопасно проверить или зарезервировать экземпляр AUM. Удаление отменено без изменений.
ukrainian.MutexFailure=Не вдалося безпечно зарезервувати екземпляр AUM (помилка Win32 %1). Файли не змінено.
english.MutexFailure=Setup could not safely reserve the AUM instance (Win32 error %1). No files were changed.
polish.MutexFailure=Instalator nie mógł bezpiecznie zarezerwować instancji AUM (błąd Win32 %1). Pliki nie zostały zmienione.
russian.MutexFailure=Не удалось безопасно зарезервировать экземпляр AUM (ошибка Win32 %1). Файлы не изменены.
ukrainian.MigrationPersistenceFailed=Не вдалося зберегти стан оновлення AUM. Файли не змінено; повторіть встановлення після усунення проблеми з доступом до реєстру.
english.MigrationPersistenceFailed=The AUM migration state could not be saved. No files were changed; resolve the registry access issue and retry setup.
polish.MigrationPersistenceFailed=Nie można zapisać stanu migracji AUM. Pliki nie zostały zmienione; usuń problem z dostępem do rejestru i ponów instalację.
russian.MigrationPersistenceFailed=Не удалось сохранить состояние миграции AUM. Файлы не изменены; устраните проблему доступа к реестру и повторите установку.
ukrainian.InstallAfterLicense=Прочитайте ліцензію MIT. Встановлення почнеться після її прийняття.
english.InstallAfterLicense=Read the MIT License. Installation starts when you accept it.
polish.InstallAfterLicense=Przeczytaj licencję MIT. Instalacja rozpocznie się po jej zaakceptowaniu.
russian.InstallAfterLicense=Прочитайте лицензию MIT. Установка начнётся после её принятия.
ukrainian.AcceptAndInstall=&Прийняти та встановити
english.AcceptAndInstall=&Accept and install
polish.AcceptAndInstall=&Akceptuj i zainstaluj
russian.AcceptAndInstall=&Принять и установить
ukrainian.LicenseViewerLabel=Ліцензія MIT для AgentUsageMonitor. Прочитайте її, потім натисніть «Прийняти та встановити», щоб почати встановлення.
english.LicenseViewerLabel=MIT License for AgentUsageMonitor. Read it, then select “Accept and install” to start the installation.
polish.LicenseViewerLabel=Licencja MIT dla AgentUsageMonitor. Przeczytaj ją, a następnie wybierz „Akceptuj i zainstaluj”, aby rozpocząć instalację.
russian.LicenseViewerLabel=Лицензия MIT для AgentUsageMonitor. Прочитайте её, затем нажмите «Принять и установить», чтобы начать установку.
ukrainian.InstallComplete=AgentUsageMonitor встановлено. Запуск…
english.InstallComplete=AgentUsageMonitor is installed. Starting…
polish.InstallComplete=AgentUsageMonitor został zainstalowany. Uruchamianie…
russian.InstallComplete=AgentUsageMonitor установлен. Запуск…
ukrainian.RetryPreparation=Повторити
english.RetryPreparation=Retry
polish.RetryPreparation=Ponów
russian.RetryPreparation=Повторить
ukrainian.RetryBackFallback=Не вдалося повернутися до попереднього кроку. Натисніть «Назад», щоб повернутися; перевірку буде повторено автоматично.
english.RetryBackFallback=Setup could not return to the previous step. Select Back to return; the checks will run again automatically.
polish.RetryBackFallback=Instalator nie mógł wrócić do poprzedniego kroku. Wybierz Wstecz; sprawdzanie uruchomi się ponownie automatycznie.
russian.RetryBackFallback=Не удалось вернуться к предыдущему шагу. Нажмите «Назад»; проверка запустится автоматически повторно.
ukrainian.InstallNow=Встановити
english.InstallNow=Install now
polish.InstallNow=Zainstaluj
russian.InstallNow=Установить
ukrainian.AutoStartUnavailable=Не вдалося автоматично продовжити встановлення. Натисніть «Встановити», щоб продовжити вручну.
english.AutoStartUnavailable=Setup could not continue automatically. Select “Install now” to continue manually.
polish.AutoStartUnavailable=Instalator nie mógł kontynuować automatycznie. Wybierz „Zainstaluj”, aby kontynuować ręcznie.
russian.AutoStartUnavailable=Не удалось автоматически продолжить установку. Нажмите «Установить», чтобы продолжить вручную.
ukrainian.LaunchFailed=AgentUsageMonitor встановлено, але програму не вдалося запустити (код Windows %1). Запустіть її з меню «Пуск».
english.LaunchFailed=AgentUsageMonitor was installed, but could not be started (Windows error %1). Launch it from the Start menu.
polish.LaunchFailed=AgentUsageMonitor został zainstalowany, ale nie można go uruchomić (błąd Windows %1). Uruchom go z menu Start.
russian.LaunchFailed=AgentUsageMonitor установлено, но запустить программу не удалось (ошибка Windows %1). Запустите её из меню «Пуск».

[Files]
; Embedded for the Setup window's own branding only; never installed. Listed
; first so solid compression does not unpack the app to extract it.
Source: "{#StageDir}\aum.ico"; Flags: dontcopy
; Replace the independently invoked helper first. If Claude locks it, setup
; follows Inno's normal file error/retry flow; close the helper and retry.
; Setup never force-closes it or promises replacement at reboot/atomic rollback.
Source: "{#StageDir}\{#BridgeExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion
; Branding for the uninstall window, which cannot read Setup's embedded files.
; Removed with the application.
Source: "{#StageDir}\aum.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; Same AppUserModelID as the running app, so toasts and the taskbar group
; under the shortcut's name and icon.
Name: "{autoprograms}\{#StartMenuGroup}"; Filename: "{app}\{#AppExe}"; WorkingDir: "{app}"; AppUserModelID: "{#AppUserModelID}"; Check: ShouldCreateStartMenuShortcut

[Registry]
; AUM registers this per-user notification identity at runtime
; (DisplayName, IconUri); remove it with the application. Not created here.
Root: HKCU; Subkey: "Software\Classes\AppUserModelId\{#AppUserModelID}"; Flags: uninsdeletekey dontcreatekey
; No Run entry here: a [Registry] value entry is written at every install
; (dontcreatekey only skips a missing key, and the Run key always exists), so
; it replaced an existing autostart command with an empty string. Setup never
; writes the Run value; uninstall removes it in code only when it starts this
; installation (RemoveOwnedRunValue).
; Positive-evidence Pending is written before replacement; no-evidence Done
; is written only after a successful install. Existing markers stay terminal.
Root: HKCU; Subkey: "{#MigrationKey}"; Flags: uninsdeletekey dontcreatekey

[UninstallDelete]
; Generated by the app for the notification identity; not user data.
Type: files; Name: "{#AppDataDirectory}\notification-icon.png"

[Code]
function GetLastError(): LongWord;
  external 'GetLastError@kernel32.dll stdcall';


var
  PreviousInstallFound: Boolean;
  PreviousInstallIsLegacy: Boolean;
  ExistingLegacyPortable: Boolean;
  MigrationMarkerExists: Boolean;
  LegacyEvidenceCaptured: Boolean;
  LegacyBridgeEnabled: Boolean;
  LegacyStartMenuOwned: Boolean;
  LegacyRunOwned: Boolean;
  MigrationMarkerReady: Boolean;
  PreviousInstallPath: String;
  LegacyPortablePath: String;
  AppMutexHandle: THandle;
  MutexWin32Error: LongWord;
  MutexCheckFailed: Boolean;
  AutoAdvanceTimer: LongWord;
  AutoAdvancePageID: Integer;
  CurrentWizardPageID: Integer;
  AutoAdvanceActive: Boolean;
  PrepareFailurePending: Boolean;
  InstallCompleted: Boolean;
  InstallLaunchAttempted: Boolean;
  RetryButton: TNewButton;
  AcceptButton: TNewButton;
  BrandIcon: TBitmapImage;
  BrandTitle: TNewStaticText;
  BrandSubtitle: TNewStaticText;
  WizardDefaultWidth: Integer;
  WizardDefaultHeight: Integer;
  LayoutMetricsReady: Boolean;
  NotebookBottomGap: Integer;

function CreateMutexW(Attributes: LongWord; InitialOwner: Boolean; Name: String): THandle;
  external 'CreateMutexW@kernel32.dll stdcall';
procedure SetLastError(Error: LongWord);
  external 'SetLastError@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
function SetTimer(hWnd, nIDEvent, uElapse, lpTimerFunc: LongWord): LongWord;
  external 'SetTimer@user32.dll stdcall';
function KillTimer(hWnd, nIDEvent: LongWord): Bool;
  external 'KillTimer@user32.dll stdcall';
function SendMessageW(hWnd: THandle; Msg: LongWord; wParam, lParam: THandle): THandle;
  external 'SendMessageW@user32.dll stdcall';

const
  BM_CLICK = $00F5;
  EM_SETSEL = $00B1;
  WM_VSCROLL = $0115;
  SB_TOP = 6;
  { Logical (96 DPI) units; ScaleX/ScaleY apply the user's DPI. }
  CompactClientWidth = 480;
  BrandTop = 22;
  BrandIconSize = 40;
  BrandTextGap = 14;
  BrandContentGap = 18;
  StatusGaugeGap = 10;
  CompletionHoldMs = 700;

{ True for the compact progress view: Preparing (without an error, restart or
  application list) and Installing. The license, every error/Retry page and
  Inno's restart-required Finished page keep the full-size window. }
function IsCompactPage(PageID: Integer): Boolean;
begin
  Result := (PageID = wpInstalling) or
    ((PageID = wpPreparing) and not PrepareFailurePending and
     not WizardForm.PreparingYesRadio.Visible and
     not WizardForm.PreparingNoRadio.Visible and
     not WizardForm.PreparingMemo.Visible);
end;

procedure CaptureLayoutMetrics;
begin
  { Measured once, at Inno's own default size, while InnerPage is active. }
  if LayoutMetricsReady then exit;
  NotebookBottomGap := WizardForm.InnerPage.ClientHeight -
    (WizardForm.InnerNotebook.Top + WizardForm.InnerNotebook.Height);
  if NotebookBottomGap < 0 then
    NotebookBottomGap := 0;
  LayoutMetricsReady := True;
end;

{ AUM brand row (icon, name, one line of context) replaces Inno's header
  panel. Returns the top of the page content below it. }
function LayoutBrandRow(PageID: Integer): Integer;
var
  TextLeft, TextWidth, BrandBottom: Integer;
begin
  WizardForm.MainPanel.Visible := False;
  WizardForm.Bevel1.Visible := False;

  BrandIcon.Left := WizardForm.InnerNotebook.Left;
  BrandIcon.Top := ScaleY(BrandTop);
  if BrandIcon.Visible then
    TextLeft := BrandIcon.Left + BrandIcon.Width + ScaleX(BrandTextGap)
  else
    TextLeft := WizardForm.InnerNotebook.Left;
  TextWidth := WizardForm.InnerPage.ClientWidth - TextLeft - WizardForm.InnerNotebook.Left;

  if PageID = wpLicense then
    BrandSubtitle.Caption := CustomMessage('InstallAfterLicense')
  else
    BrandSubtitle.Caption := 'v{#AppVersion}';

  BrandTitle.Left := TextLeft;
  BrandTitle.Top := BrandIcon.Top;
  BrandTitle.Width := TextWidth;
  BrandTitle.AdjustHeight;
  BrandSubtitle.Left := TextLeft;
  BrandSubtitle.Top := BrandTitle.Top + BrandTitle.Height + ScaleY(2);
  BrandSubtitle.Width := TextWidth;
  BrandSubtitle.AdjustHeight;

  BrandBottom := BrandSubtitle.Top + BrandSubtitle.Height;
  if BrandIcon.Visible and (BrandIcon.Top + BrandIcon.Height > BrandBottom) then
    BrandBottom := BrandIcon.Top + BrandIcon.Height;
  Result := BrandBottom + ScaleY(BrandContentGap);
end;

procedure FitNotebookBelowBrand(ContentTop: Integer);
begin
  WizardForm.InnerNotebook.Top := ContentTop;
  WizardForm.InnerNotebook.Height :=
    WizardForm.InnerPage.ClientHeight - ContentTop - NotebookBottomGap;
end;

procedure LayoutLicensePage;
begin
  { The brand row carries the single instruction line; the full MIT text gets
    the whole page. Acceptance is the explicit AcceptButton below it. }
  WizardForm.LicenseLabel1.Visible := False;
  WizardForm.LicenseAcceptedRadio.Visible := False;
  WizardForm.LicenseNotAcceptedRadio.Visible := False;
  WizardForm.LicenseMemo.SetBounds(0, 0,
    WizardForm.LicensePage.ClientWidth, WizardForm.LicensePage.ClientHeight);
end;

{ Inno 6.7.3 recolours the license text for its custom (dark/windows11) style
  by selecting all of it (EM_SETSEL 0,-1), which scrolls the RichEdit to the
  end; restoring the old selection does not scroll back. Call this after the
  layout and after focus is assigned (Inno's AdjustFocus runs before
  CurPageChanged): it puts the caret at the first character and the view at
  the top. Text, selection, wheel and scrollbar behaviour are unchanged. }
procedure ResetLicenseViewToTop;
begin
  SendMessageW(WizardForm.LicenseMemo.Handle, EM_SETSEL, 0, 0);
  SendMessageW(WizardForm.LicenseMemo.Handle, WM_VSCROLL, SB_TOP, 0);
end;

function InstallingContentHeight: Integer;
begin
  Result := WizardForm.StatusLabel.Height + ScaleY(StatusGaugeGap) +
    WizardForm.ProgressGauge.Height;
end;

procedure LayoutInstallingPage;
begin
  { Real Inno status text and the native, real progress gauge only. }
  WizardForm.FilenameLabel.Visible := False;
  WizardForm.StatusLabel.SetBounds(0, 0,
    WizardForm.InstallingPage.ClientWidth, WizardForm.StatusLabel.Height);
  WizardForm.ProgressGauge.SetBounds(0,
    WizardForm.StatusLabel.Height + ScaleY(StatusGaugeGap),
    WizardForm.InstallingPage.ClientWidth, WizardForm.ProgressGauge.Height);
end;

procedure ApplyWizardLayout(PageID: Integer);
var
  CenterX, CenterY, ContentTop, SpareHeight: Integer;
  Compact: Boolean;
begin
  CenterX := WizardForm.Left + WizardForm.Width div 2;
  CenterY := WizardForm.Top + WizardForm.Height div 2;
  Compact := IsCompactPage(PageID);

  { Start every page from Inno's full default size. Error, Retry and
    restart pages, and the license, stay at this readable size. }
  WizardForm.Width := WizardDefaultWidth;
  WizardForm.Height := WizardDefaultHeight;
  if (PageID = wpWelcome) or (PageID = wpFinished) then begin
    { Outer pages live outside InnerPage: hidden Welcome (skipped at once) and
      the native restart-required Finished page. Measure nothing here. }
    WizardForm.Left := CenterX - WizardForm.Width div 2;
    WizardForm.Top := CenterY - WizardForm.Height div 2;
    exit;
  end;
  CaptureLayoutMetrics;

  if Compact then
    WizardForm.ClientWidth := ScaleX(CompactClientWidth);
  ContentTop := LayoutBrandRow(PageID);
  FitNotebookBelowBrand(ContentTop);
  if Compact then begin
    { Shrink the window by exactly the unused page height. }
    SpareHeight := WizardForm.InnerNotebook.Height - InstallingContentHeight;
    if SpareHeight > 0 then
      WizardForm.Height := WizardForm.Height - SpareHeight;
    FitNotebookBelowBrand(ContentTop);
  end;

  LayoutLicensePage;
  LayoutInstallingPage;

  WizardForm.Left := CenterX - WizardForm.Width div 2;
  WizardForm.Top := CenterY - WizardForm.Height div 2;
end;

procedure StopAutoAdvanceTimer;
begin
  AutoAdvanceActive := False;
  if AutoAdvanceTimer <> 0 then begin
    KillTimer(0, AutoAdvanceTimer);
    AutoAdvanceTimer := 0;
  end;
end;

{ The single gate for every automatic or programmatic Next click. Pre-license
  pages (Welcome, should Inno not have skipped it itself) may advance. The license may advance only after AcceptLicenseClick recorded the
  user's explicit acceptance; nothing else ever checks LicenseAcceptedRadio.
  Preparing, Installing and Finished are driven by Inno itself. }
function MayAutoAdvance(PageID: Integer): Boolean;
begin
  if PageID in [wpPreparing, wpInstalling, wpInfoAfter, wpFinished] then
    Result := False
  else if PageID = wpLicense then
    Result := WizardForm.LicenseAcceptedRadio.Checked
  else
    Result := True;
end;

procedure ShowManualInstallFallback;
begin
  StopAutoAdvanceTimer;
  AcceptButton.Visible := False;
  AcceptButton.Enabled := False;
  WizardForm.BackButton.Visible := False;
  WizardForm.NextButton.Caption := CustomMessage('InstallNow');
  WizardForm.NextButton.Visible := True;
  MsgBox(CustomMessage('AutoStartUnavailable'), mbError, MB_OK);
end;

{ Leave the current page through Inno's normal Next action, which runs all
  page validation and, after the license, PrepareToInstall. }
procedure AdvanceWizard;
var
  PreviousPageID: Integer;
begin
  if not MayAutoAdvance(CurrentWizardPageID) then exit;
  PreviousPageID := CurrentWizardPageID;
  StopAutoAdvanceTimer;
  AcceptButton.Visible := False;
  AcceptButton.Enabled := False;
  WizardForm.NextButton.Visible := True;
  if not WizardForm.NextButton.Enabled or not WizardForm.NextButton.CanFocus then begin
    ShowManualInstallFallback;
    exit;
  end;

  { Send the standard button message only while the control is visible,
    enabled and focusable. This runs the normal VCL event path synchronously,
    never recursively from CurPageChanged. }
  SendMessageW(WizardForm.NextButton.Handle, BM_CLICK, 0, 0);
  if not PrepareFailurePending and (CurrentWizardPageID = PreviousPageID) then
    ShowManualInstallFallback;
end;

procedure AutoAdvanceTimerProc(Arg1, Arg2, Arg3, Arg4: LongWord);
begin
  if (WizardForm = nil) or not AutoAdvanceActive then exit;
  { Skips hidden Welcome; on the license it acts only on the Retry path, where
    acceptance was already given by an explicit AcceptButton click. }
  if (AutoAdvancePageID <> CurrentWizardPageID) or
     not MayAutoAdvance(AutoAdvancePageID) then exit;
  AdvanceWizard;
end;

procedure AcceptLicenseClick(Sender: TObject);
begin
  if (CurrentWizardPageID <> wpLicense) or not AcceptButton.Enabled then exit;
  StopAutoAdvanceTimer;
  { This click is the user's explicit license acceptance. Record it in Inno's
    own license state, which is what enables its Next action. }
  WizardForm.LicenseAcceptedRadio.Checked := True;
  WizardForm.NextButton.Enabled := WizardForm.LicenseAcceptedRadio.Checked;
  AdvanceWizard;
end;

procedure RetryPreparationClick(Sender: TObject);
var
  PreviousPageID: Integer;
begin
  if not PrepareFailurePending then exit;
  PrepareFailurePending := False;
  RetryButton.Enabled := False;
  RetryButton.Visible := False;
  PreviousPageID := CurrentWizardPageID;
  { Re-enter the ordinary page flow. Inno will invoke PrepareToInstall again
    when its normal Next action reaches the preparation phase. }
  WizardForm.BackButton.Visible := True;
  WizardForm.BackButton.Enabled := True;
  if WizardForm.BackButton.CanFocus then
    SendMessageW(WizardForm.BackButton.Handle, BM_CLICK, 0, 0);
  if CurrentWizardPageID = PreviousPageID then
    MsgBox(CustomMessage('RetryBackFallback'), mbInformation, MB_OK);
end;

procedure StartAutoAdvanceTimer(CurPageID: Integer);
begin
  StopAutoAdvanceTimer;
  AutoAdvancePageID := CurPageID;
  { Hidden Welcome is skipped. A first license visit waits for the explicit
    AcceptButton click; Retry returns there with acceptance already recorded
    and re-enters the normal Next path. Silent runs use Inno's own flow. }
  if WizardSilent or not MayAutoAdvance(CurPageID) then exit;
  AutoAdvanceActive := True;
  AutoAdvanceTimer := SetTimer(0, 0, 150, CreateCallback(@AutoAdvanceTimerProc));
  if AutoAdvanceTimer = 0 then
    ShowManualInstallFallback;
end;

procedure CreateBrandControls;
begin
  BrandIcon := TBitmapImage.Create(WizardForm);
  BrandIcon.Parent := WizardForm.InnerPage;
  BrandIcon.Width := ScaleX(BrandIconSize);
  BrandIcon.Height := ScaleY(BrandIconSize);
  try
    ExtractTemporaryFile('aum.ico');
    BrandIcon.Visible := InitializeBitmapImageFromIcon(BrandIcon,
      ExpandConstant('{tmp}\aum.ico'), clNone, [32, 40, 48, 64]);
  except
    BrandIcon.Visible := False;
  end;
  if not BrandIcon.Visible then
    Log('AUM icon could not be loaded for the Setup window; text-only branding is used.');

  BrandTitle := TNewStaticText.Create(WizardForm);
  BrandTitle.Parent := WizardForm.InnerPage;
  BrandTitle.AutoSize := False;
  BrandTitle.WordWrap := False;
  BrandTitle.ShowAccelChar := False;
  BrandTitle.Font.Name := WizardForm.PageNameLabel.Font.Name;
  BrandTitle.Font.Size := WizardForm.Font.Size + 5;
  BrandTitle.Font.Style := [fsBold];
  BrandTitle.Caption := '{#AppName}';

  BrandSubtitle := TNewStaticText.Create(WizardForm);
  BrandSubtitle.Parent := WizardForm.InnerPage;
  BrandSubtitle.AutoSize := False;
  BrandSubtitle.WordWrap := True;
  BrandSubtitle.ShowAccelChar := False;
end;

procedure CreateAcceptButton;
var
  Caption: String;
  ButtonWidth: Integer;
begin
  Caption := CustomMessage('AcceptAndInstall');
  ButtonWidth := WizardForm.CalculateButtonWidth([Caption]);
  if ButtonWidth < WizardForm.NextButton.Width then
    ButtonWidth := WizardForm.NextButton.Width;
  AcceptButton := TNewButton.Create(WizardForm);
  AcceptButton.Parent := WizardForm;
  { Right-aligned where Next normally sits, beside Cancel. }
  AcceptButton.SetBounds(
    WizardForm.NextButton.Left + WizardForm.NextButton.Width - ButtonWidth,
    WizardForm.NextButton.Top, ButtonWidth, WizardForm.NextButton.Height);
  AcceptButton.Anchors := WizardForm.NextButton.Anchors;
  AcceptButton.TabOrder := WizardForm.NextButton.TabOrder;
  AcceptButton.Caption := Caption;
  AcceptButton.Visible := False;
  AcceptButton.Enabled := False;
  AcceptButton.OnClick := @AcceptLicenseClick;
end;

procedure InitializeWizard;
begin
  WizardDefaultWidth := WizardForm.Width;
  WizardDefaultHeight := WizardForm.Height;
  WizardForm.Caption := '{#AppName} {#AppVersion}';
  WizardForm.BackButton.Visible := False;
  { Next is deliberately still visible here: Inno skips the disabled Welcome
    page itself, before the window is first shown, only while Next is visible.
    Hiding it now would put Inno's generic Welcome page on screen until the
    timer clicked past it. CurPageChanged hides it on every later page. Silent
    runs (the updater) need Inno to click Next itself; the control stays
    invisible to a person by having no size. }
  if WizardSilent then WizardForm.NextButton.SetBounds(0, 0, 0, 0);
  { The visually hidden label stays in place as the license viewer's
    accessible name; replace Inno's generic radio-button instruction. }
  WizardForm.LicenseLabel1.Caption := CustomMessage('LicenseViewerLabel');
  CreateBrandControls;
  CreateAcceptButton;

  RetryButton := TNewButton.Create(WizardForm);
  RetryButton.Parent := WizardForm;
  RetryButton.Left := WizardForm.NextButton.Left;
  RetryButton.Top := WizardForm.NextButton.Top;
  RetryButton.Width := WizardForm.NextButton.Width;
  RetryButton.Height := WizardForm.NextButton.Height;
  RetryButton.Anchors := WizardForm.NextButton.Anchors;
  RetryButton.TabOrder := WizardForm.NextButton.TabOrder;
  RetryButton.Caption := CustomMessage('RetryPreparation');
  RetryButton.Visible := False;
  RetryButton.Enabled := False;
  RetryButton.OnClick := @RetryPreparationClick;
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  { Inno calls this again after PrepareToInstall returns an error. On that
    interactive failure, replace its disabled Next control with Retry. Silent
    runs have no wizard recovery UI and must never show the custom button. }
  if CurPageID = wpPreparing then begin
    CurrentWizardPageID := CurPageID;
    AcceptButton.Visible := False;
    AcceptButton.Enabled := False;
    ApplyWizardLayout(CurPageID);
    if PrepareFailurePending and not WizardSilent then begin
      WizardForm.NextButton.Visible := False;
      RetryButton.Enabled := True;
      RetryButton.Visible := True;
    end;
    exit;
  end;

  { Native Back can leave a failed Preparing page without using Retry. Clear
    that failure before processing the destination page's generic UI state. }
  if CurrentWizardPageID = wpPreparing then
    PrepareFailurePending := False;
  CurrentWizardPageID := CurPageID;

  ApplyWizardLayout(CurPageID);

  RetryButton.Visible := False;
  RetryButton.Enabled := False;
  AcceptButton.Visible := False;
  AcceptButton.Enabled := False;

  { Inno owns the Preparing/Finished controls. In particular, a restart-
    required preflight must retain its native Finish/restart action. }
  if CurPageID = wpFinished then
    exit;

  WizardForm.BackButton.Visible := False;
  { Silent runs (the updater) need Inno to click Next itself; the control stays
    invisible to a person by having no size. Welcome keeps it so that Inno can
    skip that page before the window is shown (see InitializeWizard). }
  WizardForm.NextButton.Visible := WizardSilent or (CurPageID = wpWelcome);
  if WizardSilent then WizardForm.NextButton.SetBounds(0, 0, 0, 0);
  WizardForm.CancelButton.Visible := True;

  if CurPageID = wpLicense then begin
    { One explicit, keyboard-reachable action accepts and installs. It is not
      the default button, so Enter while reading never accepts. }
    AcceptButton.Enabled := True;
    AcceptButton.Visible := True;
    if WizardForm.LicenseMemo.CanFocus then
      WizardForm.ActiveControl := WizardForm.LicenseMemo;
    { Last, after layout and focus: show the license from "MIT License". }
    ResetLicenseViewToTop;
  end;

  StartAutoAdvanceTimer(CurPageID);
end;

procedure DeinitializeSetup;
begin
  StopAutoAdvanceTimer;
  { Canceled or failed Setup: drop the launch guard before the process exits. }
  if AppMutexHandle <> 0 then begin
    CloseHandle(AppMutexHandle);
    AppMutexHandle := 0;
  end;
end;

function ParseVersion(const S: String; var A, B, C: Integer): Boolean;
var
  I, Part, Value, Digits: Integer;
  Ch: Char;
begin
  Result := False;
  A := 0; B := 0; C := 0;
  Part := 0; Value := 0; Digits := 0;
  for I := 1 to Length(S) do begin
    Ch := S[I];
    if Ch = '.' then begin
      if (Digits = 0) or (Part >= 2) then exit;
      if Part = 0 then A := Value else B := Value;
      Part := Part + 1; Value := 0; Digits := 0;
    end else begin
      if (Ch < '0') or (Ch > '9') then exit;
      if (Value > 214748364) or
         ((Value = 214748364) and (Ord(Ch) - Ord('0') > 7)) then exit;
      Value := Value * 10 + Ord(Ch) - Ord('0');
      Digits := Digits + 1;
    end;
  end;
  if (Part <> 2) or (Digits = 0) then exit;
  C := Value;
  Result := True;
end;

function CompareVersions(const Left, Right: String; var Comparison: Integer): Boolean;
var
  LA, LB, LC, RA, RB, RC: Integer;
begin
  Result := False;
  if not ParseVersion(Left, LA, LB, LC) then exit;
  if not ParseVersion(Right, RA, RB, RC) then exit;
  Comparison := 0;
  if LA < RA then Comparison := -1
  else if LA > RA then Comparison := 1
  else if LB < RB then Comparison := -1
  else if LB > RB then Comparison := 1
  else if LC < RC then Comparison := -1
  else if LC > RC then Comparison := 1;
  Result := True;
end;

function ContainsLegacyTask(const Tasks: String): Boolean;
var
  I, StartAt: Integer;
  Token, Value: String;
begin
  Result := False;
  Value := Tasks + ',';
  StartAt := 1;
  for I := 1 to Length(Value) do
    if Value[I] = ',' then begin
      Token := Trim(Copy(Value, StartAt, I - StartAt));
      if CompareText(Token, 'claudebridge') = 0 then begin
        Result := True;
        exit;
      end;
      StartAt := I + 1;
    end;
end;

function IsPreV030Executable(const ExePath: String): Boolean;
var
  Major, Minor, Revision, Build: Word;
begin
  Result := False;
  if GetVersionComponents(ExePath, Major, Minor, Revision, Build) then
    Result := (Major = 0) and (Minor < 3);
end;

function ShortcutEvidence(const LinkPath, ExpectedExe: String; var HasBridgeFlag: Boolean): Boolean;
var
  Shell, ShellApp, Link, Folder, Item: Variant;
  Target, Args, WorkingDir, AppId: String;
begin
  Result := False;
  HasBridgeFlag := False;
  try
    Shell := CreateOleObject('WScript.Shell');
    Link := Shell.CreateShortcut(LinkPath);
    Target := ExpandFileName(Link.TargetPath);
    if CompareText(Target, ExpandFileName(ExpectedExe)) <> 0 then exit;
    WorkingDir := ExpandFileName(Link.WorkingDirectory);
    if CompareText(WorkingDir, ExtractFileDir(ExpandFileName(ExpectedExe))) <> 0 then exit;
    ShellApp := CreateOleObject('Shell.Application');
    Folder := ShellApp.NameSpace(ExtractFileDir(LinkPath));
    Item := Folder.ParseName(ExtractFileName(LinkPath));
    AppId := Item.ExtendedProperty('System.AppUserModel.ID');
    if CompareText(AppId, '{#AppUserModelID}') <> 0 then exit;
    Args := Link.Arguments;
    Args := Trim(Args);
    if Args <> '' then begin
      if CompareText(Args, '--enable-claude-bridge') <> 0 then exit;
      HasBridgeFlag := True;
    end;
    Result := True;
  except
    Result := False;
  end;
end;

function RunCommandEvidence(const Command, ExpectedExe: String): Boolean;
var
  QuoteEnd, I: Integer;
  Major, Minor, Revision, Build: Word;
  Target, Args: String;
begin
  Result := False;
  if (Length(Command) < 3) or (Command[1] <> '"') then exit;
  QuoteEnd := 0;
  for I := 2 to Length(Command) do
    if Command[I] = '"' then begin QuoteEnd := I; break; end;
  if QuoteEnd = 0 then exit;
  Target := Copy(Command, 2, QuoteEnd - 2);
  if CompareText(ExpandFileName(Target), ExpandFileName(ExpectedExe)) <> 0 then exit;
  if not FileExists(Target) then exit;
  { An available version resource must confirm pre-v0.3.0. Older Rust EXEs may
    lack one; their exact legacy bridge argument is itself explicit evidence. }
  if GetVersionComponents(Target, Major, Minor, Revision, Build) and
     not IsPreV030Executable(Target) then exit;
  Args := Trim(Copy(Command, QuoteEnd + 1, Length(Command)));
  Result := CompareText(Args, '--enable-claude-bridge') = 0;
end;

function SamePath(const Left, Right: String): Boolean;
begin
  Result := CompareText(ExpandFileName(Left), ExpandFileName(Right)) = 0;
end;

function HasMatchingOptInMarker(const ExePath: String; var MarkerState: String): Boolean;
var
  MarkerExe, Bridge: String;
begin
  Result := False;
  MarkerState := '';
  if not RegQueryStringValue(HKCU, '{#MigrationKey}', 'State', MarkerState) or
     ((CompareText(MarkerState, 'Pending') <> 0) and
      (CompareText(MarkerState, 'Done') <> 0)) then exit;
  Result :=
    RegQueryStringValue(HKCU, '{#MigrationKey}', 'InstallExe', MarkerExe) and
    SamePath(MarkerExe, ExePath) and
    RegQueryStringValue(HKCU, '{#MigrationKey}', 'BridgeOptIn', Bridge) and
    (Bridge = '1');
end;

procedure DetectLegacyBridgeChoice;
var
  Tasks, Command, MarkerState: String;
  HasBridgeFlag: Boolean;
begin
  LegacyEvidenceCaptured := False;
  LegacyBridgeEnabled := False;
  LegacyStartMenuOwned := False;
  LegacyRunOwned := False;
  if not PreviousInstallFound then exit;
  if MigrationMarkerExists then begin
    { Pending/Done records with positive prior evidence authorize shortcut
      cleanup only. They never make legacy evidence eligible for migration. }
    if not HasMatchingOptInMarker(PreviousInstallPath + '\{#AppExe}', MarkerState) then exit;
    if ShortcutEvidence(ExpandConstant('{autoprograms}\{#StartMenuGroup}.lnk'),
        PreviousInstallPath + '\{#AppExe}', HasBridgeFlag) and HasBridgeFlag then
      LegacyStartMenuOwned := True;
    if RegQueryStringValue(HKCU, '{#RunKey}', '{#RunValueName}', Command) and
        RunCommandEvidence(Command, PreviousInstallPath + '\{#AppExe}') then
      LegacyRunOwned := True;
    exit;
  end;
  if not PreviousInstallIsLegacy then exit;
  if RegQueryStringValue(HKCU, '{#UninstallKey}', 'Inno Setup: Selected Tasks', Tasks) then begin
    if ContainsLegacyTask(Tasks) then begin
      LegacyBridgeEnabled := True;
      LegacyEvidenceCaptured := True;
    end;
  end;
  if ShortcutEvidence(ExpandConstant('{autoprograms}\{#StartMenuGroup}.lnk'),
      PreviousInstallPath + '\{#AppExe}', HasBridgeFlag) then begin
    LegacyStartMenuOwned := True;
    if HasBridgeFlag then begin
      LegacyBridgeEnabled := True;
      LegacyEvidenceCaptured := True;
    end;
  end;
  if RegQueryStringValue(HKCU, '{#RunKey}', '{#RunValueName}', Command) and
      RunCommandEvidence(Command, PreviousInstallPath + '\{#AppExe}') then begin
    LegacyRunOwned := True;
    LegacyBridgeEnabled := True;
    LegacyEvidenceCaptured := True;
  end;
end;

function InitializeSetup(): Boolean;
var
  VersionText, StoredPath: String;
  Comparison: Integer;
begin
  Result := False;
  PreviousInstallFound := RegKeyExists(HKCU, '{#UninstallKey}');
  MigrationMarkerExists := RegKeyExists(HKCU, '{#MigrationKey}');
  PreviousInstallIsLegacy := False;
  ExistingLegacyPortable := False;
  if PreviousInstallFound then begin
    if not RegQueryStringValue(HKCU, '{#UninstallKey}', 'DisplayVersion', VersionText) or
       not CompareVersions(VersionText, '{#AppVersion}', Comparison) then begin
      MsgBox(CustomMessage('VersionCheckFailed'), mbError, MB_OK);
      exit;
    end;
    if Comparison > 0 then begin
      MsgBox(FmtMessage(CustomMessage('DowngradeBlocked'), [VersionText, '{#AppVersion}']), mbError, MB_OK);
      exit;
    end;
    if not RegQueryStringValue(HKCU, '{#UninstallKey}', 'Inno Setup: App Path', StoredPath) then begin
      MsgBox(CustomMessage('VersionCheckFailed'), mbError, MB_OK);
      exit;
    end;
    PreviousInstallPath := RemoveBackslashUnlessRoot(StoredPath);
    if not CompareVersions(VersionText, '{#LegacyMigrationCutoff}', Comparison) then begin
      MsgBox(CustomMessage('VersionCheckFailed'), mbError, MB_OK);
      exit;
    end;
    PreviousInstallIsLegacy := Comparison < 0;
    DetectLegacyBridgeChoice;
  end;
  Result := True;
end;

function IsPre030RunOptIn(const Command: String; var ExePath: String): Boolean;
var
  QuoteEnd, I: Integer;
  Major, Minor, Revision, Build: Word;
  Args: String;
begin
  Result := False;
  ExePath := '';
  if (Length(Command) < 3) or (Command[1] <> '"') then exit;
  QuoteEnd := 0;
  for I := 2 to Length(Command) do
    if Command[I] = '"' then begin QuoteEnd := I; break; end;
  if QuoteEnd = 0 then exit;
  ExePath := Copy(Command, 2, QuoteEnd - 2);
  if (CompareText(ExtractFileName(ExePath), '{#AppExe}') <> 0) or
     not FileExists(ExePath) then exit;
  Args := Trim(Copy(Command, QuoteEnd + 1, Length(Command)));
  if CompareText(Args, '--enable-claude-bridge') <> 0 then exit;
  if GetVersionComponents(ExePath, Major, Minor, Revision, Build) and
     not IsPreV030Executable(ExePath) then exit;
  Result := True;
end;

procedure DetectPortableRunOptIn;
var
  Command: String;
begin
  if PreviousInstallFound or MigrationMarkerExists then exit;
  if RegQueryStringValue(HKCU, '{#RunKey}', '{#RunValueName}', Command) and
      IsPre030RunOptIn(Command, LegacyPortablePath) then begin
    LegacyEvidenceCaptured := True;
    LegacyBridgeEnabled := True;
  end;
end;

function ShouldCreateStartMenuShortcut(): Boolean;
begin
  Result := not FileExists(ExpandConstant('{autoprograms}\{#StartMenuGroup}.lnk'));
end;

function WriteMigrationMarker: Boolean;
var
  ExistingState, ExistingExe, ExistingBridge, ExePath, State: String;
begin
  Result := False;
  MigrationMarkerReady := False;
  ExePath := ExpandConstant('{app}\{#AppExe}');
  if RegKeyExists(HKCU, '{#MigrationKey}') then begin
    if RegQueryStringValue(HKCU, '{#MigrationKey}', 'State', ExistingState) and
       RegQueryStringValue(HKCU, '{#MigrationKey}', 'InstallExe', ExistingExe) and
       SamePath(ExistingExe, ExePath) then begin
      if CompareText(ExistingState, 'Done') = 0 then begin
        Result := True;
        if RegQueryStringValue(HKCU, '{#MigrationKey}', 'BridgeOptIn', ExistingBridge) and
           (ExistingBridge = '1') then
          MigrationMarkerReady := True;
        exit;
      end;
      if (CompareText(ExistingState, 'Pending') = 0) and
         RegQueryStringValue(HKCU, '{#MigrationKey}', 'BridgeOptIn', ExistingBridge) and
         (ExistingBridge = '1') then begin
        MigrationMarkerReady := True;
        Result := True;
        exit;
      end;
    end;
    { Preserve every existing marker, especially Pending and terminal Done. }
    Result := not LegacyEvidenceCaptured;
    exit;
  end;

  if not (LegacyEvidenceCaptured and LegacyBridgeEnabled) then begin
    { Do not make Done terminal until the install actually succeeds. }
    Result := True;
    exit;
  end;
  State := 'Pending';
  Result := RegWriteStringValue(HKCU, '{#MigrationKey}', 'InstallExe', ExePath);
  if not Result then begin
    RegDeleteKeyIfEmpty(HKCU, '{#MigrationKey}');
    exit;
  end;
  Result := RegWriteStringValue(HKCU, '{#MigrationKey}', 'BridgeOptIn', '1');
  if not Result then begin
    RegDeleteValue(HKCU, '{#MigrationKey}', 'InstallExe');
    RegDeleteKeyIfEmpty(HKCU, '{#MigrationKey}');
    exit;
  end;
  { State is written last, so a partial write is never consumable. }
  Result := RegWriteStringValue(HKCU, '{#MigrationKey}', 'State', State);
  if Result then
    MigrationMarkerReady := State = 'Pending'
  else begin
    RegDeleteValue(HKCU, '{#MigrationKey}', 'BridgeOptIn');
    RegDeleteValue(HKCU, '{#MigrationKey}', 'InstallExe');
    RegDeleteKeyIfEmpty(HKCU, '{#MigrationKey}');
  end;
end;

procedure RefreshOwnedStartMenuShortcut;
var
  Shell, Link: Variant;
  LinkPath: String;
begin
  if not LegacyStartMenuOwned then exit;
  LinkPath := ExpandConstant('{autoprograms}\{#StartMenuGroup}.lnk');
  try
    Shell := CreateOleObject('WScript.Shell');
    Link := Shell.CreateShortcut(LinkPath);
    Link.TargetPath := ExpandConstant('{app}\{#AppExe}');
    Link.Arguments := '';
    Link.WorkingDirectory := ExpandConstant('{app}');
    Link.Save;
  except
    Log('Could not refresh the verified AUM Start Menu shortcut; it was left unchanged.');
  end;
end;

procedure RemoveMigratedRunFlag;
var
  Command: String;
begin
  if not (LegacyRunOwned and MigrationMarkerReady) then exit;
  Command := '"' + ExpandConstant('{app}\{#AppExe}') + '"';
  if not RegWriteStringValue(HKCU, '{#RunKey}', '{#RunValueName}', Command) then
    Log('Could not remove the migrated Claude bridge argument from the AUM Run value.');
end;

function TryReserveAumMutex(): Boolean;
begin
  Result := False;
  MutexWin32Error := 0;
  if CheckForMutexes('{#AppMutexName}') then exit;
  SetLastError(0);
  AppMutexHandle := CreateMutexW(0, False, '{#AppMutexName}');
  MutexWin32Error := GetLastError();
  if AppMutexHandle = 0 then exit;
  if MutexWin32Error = 183 then begin
    CloseHandle(AppMutexHandle);
    AppMutexHandle := 0;
    exit;
  end;
  Result := True;
end;

procedure ReleaseAumReservation();
begin
  if AppMutexHandle <> 0 then begin
    CloseHandle(AppMutexHandle);
    AppMutexHandle := 0;
  end;
end;

function WaitForAumReservation(AllowWait, UninstallContext: Boolean; var ErrorText: String): Boolean;
var
  Asked, StillRunning: Boolean;
  PromptText: String;
  WaitTicks: Integer;
begin
  Result := False;
  MutexCheckFailed := False;
  Asked := False;
  WaitTicks := 0;
  while True do begin
    if TryReserveAumMutex() then begin
      Result := True;
      exit;
    end;
    StillRunning := CheckForMutexes('{#AppMutexName}');
    if not StillRunning then begin
      MutexCheckFailed := True;
      ErrorText := FmtMessage(CustomMessage('MutexFailure'), [IntToStr(MutexWin32Error)]);
      exit;
    end;
    if not AllowWait then begin
      ErrorText := CustomMessage('RunningBlocker');
      exit;
    end;
    if not Asked then begin
      if UninstallContext then
        PromptText := CustomMessage('UninstallRunningWait')
      else
        PromptText := CustomMessage('RunningBlocker');
      if MsgBox(PromptText, mbConfirmation, MB_OKCANCEL) <> IDOK then begin
        if UninstallContext then
          ErrorText := CustomMessage('UninstallRunningBlocker')
        else
          ErrorText := CustomMessage('RunningBlocker');
        exit;
      end;
      Asked := True;
    end;
    { InitializeUninstall runs before UninstallProgressForm exists. Keep the
      uninstall preflight independent of both forms; Setup may repaint its wizard. }
    if not UninstallContext then WizardForm.Update;
    Sleep(500);
    WaitTicks := WaitTicks + 1;
    if WaitTicks >= 20 then begin
      if UninstallContext then
        PromptText := CustomMessage('UninstallStillBlocked')
      else
        PromptText := CustomMessage('RunningStillBlocked');
      if MsgBox(PromptText, mbConfirmation, MB_OKCANCEL) <> IDOK then begin
        if UninstallContext then
          ErrorText := CustomMessage('UninstallRunningBlocker')
        else
          ErrorText := CustomMessage('RunningBlocker');
        exit;
      end;
      WaitTicks := 0;
    end;
  end;
end;

function FailPreparation(const ErrorText: String): String;
begin
  PrepareFailurePending := True;
  Result := ErrorText;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ErrorText, AppExePath: String;
begin
  PrepareFailurePending := False;
  Result := '';
  if PreviousInstallFound and
     not SamePath(PreviousInstallPath, ExpandConstant('{app}')) then begin
    Result := FailPreparation(CustomMessage('InstallPathMismatch'));
    exit;
  end;
  AppExePath := ExpandConstant('{app}\{#AppExe}');
  if not PreviousInstallFound then begin
    DetectPortableRunOptIn;
    if FileExists(AppExePath) then begin
      if LegacyEvidenceCaptured and SamePath(LegacyPortablePath, AppExePath) then begin
        ExistingLegacyPortable := True;
        LegacyRunOwned := True;
      end else begin
        Result := FailPreparation(CustomMessage('InstallPathOccupied'));
        exit;
      end;
    end else begin
      { A Portable instance in another folder is separate; don't migrate or edit it. }
      LegacyEvidenceCaptured := False;
      LegacyBridgeEnabled := False;
      LegacyPortablePath := '';
    end;
  end;
  if not WaitForAumReservation(not WizardSilent, False, ErrorText) then begin
    Result := FailPreparation(ErrorText);
    exit;
  end;
  if not WriteMigrationMarker then begin
    if AppMutexHandle <> 0 then begin
      CloseHandle(AppMutexHandle);
      AppMutexHandle := 0;
    end;
    Result := FailPreparation(CustomMessage('MigrationPersistenceFailed'));
  end;
end;

function InitializeUninstall(): Boolean;
var
  ErrorText: String;
begin
  Result := WaitForAumReservation(not UninstallSilent, True, ErrorText);
  if (not Result) and (not UninstallSilent) then begin
    if MutexCheckFailed then
      MsgBox(CustomMessage('UninstallMutexFailure'), mbError, MB_OK)
    else
      MsgBox(CustomMessage('UninstallRunningBlocker'), mbError, MB_OK);
  end;
end;

{ v0.1.0-v0.2.0 set AppMutex to this same name. Inno appends to the existing
  uninstall log on upgrade, so an installation first made by one of those
  versions keeps that utMutexCheck record in unins000.dat, and the uninstaller
  runs Inno's own AppMutex check right after usAppMutexCheck. That check would
  find the reservation taken by InitializeUninstall in this very process and
  report AUM as running until the user cancels. Release the reservation for
  that check, then take it again at usUninstall, before any file is removed.
  Abort at usUninstall is supported by Inno and removes nothing. }
procedure GuardAumUninstallStep(CurUninstallStep: TUninstallStep);
var
  Running: Boolean;
begin
  if CurUninstallStep = usAppMutexCheck then begin
    ReleaseAumReservation;
    exit;
  end;
  if CurUninstallStep <> usUninstall then exit;
  if TryReserveAumMutex() then exit;
  Running := CheckForMutexes('{#AppMutexName}');
  Log('AUM reservation could not be taken again at usUninstall (running: ' +
    IntToStr(Ord(Running)) + ', Win32 error ' + IntToStr(MutexWin32Error) +
    '); nothing was removed.');
  if not UninstallSilent then begin
    if Running then
      MsgBox(CustomMessage('UninstallRunningBlocker'), mbError, MB_OK)
    else
      MsgBox(CustomMessage('UninstallMutexFailure'), mbError, MB_OK);
  end;
  Abort;
end;

{ Compact uninstall window with the same brand row as Setup: icon, name and
  version, then Inno's native status text and real progress bar. Inno's own
  confirmation precedes this form; silent uninstall shows no form. }
procedure InitializeUninstallProgressForm();
var
  Form: TUninstallProgressForm;
  Icon: TBitmapImage;
  Title, Subtitle: TNewStaticText;
  CenterX, CenterY, BottomGap, TextLeft, TextWidth, ContentTop, ContentHeight, Spare: Integer;
begin
  if UninstallSilent then exit;
  Form := UninstallProgressForm;
  CenterX := Form.Left + Form.Width div 2;
  CenterY := Form.Top + Form.Height div 2;
  BottomGap := Form.InnerPage.ClientHeight -
    (Form.InnerNotebook.Top + Form.InnerNotebook.Height);
  if BottomGap < 0 then
    BottomGap := 0;

  Form.MainPanel.Visible := False;
  Form.Bevel1.Visible := False;
  Form.ClientWidth := ScaleX(CompactClientWidth);

  Icon := TBitmapImage.Create(Form);
  Icon.Parent := Form.InnerPage;
  Icon.Width := ScaleX(BrandIconSize);
  Icon.Height := ScaleY(BrandIconSize);
  try
    Icon.Visible := InitializeBitmapImageFromIcon(Icon,
      ExpandConstant('{app}\aum.ico'), clNone, [32, 40, 48, 64]);
  except
    Icon.Visible := False;
  end;
  Icon.Left := Form.InnerNotebook.Left;
  Icon.Top := ScaleY(BrandTop);
  if Icon.Visible then
    TextLeft := Icon.Left + Icon.Width + ScaleX(BrandTextGap)
  else
    TextLeft := Form.InnerNotebook.Left;
  TextWidth := Form.InnerPage.ClientWidth - TextLeft - Form.InnerNotebook.Left;

  Title := TNewStaticText.Create(Form);
  Title.Parent := Form.InnerPage;
  Title.AutoSize := False;
  Title.WordWrap := False;
  Title.ShowAccelChar := False;
  Title.Font.Name := Form.PageNameLabel.Font.Name;
  Title.Font.Size := Form.Font.Size + 5;
  Title.Font.Style := [fsBold];
  Title.Caption := '{#AppName}';
  Title.SetBounds(TextLeft, Icon.Top, TextWidth, Title.Height);
  Title.AdjustHeight;

  Subtitle := TNewStaticText.Create(Form);
  Subtitle.Parent := Form.InnerPage;
  Subtitle.AutoSize := False;
  Subtitle.WordWrap := True;
  Subtitle.ShowAccelChar := False;
  Subtitle.Caption := 'v{#AppVersion}';
  Subtitle.SetBounds(TextLeft, Title.Top + Title.Height + ScaleY(2), TextWidth, Subtitle.Height);
  Subtitle.AdjustHeight;

  ContentTop := Subtitle.Top + Subtitle.Height;
  if Icon.Visible and (Icon.Top + Icon.Height > ContentTop) then
    ContentTop := Icon.Top + Icon.Height;
  ContentTop := ContentTop + ScaleY(BrandContentGap);

  Form.InnerNotebook.Top := ContentTop;
  Form.InnerNotebook.Height := Form.InnerPage.ClientHeight - ContentTop - BottomGap;
  Form.StatusLabel.SetBounds(0, 0, Form.InstallingPage.ClientWidth, Form.StatusLabel.Height);
  Form.ProgressBar.SetBounds(0, Form.StatusLabel.Height + ScaleY(StatusGaugeGap),
    Form.InstallingPage.ClientWidth, Form.ProgressBar.Height);
  ContentHeight := Form.StatusLabel.Height + ScaleY(StatusGaugeGap) + Form.ProgressBar.Height;

  { Shrink by exactly the unused page height, then keep the window centred. }
  Spare := Form.InnerNotebook.Height - ContentHeight;
  if Spare > 0 then
    Form.Height := Form.Height - Spare;
  Form.InnerNotebook.Height := Form.InnerPage.ClientHeight - ContentTop - BottomGap;
  Form.Left := CenterX - Form.Width div 2;
  Form.Top := CenterY - Form.Height div 2;
end;

function WriteCompletedMigrationMarker: Boolean;
var
  ExePath: String;
begin
  Result := True;
  if RegKeyExists(HKCU, '{#MigrationKey}') then exit;
  ExePath := ExpandConstant('{app}\{#AppExe}');
  Result := RegWriteStringValue(HKCU, '{#MigrationKey}', 'InstallExe', ExePath);
  if not Result then begin
    RegDeleteKeyIfEmpty(HKCU, '{#MigrationKey}');
    Log('Could not record completed migration state after successful installation.');
    exit;
  end;
  Result := RegWriteStringValue(HKCU, '{#MigrationKey}', 'State', 'Done');
  if not Result then begin
    RegDeleteValue(HKCU, '{#MigrationKey}', 'InstallExe');
    RegDeleteKeyIfEmpty(HKCU, '{#MigrationKey}');
    Log('Could not record completed migration state after successful installation.');
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  LaunchParams: String;
begin
  if CurStep = ssPostInstall then begin
    InstallCompleted := True;
    { With no positive evidence, write terminal Done only after installation
      completed. A failed or canceled setup can therefore retry migration. }
    WriteCompletedMigrationMarker;
    { Positive-evidence markers were persisted during PrepareToInstall. }
    if MigrationMarkerReady then begin
      RefreshOwnedStartMenuShortcut;
      RemoveMigratedRunFlag;
    end;
    { Files and registry are complete. Release the launch guard before ssDone. }
    if AppMutexHandle <> 0 then begin
      CloseHandle(AppMutexHandle);
      AppMutexHandle := 0;
    end;
    { Minimal success state on the compact view; there is no Finished page
      to click through unless Inno needs its native restart prompt. }
    if not WizardSilent then begin
      WizardForm.StatusLabel.Caption := CustomMessage('InstallComplete');
      WizardForm.StatusLabel.Update;
    end;
    exit;
  end;
  if (CurStep <> ssDone) or not InstallCompleted or WizardSilent or InstallLaunchAttempted then exit;
  { ssDone is emitted only after a successful install. There is no [Run]
    postinstall entry, so this is the sole interactive launch point. }
  InstallLaunchAttempted := True;
  LaunchParams := '';
  if not ExecAsOriginalUser(ExpandConstant('{app}\{#AppExe}'), LaunchParams, ExpandConstant('{app}'),
      SW_SHOWNORMAL, ewNoWait, ResultCode) then
    MsgBox(FmtMessage(CustomMessage('LaunchFailed'), [IntToStr(ResultCode)]), mbError, MB_OK)
  else
    { AUM is already starting; keep the completed view briefly so Setup hands
      over visibly instead of vanishing. Not a progress delay: install is done. }
    Sleep(CompletionHoldMs);
end;

{ True when an AUM Run command starts ExpectedExe (any arguments), or is the
  empty value older installers wrote. A command for another copy, such as a
  portable AUM, is the user's own choice and is never treated as owned. }
function RunValueOwnedByInstall(const Command, ExpectedExe: String): Boolean;
var
  QuoteEnd, I: Integer;
  Target: String;
begin
  Result := False;
  if Trim(Command) = '' then begin
    Result := True;
    exit;
  end;
  if Command[1] = '"' then begin
    QuoteEnd := 0;
    for I := 2 to Length(Command) do
      if Command[I] = '"' then begin QuoteEnd := I; break; end;
    if QuoteEnd = 0 then exit;
    Target := Copy(Command, 2, QuoteEnd - 2);
  end else
    Target := Trim(Command);
  Result := CompareText(ExpandFileName(Target), ExpandFileName(ExpectedExe)) = 0;
end;

{ Uninstall-only, after the running-instance guard and file removal: delete
  the exact AUM Run value when it belongs to this installation. }
procedure RemoveOwnedRunValue();
var
  Command: String;
begin
  if not RegValueExists(HKCU, '{#RunKey}', '{#RunValueName}') then exit;
  if not RegQueryStringValue(HKCU, '{#RunKey}', '{#RunValueName}', Command) then exit;
  if not RunValueOwnedByInstall(Command, ExpandConstant('{app}\{#AppExe}')) then exit;
  if not RegDeleteValue(HKCU, '{#RunKey}', '{#RunValueName}') then
    Log('Could not remove the AUM Run value.');
end;

var
  ForeignRunValueSaved: Boolean;
  ForeignRunValue: String;

{ v0.1.0-v0.2.0 logged an unconditional uninsdeletevalue for this Run value.
  Inno appends to the existing uninstall log on upgrade (UninstallLogMode
  append) and that entry deletes the value whatever it holds. The log is not
  edited: at usUninstall, before the log runs, keep a copy of a value that
  starts another AUM copy, and put it back afterwards only if it was removed. }
procedure SaveForeignRunValue();
var
  Command: String;
begin
  ForeignRunValueSaved := False;
  if not RegQueryStringValue(HKCU, '{#RunKey}', '{#RunValueName}', Command) then exit;
  if RunValueOwnedByInstall(Command, ExpandConstant('{app}\{#AppExe}')) then exit;
  ForeignRunValue := Command;
  ForeignRunValueSaved := True;
end;

procedure RestoreForeignRunValue();
begin
  if not ForeignRunValueSaved then exit;
  ForeignRunValueSaved := False;
  { A value present now was not removed by the log; never overwrite it. }
  if RegValueExists(HKCU, '{#RunKey}', '{#RunValueName}') then exit;
  if RegWriteStringValue(HKCU, '{#RunKey}', '{#RunValueName}', ForeignRunValue) then
    Log('Restored the Run value of another AUM copy after the uninstall log removed it.')
  else
    Log('Could not restore the Run value of another AUM copy.');
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: String;
begin
  { First: may Abort at usUninstall, before anything is saved or removed. }
  GuardAumUninstallStep(CurUninstallStep);
  if CurUninstallStep = usUninstall then begin
    SaveForeignRunValue();
    exit;
  end;
  if CurUninstallStep <> usPostUninstall then
    exit;
  RestoreForeignRunValue();
  RemoveOwnedRunValue();
  DataDir := ExpandConstant('{#AppDataDirectory}');
  if not DirExists(DataDir) then
    exit;
  { Ask at the end of uninstall; silent uninstalls preserve user data. }
  if UninstallSilent then
    exit;
  { CustomMessages are not constant-expanded; show the real folder path. }
  if MsgBox(FmtMessage(CustomMessage('RemoveSettings'), [DataDir]), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
  begin
    DeleteFile(DataDir + '\settings.json');
    DeleteFile(DataDir + '\alert-state.json');
    { Remove only the AUM directory if empty; user files keep it present. }
    RemoveDir(DataDir);
  end;
end;

{ Always called, also when the uninstall log raised before usPostUninstall. }
procedure DeinitializeUninstall();
begin
  RestoreForeignRunValue();
  ReleaseAumReservation;
end;
