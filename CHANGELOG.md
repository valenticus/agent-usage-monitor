# Changelog / Історія змін / Historia zmian / История изменений

## English

### v0.6.3 — not released yet

- Smaller: on Windows the installed app takes about 12% less disk space, and the downloads are 6–8% smaller. On macOS Intel the installed app is about 43% smaller.
- Fixed (macOS): **GitHub repository**, **Report an issue** and **Open release** did nothing.
- Fixed (macOS): after switching update management, the **Update** button kept its previous visibility.
- Fixed (macOS): a CLI could be missed while VS Code was removing old extension versions.
- Fixed (Windows): a second Claude status-line bridge running at the same moment failed at once.
- Fixed: an extra divider in **Settings → Notifications** when the duration row is hidden.
- Changed (Windows): the processes started by Codex and Claude CLI are now ended together with them (Windows Job Objects), including when AUM quits.
- Changed: less repeated work (no unchanged alert-state writes, fewer tray icon redraws, the notification icon is prepared at build time).

### v0.6.2 — 2026-12-26

- Fixed (macOS): an update abandoned before the app was replaced no longer blocks all later updates. AUM closes it at the next start.
- Fixed (macOS): the missing gap between the two cards in **Settings → Updates**.
- Changed (macOS): update management is now a switch instead of a button.
- Windows: no functional changes.

### v0.6.1 — 2026-12-25

- Fixed: the Claude reset countdown no longer disappears when the reset falls in another year (Claude Code then prints the year).
- The first GitHub release that carries the v0.6.0 changes listed below.

### v0.6.0 — Microsoft Store only, no GitHub release

- Fixed: a subfolder in the program folder no longer breaks the in-app update of the Windows Installer edition.
- Fixed: Windows Portable, folders marked read-only by OneDrive no longer block the next update.
- Fixed: the Windows installer no longer flashes the Welcome page when it opens.
- Changed: a paused retry after a failed update now has its own message; Windows Portable names the folder when foreign files stop an update.
- Changed: a simpler updater with the same signature, size and SHA-256 checks and rollback. On Windows the reason of a failed preparation is written to `update\update-last-error.txt`.
- Changed: less background activity while idle; updates to the hidden Settings window are deferred until it is shown.
- Security: macOS tool discovery checks one open file, and a DMG is mounted only from a sealed private copy.
- Internal: Rust production code 48,120 → 35,319 non-blank lines and tests 42,625 → 27,393, compared with the pre-optimisation baseline `5c1e389`.

### v0.5.2 — 2026-12-22

- Fixed bounded redirect handling for GitHub release downloads in the signed updater.

## Українська

### v0.6.3 — ще не випущена

- Менший розмір: у Windows встановлена програма займає приблизно на 12% менше місця, а файли для завантаження на 6–8% менші. На macOS Intel встановлена програма менша приблизно на 43%.
- Виправлено (macOS): **Репозиторій GitHub**, **Повідомити про проблему** та **Відкрити реліз** нічого не робили.
- Виправлено (macOS): після перемикання керування оновленнями кнопка **Оновити** зберігала попередню видимість.
- Виправлено (macOS): CLI міг не знайтися, поки VS Code видаляв старі версії розширень.
- Виправлено (Windows): другий міст рядка стану Claude, запущений тієї ж миті, одразу завершувався помилкою.
- Виправлено: зайвий роздільник у **Налаштування → Сповіщення**, коли рядок тривалості приховано.
- Змінено (Windows): процеси, запущені Codex і Claude CLI, тепер завершуються разом із ними (Windows Job Objects), зокрема під час виходу з AUM.
- Змінено: менше повторної роботи (незмінений стан сповіщень не перезаписується, значок у треї перемальовується рідше, значок сповіщення готується під час збирання).

### v0.6.2 — 2026-12-26

- Виправлено (macOS): оновлення, покинуте до заміни програми, більше не блокує всі наступні. AUM закриває його під час наступного запуску.
- Виправлено (macOS): відсутній проміжок між двома картками в **Налаштування → Оновлення**.
- Змінено (macOS): керування оновленнями тепер тумблер замість кнопки.
- Windows: функціональних змін немає.

### v0.6.1 — 2026-12-25

