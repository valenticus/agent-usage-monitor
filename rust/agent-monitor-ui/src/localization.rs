use crate::claude_refresher::ClaudeRefreshFailure;
use crate::settings::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    Uk,
    En,
    Pl,
    Ru,
}

impl Locale {
    pub fn resolve(language: Language) -> Self {
        match language {
            Language::Ukrainian => Self::Uk,
            Language::Polish => Self::Pl,
            Language::English => Self::En,
            Language::Russian => Self::Ru,
        }
    }

    pub(crate) fn claude_refresh_failure(
        self,
        failure: ClaudeRefreshFailure,
    ) -> Option<(&'static str, &'static str)> {
        let copy = match (self, failure) {
            (Self::Uk, ClaudeRefreshFailure::InvalidOverride) => (
                "Некоректний шлях Claude CLI",
                "Перевірте абсолютний шлях до вибраного виконуваного файлу Claude.",
            ),
            (Self::Uk, ClaudeRefreshFailure::PermissionDenied) => (
                "Немає доступу до Claude CLI",
                "AUM не має дозволу перевірити або запустити вибраний файл Claude.",
            ),
            (Self::Uk, ClaudeRefreshFailure::UntrustedExecutable) => (
                "Claude CLI не пройшов перевірку",
                "AUM відхилив виконуваний файл Claude через небезпечний шлях, підпис або дані розширення.",
            ),
            (Self::Uk, ClaudeRefreshFailure::UnsupportedExecutable) => (
                "Непідтримуваний файл Claude CLI",
                "Формат або архітектура виконуваного файлу Claude не підтримується цим Mac.",
            ),
            (Self::Uk, ClaudeRefreshFailure::IncompatibleCli) => (
                "Несумісний Claude CLI",
                "Claude CLI не підтримує необхідні команди версії та довідки.",
            ),
            (Self::Uk, ClaudeRefreshFailure::DiscoveryFailure) => (
                "Не вдалося перевірити Claude CLI",
                "AUM не зміг завершити безпечний пошук і перевірку Claude CLI.",
            ),
            (Self::Uk, ClaudeRefreshFailure::SpawnFailure) => (
                "Не вдалося запустити Claude CLI",
                "AUM не зміг запустити процес Claude CLI.",
            ),
            (Self::Uk, ClaudeRefreshFailure::NonzeroExit) => (
                "Claude CLI завершився з помилкою",
                "Claude CLI повернув ненульовий код завершення.",
            ),
            (Self::Uk, ClaudeRefreshFailure::Timeout) => (
                "Час очікування Claude CLI минув",
                "Перевірка або команда Claude CLI перевищила обмежений час очікування.",
            ),
            (Self::Uk, ClaudeRefreshFailure::EmptyOutput) => (
                "Claude CLI повернув порожню відповідь",
                "Процес Claude CLI завершився без виводу.",
            ),
            (Self::Uk, ClaudeRefreshFailure::UnrecognizedFormat) => (
                "Формат Claude CLI не розпізнано",
                "Вивід не містив відомих AUM рядків квот.",
            ),
            (Self::Uk, ClaudeRefreshFailure::NoQuotaValues) => (
                "У виводі Claude CLI немає даних квот",
                "Рядок квот розпізнано, але придатного значення немає.",
            ),
            (Self::Uk, ClaudeRefreshFailure::ProcessIoFailure) => (
                "Не вдалося прочитати вивід Claude CLI",
                "AUM не зміг прочитати вивід процесу Claude CLI.",
            ),
            (Self::En, ClaudeRefreshFailure::InvalidOverride) => (
                "Claude CLI path is invalid",
                "Check the absolute path configured for the Claude executable.",
            ),
            (Self::En, ClaudeRefreshFailure::PermissionDenied) => (
                "Claude CLI access was denied",
                "AUM could not inspect or run the selected Claude executable because access was denied.",
            ),
            (Self::En, ClaudeRefreshFailure::UntrustedExecutable) => (
                "Claude CLI did not pass verification",
                "AUM rejected the Claude executable because its path, signature, or extension metadata was unsafe.",
            ),
            (Self::En, ClaudeRefreshFailure::UnsupportedExecutable) => (
                "Claude executable is unsupported",
                "The Claude executable format or architecture is not supported on this Mac.",
            ),
            (Self::En, ClaudeRefreshFailure::IncompatibleCli) => (
                "Claude CLI is incompatible",
                "Claude CLI does not support the required version and help commands.",
            ),
            (Self::En, ClaudeRefreshFailure::DiscoveryFailure) => (
                "Could not verify Claude CLI",
                "AUM could not complete secure Claude CLI discovery and verification.",
            ),
            (Self::En, ClaudeRefreshFailure::SpawnFailure) => (
                "Could not start Claude CLI",
                "AUM could not start the Claude CLI process.",
            ),
            (Self::En, ClaudeRefreshFailure::NonzeroExit) => (
                "Claude CLI exited with an error",
                "Claude CLI returned a nonzero exit status.",
            ),
            (Self::En, ClaudeRefreshFailure::Timeout) => (
                "Claude CLI timed out",
                "Claude discovery or a Claude CLI command exceeded its bounded time limit.",
            ),
            (Self::En, ClaudeRefreshFailure::EmptyOutput) => (
                "Claude CLI returned no output",
                "The Claude CLI process completed without output.",
            ),
            (Self::En, ClaudeRefreshFailure::UnrecognizedFormat) => (
                "Claude CLI output format not recognized",
                "The output did not contain quota lines recognized by AUM.",
            ),
            (Self::En, ClaudeRefreshFailure::NoQuotaValues) => (
                "Claude quota values are missing",
                "A quota line was recognized, but it contained no usable value.",
            ),
            (Self::En, ClaudeRefreshFailure::ProcessIoFailure) => (
                "Could not read Claude CLI output",
                "AUM could not read the Claude CLI process output.",
            ),
            (Self::Pl, ClaudeRefreshFailure::InvalidOverride) => (
                "Nieprawidłowa ścieżka Claude CLI",
                "Sprawdź bezwzględną ścieżkę skonfigurowanego pliku Claude.",
            ),
            (Self::Pl, ClaudeRefreshFailure::PermissionDenied) => (
                "Brak dostępu do Claude CLI",
                "AUM nie może sprawdzić ani uruchomić wybranego pliku Claude z powodu braku uprawnień.",
            ),
            (Self::Pl, ClaudeRefreshFailure::UntrustedExecutable) => (
                "Claude CLI nie przeszedł weryfikacji",
                "AUM odrzucił plik Claude z powodu niezaufanej ścieżki, podpisu lub metadanych rozszerzenia.",
            ),
            (Self::Pl, ClaudeRefreshFailure::UnsupportedExecutable) => (
                "Nieobsługiwany plik Claude CLI",
                "Format lub architektura pliku Claude nie jest obsługiwana na tym Macu.",
            ),
            (Self::Pl, ClaudeRefreshFailure::IncompatibleCli) => (
                "Niezgodny Claude CLI",
                "Claude CLI nie obsługuje wymaganych poleceń wersji i pomocy.",
            ),
            (Self::Pl, ClaudeRefreshFailure::DiscoveryFailure) => (
                "Nie udało się sprawdzić Claude CLI",
                "AUM nie mógł dokończyć bezpiecznego wyszukiwania i weryfikacji Claude CLI.",
            ),
            (Self::Pl, ClaudeRefreshFailure::SpawnFailure) => (
                "Nie udało się uruchomić Claude CLI",
                "AUM nie mógł uruchomić procesu Claude CLI.",
            ),
            (Self::Pl, ClaudeRefreshFailure::NonzeroExit) => (
                "Claude CLI zakończył się błędem",
                "Claude CLI zwrócił niezerowy kod zakończenia.",
            ),
            (Self::Pl, ClaudeRefreshFailure::Timeout) => (
                "Upłynął limit czasu Claude CLI",
                "Wyszukiwanie lub polecenie Claude CLI przekroczyło ograniczony czas oczekiwania.",
            ),
            (Self::Pl, ClaudeRefreshFailure::EmptyOutput) => (
                "Claude CLI zwrócił pustą odpowiedź",
                "Proces Claude CLI zakończył się bez danych wyjściowych.",
            ),
            (Self::Pl, ClaudeRefreshFailure::UnrecognizedFormat) => (
                "Nie rozpoznano formatu Claude CLI",
                "Dane wyjściowe nie zawierały wierszy limitów rozpoznawanych przez AUM.",
            ),
            (Self::Pl, ClaudeRefreshFailure::NoQuotaValues) => (
                "Brak wartości limitów Claude",
                "Rozpoznano wiersz limitu, ale nie zawierał użytecznej wartości.",
            ),
            (Self::Pl, ClaudeRefreshFailure::ProcessIoFailure) => (
                "Nie udało się odczytać danych Claude CLI",
                "AUM nie mógł odczytać danych wyjściowych procesu Claude CLI.",
            ),
            (Self::Ru, ClaudeRefreshFailure::InvalidOverride) => (
                "Неверный путь к Claude CLI",
                "Проверьте абсолютный путь к выбранному исполняемому файлу Claude.",
            ),
            (Self::Ru, ClaudeRefreshFailure::PermissionDenied) => (
                "Нет доступа к Claude CLI",
                "AUM не удалось проверить или запустить выбранный файл Claude из-за отсутствия прав.",
            ),
            (Self::Ru, ClaudeRefreshFailure::UntrustedExecutable) => (
                "Claude CLI не прошел проверку",
                "AUM отклонил исполняемый файл Claude из-за небезопасного пути, подписи или метаданных расширения.",
            ),
            (Self::Ru, ClaudeRefreshFailure::UnsupportedExecutable) => (
                "Файл Claude CLI не поддерживается",
                "Формат или архитектура исполняемого файла Claude не поддерживается этим Mac.",
            ),
            (Self::Ru, ClaudeRefreshFailure::IncompatibleCli) => (
                "Несовместимый Claude CLI",
                "Claude CLI не поддерживает необходимые команды версии и справки.",
            ),
            (Self::Ru, ClaudeRefreshFailure::DiscoveryFailure) => (
                "Не удалось проверить Claude CLI",
                "AUM не удалось завершить безопасный поиск и проверку Claude CLI.",
            ),
            (Self::Ru, ClaudeRefreshFailure::SpawnFailure) => (
                "Не удалось запустить Claude CLI",
                "AUM не удалось запустить процесс Claude CLI.",
            ),
            (Self::Ru, ClaudeRefreshFailure::NonzeroExit) => (
                "Claude CLI завершился с ошибкой",
                "Claude CLI вернул ненулевой код завершения.",
            ),
            (Self::Ru, ClaudeRefreshFailure::Timeout) => (
                "Истекло время ожидания Claude CLI",
                "Поиск или команда Claude CLI превысили ограниченное время ожидания.",
            ),
            (Self::Ru, ClaudeRefreshFailure::EmptyOutput) => (
                "Claude CLI вернул пустой ответ",
                "Процесс Claude CLI завершился без вывода.",
            ),
            (Self::Ru, ClaudeRefreshFailure::UnrecognizedFormat) => (
                "Формат Claude CLI не распознан",
                "В выводе нет строк лимитов, распознаваемых AUM.",
            ),
            (Self::Ru, ClaudeRefreshFailure::NoQuotaValues) => (
                "В выводе Claude CLI нет значений лимитов",
                "Строка лимита распознана, но пригодного значения нет.",
            ),
            (Self::Ru, ClaudeRefreshFailure::ProcessIoFailure) => (
                "Не удалось прочитать вывод Claude CLI",
                "AUM не удалось прочитать вывод процесса Claude CLI.",
            ),
            (_, ClaudeRefreshFailure::CliMissing | ClaudeRefreshFailure::Cancelled) => {
                return None;
            }
        };
        Some(copy)
    }

