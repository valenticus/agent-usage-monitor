# Privacy and update data

This note supplements the provider-specific behavior described in the README.

## English

### Current v0.4.1 release

The in-app application update checker and updater are disabled. AUM makes no
application-update requests in this release. Microsoft Store and Homebrew manage
their packages through their own channels; GitHub Installer and Portable users
can check Releases manually.

Provider usage refresh is separate. Codex data is read from the local Codex
app-server. Claude integrations are optional and off by default; AUM does not
read Claude credentials or conversation transcripts.

### Future updater builds

If a later release enables the updater after separate security and release
approvals, update metadata and package requests go to public GitHub release
endpoints over HTTPS. GitHub receives the request IP address and ordinary HTTP
metadata. AUM does not send provider usage, credentials, conversation data,
settings, or a user account identifier in those requests. Updater consent and
recovery state are stored locally in the per-user AUM data directory.

Homebrew and Microsoft Store installations remain managed by those channels and
do not self-replace through the AUM updater. Update consent, where offered, is
separate from provider configuration and can be revoked in AUM.

## Українська

### Поточний випуск v0.4.1

Вбудовану перевірку оновлень програми та updater вимкнено. У цьому випуску AUM
не надсилає запитів щодо оновлення програми. Пакети Microsoft Store і Homebrew
оновлюються їхніми каналами; користувачі GitHub Installer і Portable можуть
перевіряти Releases вручну.

Оновлення даних провайдерів працює окремо. Дані Codex читаються з локального
app-server. Інтеграції Claude необов'язкові й типово вимкнені; AUM не читає
облікові дані Claude або історію розмов.

### Майбутні збірки з updater

Якщо пізніший випуск увімкне updater після окремого схвалення безпеки та релізу,
запити метаданих і пакетів надходитимуть через HTTPS до публічних GitHub release
endpoints. GitHub отримує IP-адресу запиту та звичайні HTTP-метадані. AUM не
надсилає використання провайдерів, облікові дані, дані розмов, налаштування або
ідентифікатор облікового запису. Згода на updater і стан відновлення зберігаються
локально в каталозі даних AUM поточного користувача.

Встановлення Homebrew і Microsoft Store оновлюються відповідними каналами й не
замінюють себе через updater AUM. Згода на оновлення, якщо її буде запропоновано,
не пов'язана з налаштуваннями провайдерів і може бути відкликана в AUM.

## Polski

### Aktualne wydanie v0.4.1

Wbudowane sprawdzanie aktualizacji aplikacji oraz updater są wyłączone. W tym
wydaniu AUM nie wysyła żądań dotyczących aktualizacji aplikacji. Pakiety Microsoft
Store i Homebrew są aktualizowane własnymi kanałami; użytkownicy GitHub Installer
i Portable mogą ręcznie sprawdzać Releases.

Odświeżanie danych dostawców działa osobno. Dane Codex są odczytywane z lokalnego
app-servera. Integracje Claude są opcjonalne i domyślnie wyłączone; AUM nie
odczytuje danych logowania Claude ani transkryptów rozmów.

### Przyszłe wersje z updaterem

Jeśli późniejsze wydanie włączy updater po odrębnej akceptacji bezpieczeństwa i
wydania, żądania metadanych i pakietów będą kierowane przez HTTPS do publicznych
endpointów wydań projektu w GitHub. GitHub otrzymuje adres IP oraz zwykłe
metadane HTTP. AUM nie wysyła danych o użyciu dostawców, danych logowania, rozmów,
ustawień ani identyfikatora konta użytkownika. Zgoda na aktualizacje i stan
odzyskiwania są przechowywane lokalnie w katalogu danych AUM użytkownika.

Instalacje Homebrew i Microsoft Store są zarządzane przez te kanały i nie
zastępują się przez updater AUM. Zgoda na aktualizacje, jeśli będzie dostępna,
jest niezależna od ustawień dostawców i można ją wycofać w AUM.

## Русский

### Текущий выпуск v0.4.1

Встроенная проверка обновлений приложения и updater отключены. В этом выпуске
AUM не отправляет запросы об обновлении приложения. Пакеты Microsoft Store и
Homebrew обновляются своими каналами; пользователи GitHub Installer и Portable
могут вручную проверять Releases.

Обновление данных провайдеров работает отдельно. Данные Codex читаются из
локального app-server. Интеграции Claude необязательны и по умолчанию выключены;
AUM не читает данные входа Claude или историю разговоров.

### Будущие сборки с updater

Если в более позднем выпуске updater будет включён после отдельного одобрения
безопасности и релиза, запросы метаданных и пакетов пойдут по HTTPS к публичным
GitHub release endpoints. GitHub получает IP-адрес запроса и обычные HTTP-
метаданные. AUM не отправляет данные об использовании провайдеров, учётные
данные, разговоры, настройки или идентификатор аккаунта пользователя. Согласие
на обновление и данные восстановления хранятся локально в каталоге AUM текущего
пользователя.

Установки Homebrew и Microsoft Store управляются своими каналами и не заменяют
себя через updater AUM. Согласие на обновление, если оно будет доступно, не
связано с настройками провайдеров и может быть отозвано в AUM.