- Виправлено: час до скидання ліміту Claude більше не зникає, коли скидання припадає на інший рік (тоді Claude Code пише рік).
- Перший реліз на GitHub зі змінами v0.6.0, переліченими нижче.

### v0.6.0 — лише Microsoft Store, без релізу на GitHub

- Виправлено: підпапка в папці програми більше не ламає вбудоване оновлення Windows Installer.
- Виправлено: Windows Portable, папки «лише читання» від OneDrive більше не блокують наступне оновлення.
- Виправлено: інсталятор Windows більше не блимає сторінкою привітання під час відкриття.
- Змінено: тимчасово заблокований повтор після невдалого оновлення має власне повідомлення; Windows Portable називає папку, коли оновленню заважають сторонні файли.
- Змінено: простіший механізм оновлення з тими самими перевірками підпису, розміру й SHA-256 та відкотом. У Windows причина невдалої підготовки записується в `update\update-last-error.txt`.
- Змінено: менше фонової активності під час простою; оновлення прихованого вікна налаштувань відкладаються до його показу.
- Безпека: пошук інструментів на macOS перевіряє один відкритий файл, а DMG монтується лише з опечатаної приватної копії.
- Внутрішнє: робочий Rust-код 48 120 → 35 319 непорожніх рядків, тести 42 625 → 27 393, порівняно з базою до оптимізації `5c1e389`.

### v0.5.2 — 2026-12-22

- Виправлено обробку перенаправлень під час завантаження релізів GitHub у підписаному механізмі оновлення.

## Polski

### v0.6.3 — jeszcze niewydana

- Mniejszy rozmiar: w Windows zainstalowany program zajmuje o około 12% mniej miejsca, a pliki do pobrania są o 6–8% mniejsze. Na macOS Intel zainstalowany program jest o około 43% mniejszy.
- Naprawiono (macOS): **Repozytorium GitHub**, **Zgłoś problem** i **Otwórz wydanie** nie działały.
- Naprawiono (macOS): po przełączeniu zarządzania aktualizacjami przycisk **Aktualizuj** zachowywał poprzednią widoczność.
- Naprawiono (macOS): CLI mogło nie zostać znalezione, gdy VS Code usuwał stare wersje rozszerzeń.
- Naprawiono (Windows): drugi mostek linii stanu Claude uruchomiony w tej samej chwili od razu kończył się błędem.
- Naprawiono: zbędny separator w **Ustawienia → Powiadomienia**, gdy wiersz czasu trwania jest ukryty.
- Zmieniono (Windows): procesy uruchomione przez Codex i Claude CLI są teraz kończone razem z nimi (Windows Job Objects), także przy zamykaniu AUM.
- Zmieniono: mniej powtarzanej pracy (niezmieniony stan alertów nie jest zapisywany, ikona w zasobniku jest rzadziej przerysowywana, ikona powiadomienia powstaje podczas budowania).

### v0.6.2 — 2026-12-26

- Naprawiono (macOS): aktualizacja porzucona przed zastąpieniem aplikacji nie blokuje już wszystkich kolejnych. AUM zamyka ją przy następnym uruchomieniu.
- Naprawiono (macOS): brakujący odstęp między dwiema kartami w **Ustawienia → Aktualizacje**.
- Zmieniono (macOS): zarządzanie aktualizacjami to teraz przełącznik zamiast przycisku.
- Windows: bez zmian w działaniu.

### v0.6.1 — 2026-12-25

- Naprawiono: czas do resetu limitu Claude nie znika już, gdy reset przypada w innym roku (Claude Code podaje wtedy rok).
- Pierwsze wydanie na GitHubie ze zmianami v0.6.0 wymienionymi poniżej.

### v0.6.0 — tylko Microsoft Store, bez wydania na GitHubie