    #[cfg(target_os = "macos")]
    pub fn macos_statusline_setup_hint(self) -> &'static str {
        match self {
            Self::Uk => {
                "Якщо хочете підключити AUM, скопіюйте параметр для ручного налаштування в ~/.claude/settings.json. Якщо команда statusLine вже є, збережіть її під час інтеграції AUM."
            }
            Self::En => {
                "To connect AUM, copy the setting for manual setup in ~/.claude/settings.json. If you already have a statusLine command, preserve it when integrating AUM."
            }
            Self::Pl => {
                "Aby połączyć AUM, skopiuj ustawienie do ręcznej konfiguracji w ~/.claude/settings.json. Jeśli masz już polecenie statusLine, zachowaj je przy integracji z AUM."
            }
            Self::Ru => {
                "Чтобы подключить AUM, скопируйте параметр для ручной настройки в ~/.claude/settings.json. Если команда statusLine уже есть, сохраните её при интеграции AUM."
            }
        }
    }

    #[cfg(target_os = "macos")]
    pub fn macos_statusline_helper_unavailable(self) -> &'static str {
        match self {
            Self::Uk => {
                "Для ручного налаштування потрібна програма agent-usage-monitor-claude-bridge поруч із AUM у теці з підтримуваним шляхом."
            }
            Self::En => {
                "Manual setup requires agent-usage-monitor-claude-bridge beside AUM in a supported path."
            }
            Self::Pl => {
                "Ręczna konfiguracja wymaga programu agent-usage-monitor-claude-bridge obok AUM w obsługiwanej ścieżce."
            }
            Self::Ru => {
                "Для ручной настройки нужна программа agent-usage-monitor-claude-bridge рядом с AUM в папке с поддерживаемым путём."
            }
        }
    }

    pub fn claude_bridge_error(self) -> (&'static str, &'static str) {
        match self {
            Self::Uk => (
                "Помилка мосту рядка стану",
                "AUM не отримав оновлення від рядка стану Claude Code.",
            ),
            Self::En => (
                "Status line bridge error",
                "AUM could not receive an update from the Claude Code status line.",
            ),
            Self::Pl => (
                "Błąd mostu paska stanu",
                "AUM nie otrzymał aktualizacji z paska stanu Claude Code.",
            ),
            Self::Ru => (
                "Ошибка моста строки состояния",
                "AUM не получил обновление из строки состояния Claude Code.",
            ),
        }
    }

    pub fn popup(self) -> PopupStrings {
        match self {
            Self::Uk => PopupStrings {
                usage_title: "Ліміти агентів",
                five_hour: "5 год",
                weekly: "Тиждень",
                waiting: "Очікування",
                loading: "Завантаження",
                fresh: "щойно",
                stale: "Дані застаріли",
                unavailable: "Недоступно",
                reset_unknown: "—",
                demo: "Демо · приклад",
                settings: "Налаштування",
                refresh: "Оновити",
                monitoring_disabled: "Моніторинг вимкнено",
                remaining: "ЗАЛИШОК",
                reset: "СКИДАННЯ",
                close: "Закрити",
            },
            Self::En => PopupStrings {
                usage_title: "Agent usage",
                five_hour: "5 hours",
                weekly: "Weekly",
                waiting: "Waiting",
                loading: "Loading",
                fresh: "just now",
                stale: "Stale data",
                unavailable: "Unavailable",
                reset_unknown: "—",
                demo: "Demo · sample",
                settings: "Settings",
                refresh: "Refresh",
                monitoring_disabled: "Monitoring disabled",
                remaining: "REMAINING",
                reset: "RESET",
                close: "Close",
            },
            Self::Pl => PopupStrings {
                usage_title: "Limity agentów",
                five_hour: "5 godz.",
                weekly: "Tydzień",
                waiting: "Oczekiwanie",
                loading: "Ładowanie",
                fresh: "przed chwilą",
                stale: "Nieaktualne",
                unavailable: "Niedostępne",
                reset_unknown: "—",
                demo: "Demo · próbka",
                settings: "Ustawienia",
                refresh: "Odśwież",
                monitoring_disabled: "Monitorowanie wyłączone",
                remaining: "POZOSTAŁO",
                reset: "RESET",
                close: "Zamknij",
            },
            Self::Ru => PopupStrings {
                usage_title: "Лимиты агентов",
                five_hour: "5 ч",
                weekly: "Неделя",
                waiting: "Ожидание",
                loading: "Загрузка",
                fresh: "только что",
                stale: "Данные устарели",
                unavailable: "Недоступно",
                reset_unknown: "—",
                demo: "Демо · пример",
                settings: "Настройки",
                refresh: "Обновить",
                monitoring_disabled: "Мониторинг выключен",
                remaining: "ОСТАЛОСЬ",
                reset: "СБРОС",
                close: "Закрыть",
            },
        }
    }

    pub fn settings(self) -> SettingsStrings {
        let strings = match self {
            Self::Uk => SettingsStrings {
                title: "Налаштування",
                general: "Загальне",
                agents: "Агенти",
                updates: "Оновлення",
                notifications: "Сповіщення",
                about: "Про програму",
                appearance: "Вигляд",
                theme: "Тема",
                language: "Мова",
                codex: "Codex",
                claude: "Claude",
                alerts: "Сповіщення",
                warning: "Поріг попередження",
                critical: "Критичний поріг",
                exhausted: "Сповіщати про вичерпання",
                weekly: "Тижневі ліміти",
                duration: "Тривалість вікна",
                alerts_description: "Показувати системні сповіщення, коли ліміт майже вичерпано",
                claude_note: "AUM лише читає налаштування Claude Code і ніколи їх не змінює.",
                claude_refresh: "Фонове оновлення",
                claude_refresh_description: "Кожні 5 хвилин AUM запитує ліміти у встановленого Claude CLI. Відкритий сеанс Claude Code не потрібен.",
                claude_bridge: "Живі оновлення з Claude Code",
                claude_bridge_description: "Отримувати ліміти з активних сеансів Claude Code. Потрібне одноразове ручне налаштування нижче; увімкнення нічого не змінює в Claude Code.",
                claude_bridge_cli_override: "Разовий дозвіл задано параметром --enable-claude-bridge; він діє лише для цього запуску. Слухач працює, лише коли Claude увімкнено. Щоб змінити збережений вибір, запустіть AUM без параметра.",
                statusline_title: "Рядок стану Claude Code",
                statusline_aum: "Налаштовано для AUM. Ліміти надходять, поки триває сеанс Claude Code.",
                statusline_aum_inactive: "Налаштовано для AUM, але живі оновлення вимкнено. Увімкніть «Живі оновлення з Claude Code».",
                statusline_aum_inactive_exe: "Налаштовано для AUM, але живі оновлення вимкнено. Увімкніть міст у налаштуваннях AUM або запустіть із --enable-claude-bridge.",
                statusline_free: "Потрібне ручне налаштування: скопіюйте параметр і додайте його в ~/.claude/settings.json. AUM сам не змінює Claude Code.",
                statusline_other: "Уже використовується іншою командою. AUM її не змінює; фонове оновлення працює й надалі.",
                statusline_no_settings: "Налаштувань Claude Code не знайдено. Якщо користуєтеся Claude Code, скопіюйте параметр і додайте його в ~/.claude/settings.json.",
                statusline_unreadable: "Не вдалося прочитати налаштування Claude Code. Нічого не змінено.",
                statusline_copy: "Скопіювати",
                statusline_copied: "Скопійовано",
                statusline_copy_failed: "Не вдалося скопіювати",
                statusline_path_unsupported: "Шлях до AUM містить символи, які не можна безпечно передати в команду. Перевстановіть AUM у теку без символів & ; $ % ! ^.",
                startup: "Запускати під час входу у Windows",
                startup_description: "Відкривати AgentUsageMonitor у системному треї після входу.",
                startup_error: "Не вдалося перевірити стан запуску Windows.",
                startup_windows_controlled: "Запуск вимкнено у Windows. Увімкніть AgentUsageMonitor у Параметри → Програми → Автозавантаження.",
                startup_policy_controlled: "Запуск під час входу визначає політика вашої організації.",
                startup_checking: "Перевірка стану запуску Windows…",
                import_title: "Перенести налаштування з EXE-версії",
                import_description: "Одноразово скопіювати тему, мову, провайдерів, сповіщення та власні іконки з версії AgentUsageMonitor, встановленої не з Microsoft Store. Доступно, доки ви не змінили налаштування тут. Запуск під час входу, живі оновлення з Claude Code і фонове оновлення Claude залишаться вимкненими. Файли EXE-версії не змінюються.",
                import_button: "Перенести",
                storage_unavailable: "Не вдалося відкрити сховище налаштувань програми. Зміни не зберігаються; після перезапуску діятимуть типові налаштування.",
                #[cfg(target_os = "macos")]
                macos_settings_unreadable: "Не вдалося прочитати файл налаштувань. Файл збережено без змін. У цьому сеансі діють типові налаштування, а зміни не зберігаються.",
                #[cfg(target_os = "macos")]
                macos_storage_unavailable: "Сховище налаштувань недоступне. У цьому сеансі зміни не можна зберегти.",
                #[cfg(target_os = "macos")]
                macos_settings_save_failed: "Не вдалося зберегти зміну. Попередні налаштування збережено. Спробуйте ще раз після відновлення доступу до сховища.",
                #[cfg(target_os = "macos")]
                macos_appearance_system: "Системна",
                #[cfg(target_os = "macos")]
                macos_appearance_dark: "Темна",
                about_tagline: "Ліміти Codex і Claude завжди перед очима.",
                update_check: "Перевірити оновлення",
                update_checking: "Перевірка оновлень…",
                update_available: "Доступна нова версія",
                update_current: "Використовується остання версія",
                update_offline: "Немає з’єднання з GitHub.",
                update_http: "GitHub відхилив запит перевірки.",
                update_invalid: "GitHub повернув некоректні дані про реліз.",
                update_timeout: "Час очікування відповіді GitHub минув.",
                update_store: "Оновлення цієї версії надходять через Microsoft Store.",
                update_unknown: "Тип пакета не визначено. Перевірка оновлень вимкнена.",
                update_release: "Відкрити реліз",
                update_auto: "Автоматично перевіряти оновлення",
                update_auto_description: "Перевірка публічної сторінки релізів GitHub раз на 24 години, поки AUM запущений. Вимкнено за замовчуванням.",
                macos_update_management_title: "Керування оновленнями AUM",
                macos_update_management_description: "Дозвольте AUM встановлювати перевірені оновлення в цій папці. macOS може показувати власні системні попередження.",
                macos_update_management_enable: "Дозволити встановлення оновлень",
                macos_update_management_disable: "Вимкнути керування оновленнями",
                version: "Версія",
                author: "Автор",
                repository: "Репозиторій GitHub",
                license: "Ліцензія MIT",
                technologies: "Технології: Rust · Slint · Tokio",
                on: "Увімкнено",
                off: "Вимкнено",
                integration: "Стан інтеграції",
                system: "Системна",
                graphite: "Графітова",
                navy: "Синювата темна",
                light: "Світла",
                system_language: "Системна",
                popup_seconds: "с",
                thresholds: "Пороги",
                display: "Показ",
                warning_description: "Залишок, при якому з'явиться перше сповіщення",
                critical_description: "Залишок для термінового сповіщення",
                exhausted_description: "Окреме сповіщення, коли залишок досягає нуля",
                weekly_description: "Стежити й за тижневим вікном, не лише за 5-годинним",
                duration_description: "Скільки секунд видно сповіщення",
                notification_permission_pending: "Очікування дозволу macOS на сповіщення.",
                notification_permission_required: "Щоб увімкнути сповіщення AUM, натисніть «Показати тест» і надайте дозвіл macOS.",
                notification_denied: "macOS відхилила дозвіл AUM на сповіщення. Увімкніть сповіщення для AUM у Системних параметрах.",
                notification_banners_disabled: "Банери AUM вимкнено; сповіщення все ще можуть з'являтися в Центрі сповіщень.",
                notification_presentation_disabled: "Для AUM вимкнено і банери, і Центр сповіщень. Змініть показ у Системних параметрах macOS.",
                notification_unavailable: "Центр сповіщень macOS зараз недоступний. Спробуйте пізніше.",
                notification_failed: "macOS не прийняла запит сповіщення. AUM повторить спробу під час наступного оновлення лімітів.",
                notification_request_failed: "macOS не вдалося завершити запит дозволу на сповіщення. Спробуйте ще раз або перевірте параметри сповіщень.",
                notification_test_sent: "Тестове сповіщення передано macOS. Якщо його не видно, перевірте Фокус, демонстрацію екрана та стиль банерів у Системних параметрах.",
                notification_test_busy: "Тестове сповіщення вже надсилається.",
                open_notification_settings: "Параметри сповіщень",
                legend_normal: "Норма понад",
                legend_warning: "Попередження",
                legend_critical: "Критично до",
                show_test: "Показати тест",
                test_title: "Тестове сповіщення",
                test_message: "Так виглядатиме сповіщення про ліміт.",
                feature_tray: "Автоматично оновлює ліміти агентів у треї",
                feature_local: "Дані залишаються на цьому комп'ютері",
                feature_agents: "Не змінює налаштування агентів",
                codex_source: "Ліміти через Codex app-server",
                claude_source: "Ліміти через status line і Claude CLI",
                report_issue: "Повідомити про проблему",
                legal: "Claude і Codex є торговельними марками відповідних власників. AgentUsageMonitor (AUM) — незалежний проєкт, не пов'язаний з OpenAI або Anthropic і не схвалений ними.",
            },
            Self::En => SettingsStrings {
                title: "Settings",
                general: "General",
                agents: "Agents",
                updates: "Updates",
                notifications: "Notifications",
                about: "About",
                appearance: "Appearance",
                theme: "Theme",
                language: "Language",
                codex: "Codex",
                claude: "Claude",
                alerts: "Alerts",
                warning: "Warning threshold",
                critical: "Critical threshold",
                exhausted: "Exhausted alerts",
                weekly: "Weekly limits",
                duration: "Popup duration",
                alerts_description: "Show a system notification when a limit is running low",
                claude_note: "AUM only reads Claude Code settings and never changes them.",
                claude_refresh: "Background refresh",
                claude_refresh_description: "Every 5 minutes AUM asks the installed Claude CLI for your limits. No open Claude Code session needed.",
                claude_bridge: "Live updates from Claude Code",
                claude_bridge_description: "Receive limits from active Claude Code sessions. Needs a one-time manual setup below; turning this on doesn't change Claude Code.",
                claude_bridge_cli_override: "The --enable-claude-bridge flag opts in for this run only. The listener runs only while Claude is enabled. To change the saved choice, start AUM without this flag.",
                statusline_title: "Claude Code status line",
                statusline_aum: "Set up for AUM. Limits arrive while a Claude Code session is active.",
                statusline_aum_inactive: "Set up for AUM, but live updates are off. Turn on Live updates from Claude Code.",
                statusline_aum_inactive_exe: "Set up for AUM, but live updates are off. Enable the bridge in AUM Settings or start with --enable-claude-bridge.",
                statusline_free: "Manual setup needed: copy the setting and add it to ~/.claude/settings.json. AUM won't change Claude Code for you.",
                statusline_other: "Already used by another command. AUM won't change it; Background refresh still works.",
                statusline_no_settings: "Claude Code settings not found. If you use Claude Code, copy the setting and add it to ~/.claude/settings.json.",
                statusline_unreadable: "Couldn't read Claude Code settings. Nothing was changed.",
                statusline_copy: "Copy setting",
                statusline_copied: "Copied",
                statusline_copy_failed: "Copy failed",
                statusline_path_unsupported: "AUM's folder contains characters that cannot be used safely in a command. Reinstall AUM to a folder without & ; $ % ! ^.",
                startup: "Launch at Windows sign-in",
                startup_description: "Start AgentUsageMonitor in the system tray after you sign in.",
                startup_error: "Could not verify the Windows startup state.",
                startup_windows_controlled: "Startup is turned off in Windows. Turn on AgentUsageMonitor in Settings → Apps → Startup.",
                startup_policy_controlled: "Launch at sign-in is managed by your organization's policy.",
                startup_checking: "Checking the Windows startup state…",
                import_title: "Import settings from the EXE version",
                import_description: "Copy the theme, language, providers, alerts and custom icons once from AgentUsageMonitor installed outside the Microsoft Store. Available until you change settings here. Launch at sign-in, live updates from Claude Code and Claude background refresh stay off. The EXE version's files are not changed.",
                import_button: "Import",
                storage_unavailable: "The app's settings storage is unavailable. Changes are not saved; defaults apply after a restart.",
                #[cfg(target_os = "macos")]
                macos_settings_unreadable: "The existing settings file could not be read and was preserved. Defaults are in use, and changes cannot be saved during this session.",
                #[cfg(target_os = "macos")]
                macos_storage_unavailable: "Settings storage is unavailable. Changes cannot be saved during this session.",
                #[cfg(target_os = "macos")]
                macos_settings_save_failed: "The change could not be saved. Your previous settings were preserved. Try again when storage is writable.",
                #[cfg(target_os = "macos")]
                macos_appearance_system: "System",
                #[cfg(target_os = "macos")]
                macos_appearance_dark: "Dark",
                about_tagline: "Codex and Claude limits always in sight.",
                update_check: "Check for updates",
                update_checking: "Checking for updates…",
                update_available: "A new version is available",
                update_current: "You're up to date",
                update_offline: "GitHub is unreachable. Check your internet connection.",
                update_http: "GitHub rejected the update check.",
                update_invalid: "GitHub returned invalid release data.",
                update_timeout: "The GitHub request timed out.",
                update_store: "Updates for this version are managed by Microsoft Store.",
                update_unknown: "Package type is unknown. Update checks are disabled.",
                update_release: "Open release",
                update_auto: "Check for updates automatically",
                update_auto_description: "Checks the public GitHub Releases page every 24 hours while AUM is running. Off by default.",
                macos_update_management_title: "AUM update management",
                macos_update_management_description: "Allow AUM to install verified updates in this app folder. macOS may still show its own system alerts.",
                macos_update_management_enable: "Allow update installation",
                macos_update_management_disable: "Disable update management",
                version: "Version",
                author: "Author",
                repository: "GitHub repository",
                license: "MIT license",
                technologies: "Technologies: Rust · Slint · Tokio",
                on: "On",
                off: "Off",
                integration: "Integration status",
                system: "System",
                graphite: "Graphite",
                navy: "Bluish Dark",
                light: "Light",
                system_language: "System",
                popup_seconds: "sec",
                thresholds: "Thresholds",
                display: "Display",
                warning_description: "Remaining share that triggers the first notification",
                critical_description: "Remaining share for an urgent notification",
                exhausted_description: "A separate notification when nothing is left",
                weekly_description: "Watch the weekly window, not only the 5-hour one",
                duration_description: "How many seconds a notification stays visible",
                notification_permission_pending: "Waiting for macOS notification authorization.",
                notification_permission_required: "To enable AUM notifications, choose Test notification in Settings and allow notifications in macOS.",
                notification_denied: "macOS denied notification authorization for AUM. Allow notifications for AUM in System Settings.",
                notification_banners_disabled: "AUM banners are off; notifications can still appear in Notification Center.",
                notification_presentation_disabled: "Both AUM banners and Notification Center are off. Change AUM presentation in macOS System Settings.",
                notification_unavailable: "macOS Notification Center is unavailable right now. Try again later.",
                notification_failed: "macOS did not accept the notification request. AUM will try again after a later usage refresh.",
                notification_request_failed: "macOS could not complete the notification permission request. Try again or check Notification Settings.",
                notification_test_sent: "Test notification handed to macOS. If you don't see it, check Focus, screen sharing and the banner style in System Settings.",
                notification_test_busy: "A test notification is already being sent.",
                open_notification_settings: "Notification Settings",
                legend_normal: "Normal above",
                legend_warning: "Warning",
                legend_critical: "Critical up to",
                show_test: "Show test",
                test_title: "Test notification",
                test_message: "This is how a limit notification will look.",
                feature_tray: "Automatically refreshes agent limits in the tray",
                feature_local: "Data stays on this computer",
                feature_agents: "Does not change agent settings",
                codex_source: "Limits via Codex app-server",
                claude_source: "Limits via status line and Claude CLI",
                report_issue: "Report an issue",
                legal: "Claude and Codex are trademarks of their respective owners. AgentUsageMonitor (AUM) is an independent project, not affiliated with or endorsed by OpenAI or Anthropic.",
            },
            Self::Pl => SettingsStrings {
                title: "Ustawienia",
                general: "Ogólne",
                agents: "Agenci",
                updates: "Aktualizacje",
                notifications: "Powiadomienia",
                about: "O programie",
                appearance: "Wygląd",
                theme: "Motyw",
                language: "Język",
                codex: "Codex",
                claude: "Claude",
                alerts: "Alerty",
                warning: "Próg ostrzeżenia",
                critical: "Próg krytyczny",
                exhausted: "Alerty o wyczerpaniu",
                weekly: "Limity tygodniowe",
                duration: "Czas okna",
                alerts_description: "Pokazuj powiadomienia systemowe przy niskim limicie",
                claude_note: "AUM tylko odczytuje ustawienia Claude Code i nigdy ich nie zmienia.",
                claude_refresh: "Odświeżanie w tle",
                claude_refresh_description: "Co 5 minut AUM pobiera limity z zainstalowanego Claude CLI. Otwarta sesja Claude Code nie jest potrzebna.",
                claude_bridge: "Aktualizacje na żywo z Claude Code",
                claude_bridge_description: "Odbieraj limity z aktywnych sesji Claude Code. Wymaga jednorazowej ręcznej konfiguracji poniżej; włączenie niczego nie zmienia w Claude Code.",
                claude_bridge_cli_override: "Parametr --enable-claude-bridge wyraża zgodę tylko na czas tego uruchomienia. Nasłuchiwanie działa tylko wtedy, gdy Claude jest włączony. Aby zmienić zapisany wybór, uruchom AUM bez tego parametru.",
                statusline_title: "Pasek stanu Claude Code",
                statusline_aum: "Skonfigurowano dla AUM. Limity docierają, gdy trwa sesja Claude Code.",
                statusline_aum_inactive: "Skonfigurowano dla AUM, ale aktualizacje na żywo są wyłączone. Włącz „Aktualizacje na żywo z Claude Code”.",
                statusline_aum_inactive_exe: "Skonfigurowano dla AUM, ale aktualizacje na żywo są wyłączone. Włącz mostek w ustawieniach AUM lub uruchom z --enable-claude-bridge.",
                statusline_free: "Wymagana ręczna konfiguracja: skopiuj ustawienie i dodaj je do ~/.claude/settings.json. AUM sam nie zmienia Claude Code.",
                statusline_other: "Już używany przez inne polecenie. AUM go nie zmienia; odświeżanie w tle nadal działa.",
                statusline_no_settings: "Nie znaleziono ustawień Claude Code. Jeśli używasz Claude Code, skopiuj ustawienie i dodaj je do ~/.claude/settings.json.",
                statusline_unreadable: "Nie udało się odczytać ustawień Claude Code. Niczego nie zmieniono.",
                statusline_copy: "Kopiuj ustawienie",
                statusline_copied: "Skopiowano",
                statusline_copy_failed: "Nie udało się skopiować",
                statusline_path_unsupported: "Ścieżka AUM zawiera znaki, których nie można bezpiecznie użyć w poleceniu. Zainstaluj AUM ponownie w folderze bez & ; $ % ! ^.",
                startup: "Uruchamiaj przy logowaniu do Windows",
                startup_description: "Uruchamiaj AgentUsageMonitor w zasobniku po zalogowaniu.",
                startup_error: "Nie można sprawdzić stanu uruchamiania systemu Windows.",
                startup_windows_controlled: "Uruchamianie jest wyłączone w systemie Windows. Włącz AgentUsageMonitor w Ustawienia → Aplikacje → Autostart.",
                startup_policy_controlled: "Uruchamianiem przy logowaniu zarządzają zasady Twojej organizacji.",
                startup_checking: "Sprawdzanie stanu uruchamiania systemu Windows…",
                import_title: "Przenieś ustawienia z wersji EXE",
                import_description: "Jednorazowo skopiuj motyw, język, dostawców, powiadomienia i własne ikony z AgentUsageMonitor zainstalowanego spoza Microsoft Store. Dostępne, dopóki nie zmienisz tutaj ustawień. Uruchamianie przy logowaniu, aktualizacje na żywo z Claude Code i odświeżanie Claude w tle pozostaną wyłączone. Pliki wersji EXE nie są zmieniane.",
                import_button: "Przenieś",
                storage_unavailable: "Magazyn ustawień aplikacji jest niedostępny. Zmiany nie są zapisywane; po ponownym uruchomieniu obowiązują ustawienia domyślne.",
                #[cfg(target_os = "macos")]
                macos_settings_unreadable: "Nie można odczytać istniejącego pliku ustawień. Plik pozostał bez zmian. W tej sesji obowiązują ustawienia domyślne i nie można zapisać zmian.",
                #[cfg(target_os = "macos")]
                macos_storage_unavailable: "Magazyn ustawień jest niedostępny. W tej sesji nie można zapisać zmian.",
                #[cfg(target_os = "macos")]
                macos_settings_save_failed: "Nie udało się zapisać zmiany. Poprzednie ustawienia zachowano. Spróbuj ponownie, gdy zapis będzie możliwy.",
                #[cfg(target_os = "macos")]
                macos_appearance_system: "Systemowy",
                #[cfg(target_os = "macos")]
                macos_appearance_dark: "Ciemny",
                about_tagline: "Limity Codex i Claude zawsze na widoku.",
                update_check: "Sprawdź aktualizacje",
                update_checking: "Sprawdzanie aktualizacji…",
                update_available: "Dostępna jest nowa wersja",
                update_current: "Masz aktualną wersję",
                update_offline: "Brak połączenia z GitHub. Sprawdź internet.",
                update_http: "GitHub odrzucił żądanie sprawdzenia aktualizacji.",
                update_invalid: "GitHub zwrócił nieprawidłowe dane wydania.",
                update_timeout: "Upłynął limit czasu odpowiedzi GitHub.",
                update_store: "Aktualizacje tej wersji obsługuje Microsoft Store.",
                update_unknown: "Nieznany typ pakietu. Sprawdzanie aktualizacji jest wyłączone.",
                update_release: "Otwórz wydanie",
                update_auto: "Automatycznie sprawdzaj aktualizacje",
                update_auto_description: "Sprawdza publiczną stronę GitHub Releases co 24 godziny, gdy AUM jest uruchomiony. Domyślnie wyłączone.",
                macos_update_management_title: "Zarządzanie aktualizacjami AUM",
                macos_update_management_description: "Zezwól AUM na instalowanie zweryfikowanych aktualizacji w tym folderze aplikacji. macOS może nadal wyświetlać własne alerty systemowe.",
                macos_update_management_enable: "Zezwól na instalowanie aktualizacji",
                macos_update_management_disable: "Wyłącz zarządzanie aktualizacjami",
                version: "Wersja",
                author: "Autor",
                repository: "Repozytorium GitHub",
                license: "Licencja MIT",
                technologies: "Technologie: Rust · Slint · Tokio",
                on: "Wł.",
                off: "Wył.",
                integration: "Status integracji",
                system: "Systemowy",
                graphite: "Grafitowy",
                navy: "Granatowy",
                light: "Jasny",
                system_language: "Systemowy",
                popup_seconds: "s",
                thresholds: "Progi",
                display: "Wyświetlanie",
                warning_description: "Pozostała część, przy której pojawi się pierwsze powiadomienie",
                critical_description: "Pozostała część dla pilnego powiadomienia",
                exhausted_description: "Osobne powiadomienie, gdy limit się wyczerpie",
                weekly_description: "Śledź też okno tygodniowe, nie tylko 5-godzinne",
                duration_description: "Ile sekund widać powiadomienie",
                notification_permission_pending: "Oczekiwanie na zgodę macOS na powiadomienia.",
                notification_permission_required: "Aby włączyć powiadomienia AUM, wybierz Test w Ustawieniach i zezwól macOS na powiadomienia.",
                notification_denied: "macOS odmówił AUM uprawnień do powiadomień. Zezwól AUM na powiadomienia w Ustawieniach systemowych.",
                notification_banners_disabled: "Banery AUM są wyłączone; powiadomienia nadal mogą pojawiać się w Centrum powiadomień.",
                notification_presentation_disabled: "Banery AUM i Centrum powiadomień są wyłączone. Zmień sposób prezentacji AUM w Ustawieniach systemowych macOS.",
                notification_unavailable: "Centrum powiadomień macOS jest teraz niedostępne. Spróbuj później.",
                notification_failed: "macOS nie przyjęło żądania powiadomienia. AUM spróbuje ponownie po kolejnym odświeżeniu limitów.",
                notification_request_failed: "macOS nie mógł dokończyć prośby o zgodę na powiadomienia. Spróbuj ponownie lub sprawdź Ustawienia powiadomień.",
                notification_test_sent: "Powiadomienie testowe przekazano do macOS. Jeśli go nie widać, sprawdź Skupienie, udostępnianie ekranu i styl banerów w Ustawieniach systemowych.",
                notification_test_busy: "Powiadomienie testowe jest już wysyłane.",
                open_notification_settings: "Ustawienia powiadomień",
                legend_normal: "Norma powyżej",
                legend_warning: "Ostrzeżenie",
                legend_critical: "Krytycznie do",
                show_test: "Pokaż test",
                test_title: "Powiadomienie testowe",
                test_message: "Tak będzie wyglądać powiadomienie o limicie.",
                feature_tray: "Automatycznie odświeża limity agentów w zasobniku",
                feature_local: "Dane pozostają na tym komputerze",
                feature_agents: "Nie zmienia ustawień agentów",
                codex_source: "Limity przez Codex app-server",
                claude_source: "Limity przez status line i Claude CLI",
                report_issue: "Zgłoś problem",
                legal: "Claude i Codex są znakami towarowymi ich właścicieli. AgentUsageMonitor (AUM) to niezależny projekt, niepowiązany z OpenAI ani Anthropic i nieaprobowany przez nie.",
            },
            Self::Ru => SettingsStrings {
                title: "Настройки",
                general: "Общие",
                agents: "Агенты",
                updates: "Обновления",
                notifications: "Уведомления",
                about: "О программе",
                appearance: "Внешний вид",
                theme: "Тема",
                language: "Язык",
                codex: "Codex",
                claude: "Claude",
                alerts: "Уведомления",
                warning: "Порог предупреждения",
                critical: "Критический порог",
                exhausted: "Уведомлять об исчерпании",
                weekly: "Недельные лимиты",
                duration: "Длительность окна",
                alerts_description: "Показывать системные уведомления при низком лимите",
                claude_note: "AUM только читает настройки Claude Code и никогда их не меняет.",
                claude_refresh: "Фоновое обновление",
                claude_refresh_description: "Каждые 5 минут AUM запрашивает лимиты у установленного Claude CLI. Открытый сеанс Claude Code не нужен.",
                claude_bridge: "Живые обновления из Claude Code",
                claude_bridge_description: "Получать лимиты из активных сеансов Claude Code. Нужна разовая ручная настройка ниже; включение ничего не меняет в Claude Code.",
                claude_bridge_cli_override: "Параметр --enable-claude-bridge включает согласие только для этого запуска. Слушатель работает, только когда Claude включён. Чтобы изменить сохранённый выбор, запустите AUM без параметра.",
                statusline_title: "Строка состояния Claude Code",
                statusline_aum: "Настроено для AUM. Лимиты поступают, пока идёт сеанс Claude Code.",
                statusline_aum_inactive: "Настроено для AUM, но живые обновления выключены. Включите «Живые обновления из Claude Code».",
                statusline_aum_inactive_exe: "Настроено для AUM, но живые обновления выключены. Включите мост в настройках AUM или запустите с --enable-claude-bridge.",
                statusline_free: "Нужна ручная настройка: скопируйте параметр и добавьте его в ~/.claude/settings.json. AUM сам не меняет Claude Code.",
                statusline_other: "Уже используется другой командой. AUM её не меняет; фоновое обновление продолжает работать.",
                statusline_no_settings: "Настройки Claude Code не найдены. Если вы пользуетесь Claude Code, скопируйте параметр и добавьте его в ~/.claude/settings.json.",
                statusline_unreadable: "Не удалось прочитать настройки Claude Code. Ничего не изменено.",
                statusline_copy: "Копировать",
                statusline_copied: "Скопировано",
                statusline_copy_failed: "Не удалось скопировать",
                statusline_path_unsupported: "Путь к AUM содержит символы, которые нельзя безопасно передать в команду. Переустановите AUM в папку без & ; $ % ! ^.",
                startup: "Запускать при входе в Windows",
                startup_description: "Запускать AgentUsageMonitor в системном трее после входа.",
                startup_error: "Не удалось проверить состояние запуска Windows.",
                startup_windows_controlled: "Запуск отключён в Windows. Включите AgentUsageMonitor в Параметры → Приложения → Автозагрузка.",
                startup_policy_controlled: "Запуском при входе управляет политика вашей организации.",
                startup_checking: "Проверка состояния запуска Windows…",
                import_title: "Перенести настройки из EXE-версии",
                import_description: "Однократно скопировать тему, язык, провайдеров, уведомления и собственные иконки из AgentUsageMonitor, установленного не из Microsoft Store. Доступно, пока вы не изменили настройки здесь. Запуск при входе, живые обновления из Claude Code и фоновое обновление Claude останутся выключенными. Файлы EXE-версии не изменяются.",
                import_button: "Перенести",
                storage_unavailable: "Хранилище настроек приложения недоступно. Изменения не сохраняются; после перезапуска действуют настройки по умолчанию.",
                #[cfg(target_os = "macos")]
                macos_settings_unreadable: "Не удалось прочитать существующий файл настроек. Файл сохранён без изменений. В этом сеансе действуют настройки по умолчанию, изменения сохранить нельзя.",
                #[cfg(target_os = "macos")]
                macos_storage_unavailable: "Хранилище настроек недоступно. В этом сеансе нельзя сохранить изменения.",
                #[cfg(target_os = "macos")]
                macos_settings_save_failed: "Не удалось сохранить изменение. Прежние настройки сохранены. Повторите попытку, когда запись станет доступна.",
                #[cfg(target_os = "macos")]
                macos_appearance_system: "Системная",
                #[cfg(target_os = "macos")]
                macos_appearance_dark: "Тёмная",
                about_tagline: "Лимиты Codex и Claude всегда перед глазами.",
                update_check: "Проверить обновления",
                update_checking: "Проверка обновлений…",
                update_available: "Доступна новая версия",
                update_current: "Установлена последняя версия",
                update_offline: "Нет соединения с GitHub. Проверьте интернет.",
                update_http: "GitHub отклонил запрос проверки обновлений.",
                update_invalid: "GitHub вернул некорректные данные релиза.",
                update_timeout: "Истекло время ожидания ответа GitHub.",
                update_store: "Обновления этой версии управляются Microsoft Store.",
                update_unknown: "Тип пакета не определён. Проверка обновлений отключена.",
                update_release: "Открыть релиз",
                update_auto: "Автоматически проверять обновления",
                update_auto_description: "Проверяет публичную страницу GitHub Releases каждые 24 часа, пока запущен AUM. По умолчанию выключено.",
                macos_update_management_title: "Управление обновлениями AUM",
                macos_update_management_description: "Разрешить AUM устанавливать проверенные обновления в эту папку приложения. macOS может показывать собственные системные предупреждения.",
                macos_update_management_enable: "Разрешить установку обновлений",
                macos_update_management_disable: "Отключить управление обновлениями",
                version: "Версия",
                author: "Автор",
                repository: "Репозиторий GitHub",
                license: "Лицензия MIT",
                technologies: "Технологии: Rust · Slint · Tokio",
                on: "Вкл.",
                off: "Выкл.",
                integration: "Состояние интеграции",
                system: "Системная",
                graphite: "Графитовая",
                navy: "Синеватая темная",
                light: "Светлая",
                system_language: "Системный",
                popup_seconds: "с",
                thresholds: "Пороги",
                display: "Показ",
                warning_description: "Остаток, при котором появится первое уведомление",
                critical_description: "Остаток для срочного уведомления",
                exhausted_description: "Отдельное уведомление, когда остаток достигает нуля",
                weekly_description: "Следить и за недельным окном, не только за 5-часовым",
                duration_description: "Сколько секунд видно уведомление",
                notification_permission_pending: "Ожидание разрешения macOS на уведомления.",
                notification_permission_required: "Чтобы включить уведомления AUM, нажмите «Показать тест» и разрешите уведомления в macOS.",
                notification_denied: "macOS отклонила разрешение AUM на уведомления. Разрешите уведомления для AUM в Системных настройках.",
                notification_banners_disabled: "Баннеры AUM выключены; уведомления по-прежнему могут появляться в Центре уведомлений.",
                notification_presentation_disabled: "Для AUM выключены и баннеры, и Центр уведомлений. Измените показ в Системных настройках macOS.",
                notification_unavailable: "Центр уведомлений macOS сейчас недоступен. Попробуйте позже.",
                notification_failed: "macOS не приняла запрос уведомления. AUM повторит попытку при следующем обновлении лимитов.",
                notification_request_failed: "macOS не смогла завершить запрос разрешения на уведомления. Повторите попытку или проверьте настройки уведомлений.",
                notification_test_sent: "Тестовое уведомление передано macOS. Если его не видно, проверьте Фокусирование, демонстрацию экрана и стиль баннеров в Системных настройках.",
                notification_test_busy: "Тестовое уведомление уже отправляется.",
                open_notification_settings: "Настройки уведомлений",
                legend_normal: "Норма выше",
                legend_warning: "Предупреждение",
                legend_critical: "Критично до",
                show_test: "Показать тест",
                test_title: "Тестовое уведомление",
                test_message: "Так будет выглядеть уведомление о лимите.",
                feature_tray: "Автоматически обновляет лимиты агентов в трее",
                feature_local: "Данные остаются на этом компьютере",
                feature_agents: "Не меняет настройки агентов",
                codex_source: "Лимиты через Codex app-server",
                claude_source: "Лимиты через status line и Claude CLI",
                report_issue: "Сообщить о проблеме",
                legal: "Claude и Codex являются товарными знаками соответствующих владельцев. AgentUsageMonitor (AUM) — независимый проект, не связанный с OpenAI или Anthropic и не одобренный ими.",
            },
        };
        #[cfg(target_os = "macos")]
        let strings = self.with_macos_login_item(strings);
        strings
    }

    /// macOS: the General startup row describes the native login item
    /// (`SMAppService`) instead of the Windows sign-in startup entry. The
    /// approval text replaces the Windows "turned off in Windows" text for
    /// the same state (`requiresApproval`).
    #[cfg(target_os = "macos")]
    fn with_macos_login_item(self, mut strings: SettingsStrings) -> SettingsStrings {
        let [label, description, approval, error, checking] = match self {
            Self::Uk => [
                "Відкривати під час входу",
                "Запускати Agent Usage Monitor у рядку меню після входу в macOS.",
                "Agent Usage Monitor вимкнено в об’єктах входу. Дозвольте його в Системні параметри → Загальні → Об’єкти входу.",
                "Не вдалося перевірити або змінити запуск під час входу.",
                "Перевірка запуску під час входу…",
            ],
            Self::En => [
                "Open at login",
                "Start Agent Usage Monitor in the menu bar after you log in to macOS.",
                "Agent Usage Monitor is turned off in Login Items. Allow it in System Settings → General → Login Items.",
                "Could not check or change launch at login.",
                "Checking launch at login…",
            ],
            Self::Pl => [
                "Otwieraj po zalogowaniu",
                "Uruchamiaj Agent Usage Monitor na pasku menu po zalogowaniu do macOS.",
                "Agent Usage Monitor jest wyłączony w rzeczach otwieranych podczas logowania. Zezwól na niego w Ustawienia systemowe → Ogólne → Rzeczy otwierane podczas logowania.",
                "Nie można sprawdzić ani zmienić uruchamiania po zalogowaniu.",
                "Sprawdzanie uruchamiania po zalogowaniu…",
            ],
            Self::Ru => [
                "Открывать при входе",
                "Запускать Agent Usage Monitor в строке меню после входа в macOS.",
                "Agent Usage Monitor выключен в объектах входа. Разрешите его в Системные настройки → Основные → Объекты входа.",
                "Не удалось проверить или изменить запуск при входе.",
                "Проверка запуска при входе…",
            ],
        };
        strings.startup = label;
        strings.startup_description = description;
        strings.startup_windows_controlled = approval;
        strings.startup_error = error;
        strings.startup_checking = checking;
        strings
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PopupStrings {
    pub usage_title: &'static str,
    pub five_hour: &'static str,
    pub weekly: &'static str,
    pub waiting: &'static str,
    pub loading: &'static str,
    pub fresh: &'static str,
    pub stale: &'static str,
    pub unavailable: &'static str,
    pub reset_unknown: &'static str,
    pub demo: &'static str,
    pub settings: &'static str,
    pub refresh: &'static str,
    pub monitoring_disabled: &'static str,
    pub remaining: &'static str,
    pub reset: &'static str,
    pub close: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettingsStrings {
    pub title: &'static str,
    pub general: &'static str,
    pub agents: &'static str,
    pub updates: &'static str,
    pub notifications: &'static str,
    pub about: &'static str,
    pub appearance: &'static str,
    pub theme: &'static str,
    pub language: &'static str,
    pub codex: &'static str,
    pub claude: &'static str,
    pub alerts: &'static str,
    pub warning: &'static str,
    pub critical: &'static str,
    pub exhausted: &'static str,
    pub weekly: &'static str,
    pub duration: &'static str,
    pub alerts_description: &'static str,
    pub claude_note: &'static str,
    pub claude_refresh: &'static str,
    pub claude_refresh_description: &'static str,
    pub claude_bridge: &'static str,
    pub claude_bridge_description: &'static str,
    pub claude_bridge_cli_override: &'static str,
    pub statusline_title: &'static str,
    pub statusline_aum: &'static str,
    pub statusline_aum_inactive: &'static str,
    pub statusline_free: &'static str,
    pub statusline_other: &'static str,
    pub statusline_aum_inactive_exe: &'static str,
    pub statusline_no_settings: &'static str,
    pub statusline_unreadable: &'static str,
    pub statusline_copy: &'static str,
    pub statusline_copied: &'static str,
    pub statusline_copy_failed: &'static str,
    pub statusline_path_unsupported: &'static str,
    pub startup: &'static str,
    pub startup_description: &'static str,
    pub startup_error: &'static str,
    pub startup_checking: &'static str,
    pub import_title: &'static str,
    pub import_description: &'static str,
    pub import_button: &'static str,
    pub storage_unavailable: &'static str,
    #[cfg(target_os = "macos")]
    pub macos_settings_unreadable: &'static str,
    #[cfg(target_os = "macos")]
    pub macos_storage_unavailable: &'static str,
    #[cfg(target_os = "macos")]
    pub macos_settings_save_failed: &'static str,
    #[cfg(target_os = "macos")]
    pub macos_appearance_system: &'static str,
    #[cfg(target_os = "macos")]
    pub macos_appearance_dark: &'static str,
    pub startup_windows_controlled: &'static str,
    pub startup_policy_controlled: &'static str,
    pub about_tagline: &'static str,
    pub update_check: &'static str,
    pub update_checking: &'static str,
    pub update_available: &'static str,
    pub update_current: &'static str,
    pub update_offline: &'static str,
    pub update_http: &'static str,
    pub update_invalid: &'static str,
    pub update_timeout: &'static str,
    pub update_store: &'static str,
    pub update_unknown: &'static str,
    pub update_release: &'static str,
    pub update_auto: &'static str,
    pub update_auto_description: &'static str,
    pub macos_update_management_title: &'static str,
    pub macos_update_management_description: &'static str,
    pub macos_update_management_enable: &'static str,
    pub macos_update_management_disable: &'static str,
    pub version: &'static str,
    pub author: &'static str,
    pub repository: &'static str,
    pub license: &'static str,
    pub technologies: &'static str,
    pub on: &'static str,
    pub off: &'static str,
    pub integration: &'static str,
    pub system: &'static str,
    pub graphite: &'static str,
    pub navy: &'static str,
    pub light: &'static str,
    pub system_language: &'static str,
    pub popup_seconds: &'static str,
    pub thresholds: &'static str,
    pub display: &'static str,
    pub warning_description: &'static str,
    pub critical_description: &'static str,
    pub exhausted_description: &'static str,
    pub weekly_description: &'static str,
    pub duration_description: &'static str,
    pub notification_permission_pending: &'static str,
    pub notification_permission_required: &'static str,
    pub notification_denied: &'static str,
    pub notification_banners_disabled: &'static str,
    pub notification_presentation_disabled: &'static str,
    pub notification_unavailable: &'static str,
    pub notification_failed: &'static str,
    pub notification_request_failed: &'static str,
    pub notification_test_sent: &'static str,
    pub notification_test_busy: &'static str,
    pub open_notification_settings: &'static str,
    pub legend_normal: &'static str,
    pub legend_warning: &'static str,
    pub legend_critical: &'static str,
    pub show_test: &'static str,
    pub test_title: &'static str,
    pub test_message: &'static str,
    pub feature_tray: &'static str,
    pub feature_local: &'static str,
    pub feature_agents: &'static str,
    pub codex_source: &'static str,
    pub claude_source: &'static str,
    pub report_issue: &'static str,
    pub legal: &'static str,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_language_resolves_to_one_of_the_supported_locales() {
        assert_eq!(Locale::resolve(Language::Ukrainian), Locale::Uk);
        assert_eq!(Locale::resolve(Language::Polish), Locale::Pl);
        assert_eq!(Locale::resolve(Language::English), Locale::En);
        assert_eq!(Locale::resolve(Language::Russian), Locale::Ru);
    }

    #[test]
    fn every_supported_locale_has_complete_settings_copy() {
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let strings = locale.settings();
            for value in [
                strings.general,
                strings.agents,
                strings.updates,
                strings.notifications,
                strings.about,
                strings.appearance,
                strings.theme,
                strings.graphite,
                strings.navy,
                strings.language,
                strings.alerts,
                strings.warning,
                strings.critical,
                strings.exhausted,
                strings.weekly,
                strings.duration,
                strings.alerts_description,
                strings.warning_description,
                strings.critical_description,
                strings.exhausted_description,
                strings.weekly_description,
                strings.duration_description,
                strings.notification_permission_pending,
                strings.notification_permission_required,
                strings.notification_denied,
                strings.notification_banners_disabled,
                strings.notification_presentation_disabled,
                strings.notification_unavailable,
                strings.notification_failed,
                strings.notification_request_failed,
                strings.notification_test_sent,
                strings.notification_test_busy,
                strings.open_notification_settings,
                strings.show_test,
                strings.test_title,
                strings.test_message,
                strings.claude_note,
                strings.about_tagline,
                strings.version,
                strings.author,
                strings.repository,
                strings.license,
                strings.on,
                strings.off,
                strings.integration,
                strings.claude_refresh,
                strings.claude_refresh_description,
                strings.claude_bridge,
                strings.claude_bridge_description,
                strings.statusline_title,
                strings.statusline_aum,
                strings.statusline_aum_inactive,
                strings.statusline_free,
                strings.statusline_other,
                strings.statusline_aum_inactive_exe,
                strings.statusline_no_settings,
                strings.statusline_unreadable,
                strings.statusline_copy,
                strings.statusline_copied,
                strings.statusline_copy_failed,
                strings.statusline_path_unsupported,
                strings.startup,
                strings.startup_description,
                strings.startup_error,
                strings.startup_windows_controlled,
                strings.startup_policy_controlled,
                strings.startup_checking,
                strings.import_title,
                strings.import_description,
                strings.import_button,
                strings.storage_unavailable,
                #[cfg(target_os = "macos")]
                strings.macos_settings_unreadable,
                #[cfg(target_os = "macos")]
                strings.macos_storage_unavailable,
                #[cfg(target_os = "macos")]
                strings.macos_settings_save_failed,
                #[cfg(target_os = "macos")]
                strings.macos_appearance_system,
                #[cfg(target_os = "macos")]
                strings.macos_appearance_dark,
                strings.technologies,
            ] {
                assert!(!value.is_empty());
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_startup_row_describes_the_login_item_in_every_locale() {
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let strings = locale.settings();
            for value in [
                strings.startup,
                strings.startup_description,
                strings.startup_windows_controlled,
                strings.startup_error,
                strings.startup_checking,
            ] {
                assert!(!value.is_empty());
                assert!(!value.contains("Windows"), "{locale:?}: {value}");
            }
            assert!(strings.startup_description.contains("macOS"));
            assert!(strings.startup_windows_controlled.contains("→"));
        }
    }

    #[test]
    fn all_popup_locales_have_a_title_and_refresh_label() {
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let strings = locale.popup();
            assert!(!strings.usage_title.is_empty());
            assert!(!strings.refresh.is_empty());
            assert!(!strings.remaining.is_empty());
            assert!(!strings.reset.is_empty());
        }
    }
}
