# Privacy and update data

This note supplements the provider-specific behavior described in the README.

## English

### Application update checks (v0.5.0 and later)

The GitHub installer, GitHub portable ZIP and macOS DMG editions can check for
new versions of AUM and install them in one click.

- **When:** an automatic check runs at most once every 24 hours after start-up
  and on a schedule while AUM runs, and you can check manually in
  **Settings → Updates**. It is on by default for new profiles. A profile that
  existed before v0.5.0 and never made a choice is asked once, and nothing is
  requested until you answer. You can turn automatic checks off at any time in
  **Settings → Updates**; a manual check is always your decision.
- **Where:** public GitHub release endpoints over HTTPS
  (`github.com/valenticus/agent-usage-monitor/releases/latest/download/` for the
  signed `key-status.json` and `release-manifest.json`, then the release package
  only after you press **Update**). GitHub receives the request IP address and
  ordinary HTTP metadata. AUM sends no provider usage, credentials,
  conversation data, settings or user-account identifier, and has no analytics
  or telemetry.
- **Trust:** update metadata is signed; AUM verifies the signature, package size
  and SHA-256 before installing, and refuses unsigned, tampered, revoked or
  older releases. Nothing is installed without your confirmation.
- **Local state:** your choice, the time of the last check, update recovery data
  and any downloaded package are stored only in the per-user AUM data directory.
- **Not applicable:** Microsoft Store (MSIX) installs make no update requests;
  the Store updates them. Homebrew installs and copies AUM cannot prove it
  manages only show a notice and never replace files; Homebrew is updated with
  `brew`.

Provider usage refresh is separate. Codex data is read from the local Codex
app-server. Claude integrations are optional and off by default; AUM does not
read Claude credentials or conversation transcripts.

## Українська

### Перевірка оновлень програми (v0.5.0 і новіші)

GitHub Installer, GitHub Portable ZIP і macOS DMG можуть перевіряти нові версії
AUM та встановлювати їх одним кліком.

- **Коли:** автоматична перевірка — не частіше ніж раз на 24 години, після
  запуску й за розкладом під час роботи; вручну — у **Налаштування → Оновлення**.
  Для нових профілів вона типово увімкнена. Профіль, створений до v0.5.0 без
  вибору, отримує одноразове запитання; до відповіді запитів немає. Автоматичні
  перевірки можна вимкнути в будь-який час.
- **Куди:** публічні GitHub release endpoints через HTTPS (підписані
  `key-status.json` і `release-manifest.json`; пакет — лише після натискання
  **Оновити**). GitHub бачить IP-адресу та звичайні HTTP-метадані. AUM не
  надсилає використання провайдерів, облікові дані, дані розмов, налаштування чи
  ідентифікатор облікового запису; аналітики й телеметрії немає.
- **Довіра:** метадані підписані; AUM перевіряє підпис, розмір і SHA-256 та
  відхиляє непідписані, змінені, відкликані й старіші релізи. Без вашого
  підтвердження нічого не встановлюється.
- **Локально:** вибір, час останньої перевірки, дані відновлення й завантажений
  пакет зберігаються лише в каталозі даних AUM поточного користувача.
- **Не застосовується:** Microsoft Store (MSIX) не робить запитів — оновлює Store.
  Homebrew і копії, керування якими AUM не може підтвердити, лише показують
  сповіщення й нічого не замінюють; Homebrew оновлюється через `brew`.

Оновлення даних провайдерів працює окремо. Дані Codex читаються з локального
app-server. Інтеграції Claude необов'язкові й типово вимкнені; AUM не читає
облікові дані Claude або історію розмов.

## Polski

### Sprawdzanie aktualizacji aplikacji (v0.5.0 i nowsze)

GitHub Installer, GitHub Portable ZIP i macOS DMG mogą sprawdzać nowe wersje AUM
i instalować je jednym kliknięciem.

- **Kiedy:** automatyczne sprawdzanie najwyżej raz na 24 godziny, po starcie i
  według harmonogramu podczas pracy; ręcznie w **Ustawienia → Aktualizacje**.
  W nowych profilach jest domyślnie włączone. Profil sprzed v0.5.0 bez dokonanego
  wyboru dostaje jednorazowe pytanie; do odpowiedzi nic nie jest wysyłane.
  Automatyczne sprawdzanie można wyłączyć w dowolnej chwili.
- **Dokąd:** publiczne endpointy wydań GitHub przez HTTPS (podpisane
  `key-status.json` i `release-manifest.json`; pakiet dopiero po naciśnięciu
  **Aktualizuj**). GitHub widzi adres IP i zwykłe metadane HTTP. AUM nie wysyła
  danych o użyciu dostawców, danych logowania, rozmów, ustawień ani identyfikatora
  konta; nie ma analityki ani telemetrii.
- **Zaufanie:** metadane są podpisane; AUM weryfikuje podpis, rozmiar i SHA-256 i
  odrzuca wydania niepodpisane, zmienione, unieważnione i starsze. Nic nie jest
  instalowane bez Twojego potwierdzenia.
- **Lokalnie:** wybór, czas ostatniego sprawdzenia, dane odzyskiwania i pobrany
  pakiet są przechowywane tylko w katalogu danych AUM użytkownika.
- **Nie dotyczy:** Microsoft Store (MSIX) nie wysyła żądań — aktualizuje Store.
  Homebrew i kopie, którymi AUM nie może udowodnić zarządzania, tylko pokazują
  powiadomienie i niczego nie zastępują; Homebrew aktualizuje się przez `brew`.

Odświeżanie danych dostawców działa osobno. Dane Codex są odczytywane z lokalnego
app-servera. Integracje Claude są opcjonalne i domyślnie wyłączone; AUM nie
odczytuje danych logowania Claude ani transkryptów rozmów.

## Русский

### Проверка обновлений приложения (v0.5.0 и новее)

GitHub Installer, GitHub Portable ZIP и macOS DMG могут проверять новые версии
AUM и устанавливать их в один клик.

- **Когда:** автоматическая проверка — не чаще раза в 24 часа, после запуска и по
  расписанию во время работы; вручную — в **Настройки → Обновления**. Для новых
  профилей включена по умолчанию. Профиль, созданный до v0.5.0 без сделанного
  выбора, получает единоразовый вопрос; до ответа запросов нет. Автоматические
  проверки можно отключить в любой момент.
- **Куда:** публичные GitHub release endpoints по HTTPS (подписанные
  `key-status.json` и `release-manifest.json`; пакет — только после нажатия
  **Обновить**). GitHub видит IP-адрес и обычные HTTP-метаданные. AUM не
  отправляет данные об использовании провайдеров, учётные данные, разговоры,
  настройки или идентификатор аккаунта; аналитики и телеметрии нет.
- **Доверие:** метаданные подписаны; AUM проверяет подпись, размер и SHA-256 и
  отклоняет неподписанные, изменённые, отозванные и более старые выпуски. Без
  вашего подтверждения ничего не устанавливается.
- **Локально:** выбор, время последней проверки, данные восстановления и
  загруженный пакет хранятся только в каталоге данных AUM текущего пользователя.
- **Не применяется:** Microsoft Store (MSIX) запросов не делает — обновляет
  Store. Homebrew и копии, управление которыми AUM не может подтвердить, лишь
  показывают уведомление и ничего не заменяют; Homebrew обновляется через `brew`.

Обновление данных провайдеров работает отдельно. Данные Codex читаются из
локального app-server. Интеграции Claude необязательны и по умолчанию выключены;
AUM не читает данные входа Claude или историю разговоров.