- Naprawiono: podfolder w folderze programu nie psuje już wbudowanej aktualizacji wersji Windows Installer.
- Naprawiono: Windows Portable, foldery tylko do odczytu ustawione przez OneDrive nie blokują już kolejnej aktualizacji.
- Naprawiono: instalator Windows nie mruga już stroną powitalną przy otwieraniu.
- Zmieniono: wstrzymane ponowienie po nieudanej aktualizacji ma własny komunikat; Windows Portable podaje folder, gdy aktualizację zatrzymują obce pliki.
- Zmieniono: prostszy aktualizator z tymi samymi kontrolami podpisu, rozmiaru i SHA-256 oraz przywracaniem. W Windows przyczyna nieudanego przygotowania trafia do `update\update-last-error.txt`.
- Zmieniono: mniejsza aktywność w tle podczas bezczynności; aktualizacje ukrytego okna ustawień są odkładane do chwili jego wyświetlenia.
- Bezpieczeństwo: wykrywanie narzędzi w macOS sprawdza jeden otwarty plik, a DMG montowany jest tylko z zapieczętowanej prywatnej kopii.
- Wewnętrzne: kod produkcyjny Rust 48 120 → 35 319 niepustych linii, testy 42 625 → 27 393, względem bazy sprzed optymalizacji `5c1e389`.

### v0.5.2 — 2026-12-22

- Naprawiono obsługę przekierowań podczas pobierania wydań GitHub przez podpisany mechanizm aktualizacji.

## Русский

### v0.6.3 — ещё не выпущена

- Меньший размер: в Windows установленная программа занимает примерно на 12% меньше места, а файлы для загрузки на 6–8% меньше. На macOS Intel установленная программа меньше примерно на 43%.
- Исправлено (macOS): **Репозиторий GitHub**, **Сообщить о проблеме** и **Открыть релиз** ничего не делали.
- Исправлено (macOS): после переключения управления обновлениями кнопка **Обновить** сохраняла прежнюю видимость.
- Исправлено (macOS): CLI мог не находиться, пока VS Code удалял старые версии расширений.
- Исправлено (Windows): второй мост строки состояния Claude, запущенный в тот же момент, сразу завершался ошибкой.
- Исправлено: лишний разделитель в **Настройки → Уведомления**, когда строка длительности скрыта.
- Изменено (Windows): процессы, запущенные Codex и Claude CLI, теперь завершаются вместе с ними (Windows Job Objects), в том числе при выходе из AUM.
- Изменено: меньше повторной работы (неизменённое состояние уведомлений не перезаписывается, значок в трее перерисовывается реже, значок уведомления готовится при сборке).

### v0.6.2 — 2026-12-26

- Исправлено (macOS): обновление, брошенное до замены приложения, больше не блокирует все следующие. AUM закрывает его при следующем запуске.
- Исправлено (macOS): отсутствующий промежуток между двумя карточками в **Настройки → Обновления**.
- Изменено (macOS): управление обновлениями теперь переключатель вместо кнопки.
- Windows: функциональных изменений нет.

### v0.6.1 — 2026-12-25

- Исправлено: время до сброса лимита Claude больше не пропадает, когда сброс приходится на другой год (тогда Claude Code пишет год).
- Первый релиз на GitHub с изменениями v0.6.0, перечисленными ниже.

### v0.6.0 — только Microsoft Store, без релиза на GitHub

- Исправлено: вложенная папка в папке программы больше не ломает встроенное обновление Windows Installer.
- Исправлено: Windows Portable, папки «только для чтения» от OneDrive больше не блокируют следующее обновление.
- Исправлено: установщик Windows больше не мигает страницей приветствия при открытии.
- Изменено: временно заблокированный повтор после неудачного обновления получил своё сообщение; Windows Portable называет папку, когда обновлению мешают посторонние файлы.
- Изменено: более простой механизм обновления с теми же проверками подписи, размера и SHA-256 и откатом. В Windows причина неудачной подготовки записывается в `update\update-last-error.txt`.
- Изменено: меньше фоновой активности в простое; обновления скрытого окна настроек откладываются до его показа.
- Безопасность: поиск инструментов в macOS проверяет один открытый файл, а DMG монтируется только из опечатанной приватной копии.
- Внутреннее: рабочий Rust-код 48 120 → 35 319 непустых строк, тесты 42 625 → 27 393, по сравнению с базой до оптимизации `5c1e389`.

### v0.5.2 — 2026-12-22

- Исправлена обработка перенаправлений при загрузке релизов GitHub встроенным подписанным механизмом обновлений.
