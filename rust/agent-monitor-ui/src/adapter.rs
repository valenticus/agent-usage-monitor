use agent_usage_monitor_core::{
    ClaudeStatusLineSnapshot, ClaudeUsageSnapshot, ProviderError, ProviderSnapshot, ProviderStatus,
    RateLimitSnapshot, RateLimitWindow,
};

use crate::claude_refresher::ClaudeRefreshFailure;
use crate::localization::Locale;
use crate::settings::AppSettings;
use crate::{MainWindow, PopupLabels, ProviderCardData, QuotaView};

const STALE_AFTER_SECONDS: i64 = 900;

#[derive(Clone)]
pub struct UiSnapshot {
    providers: Vec<ProviderSnapshot>,
    demo: bool,
    loading: bool,
    claude_bridge_enabled: bool,
    claude_usage: ClaudeUsageSnapshot,
}

/// Which quota window a tray column shows: the provider's primary (5-hour)
/// or secondary (weekly) window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayWindow {
    FiveHour,
    Weekly,
}

const TRAY_UNAVAILABLE: crate::tray::QuotaValue = crate::tray::QuotaValue {
    remaining_percent: None,
    freshness: crate::tray::DataFreshness::Unavailable,
};

impl UiSnapshot {
    /// The two tray columns (left, right), each one fixed quota window
    /// (F-11; "remaining" = 100 − used):
    ///
    /// | Enabled providers | Left              | Right               |
    /// |-------------------|-------------------|---------------------|
    /// | Codex and Claude  | Codex 5-hour      | Claude 5-hour       |
    /// | Codex only        | Codex 5-hour      | Codex weekly        |
    /// | Claude only       | Claude 5-hour     | Claude weekly       |
    /// | neither           | unavailable       | unavailable         |
    ///
    /// A missing window makes only its own column unavailable; stale
    /// last-known-good values stay visible as stale.
    pub fn tray_values(
        &self,
        codex_enabled: bool,
        claude_enabled: bool,
        now: i64,
    ) -> [crate::tray::QuotaValue; 2] {
        use TrayWindow::{FiveHour, Weekly};
        match (codex_enabled, claude_enabled) {
            (true, true) => [
                self.tray_value("codex", FiveHour, now),
                self.tray_value("claude", FiveHour, now),
            ],
            (true, false) => [
                self.tray_value("codex", FiveHour, now),
                self.tray_value("codex", Weekly, now),
            ],
            (false, true) => [
                self.tray_value("claude", FiveHour, now),
                self.tray_value("claude", Weekly, now),
            ],
            (false, false) => [TRAY_UNAVAILABLE; 2],
        }
    }

    fn tray_value(&self, id: &str, window: TrayWindow, now: i64) -> crate::tray::QuotaValue {
        use crate::tray::{DataFreshness, QuotaValue};

        let Some(provider) = self
            .providers
            .iter()
            .find(|provider| provider.provider_id == id)
        else {
            return TRAY_UNAVAILABLE;
        };
        let remaining = provider
            .limits
            .first()
            .and_then(|limit| match window {
                TrayWindow::FiveHour => limit.primary.as_ref(),
                TrayWindow::Weekly => limit.secondary.as_ref(),
            })
            .filter(|window| {
                window.used_percent.is_finite() && (0.0..=100.0).contains(&window.used_percent)
            })
            .map(RateLimitWindow::remaining_percent);
        let Some(remaining) = remaining else {
            return TRAY_UNAVAILABLE;
        };
        let unavailable = TRAY_UNAVAILABLE;
        let freshness = match (&provider.status, provider.last_success_unix_seconds) {
            (ProviderStatus::Available, Some(updated))
                if updated <= now && now.saturating_sub(updated) <= STALE_AFTER_SECONDS =>
            {
                DataFreshness::Fresh
            }
            (_, Some(_)) => DataFreshness::Stale,
            _ => return unavailable,
        };
        QuotaValue {
            remaining_percent: Some(remaining.round().clamp(0.0, 100.0) as u8),
            freshness,
        }
    }

    pub fn settings_status(
        &self,
        provider_id: &str,
        enabled: bool,
        now: i64,
        locale: Locale,
    ) -> (String, String) {
        let (status, description, _) =
            self.settings_status_inner(provider_id, enabled, now, locale);
        (status, description)
    }

    fn settings_status_inner(
        &self,
        provider_id: &str,
        enabled: bool,
        now: i64,
        locale: Locale,
    ) -> (String, String, i32) {
        if !enabled {
            let (status, description) = localized_pair(
                locale,
                ("Вимкнено", "Моніторинг цього провайдера вимкнено"),
                ("Disabled", "Monitoring for this provider is disabled"),
                ("Wyłączono", "Monitorowanie dostawcy jest wyłączone"),
                ("Выключено", "Мониторинг провайдера выключен"),
            );
            return (status, description, 3);
        }
        if self.demo {
            let (status, description) = localized_pair(
                locale,
                ("Демо", "Прикладові значення; немає живого підключення"),
                ("Demo", "Sample values; no live provider connection"),
                ("Demo", "Wartości przykładowe; brak połączenia na żywo"),
                ("Демо", "Примерные значения; нет подключения"),
            );
            return (status, description, 1);
        }
        if provider_id == "codex" && self.loading {
            let (status, description) = localized_pair(
                locale,
                ("Завантаження", "Перевіряється локальний Codex app-server"),
                ("Loading", "Checking the local Codex app-server"),
                ("Ładowanie", "Sprawdzanie lokalnego Codex app-server"),
                ("Загрузка", "Проверка локального Codex app-server"),
            );
            return (status, description, 3);
        }
        let provider = self
            .providers
            .iter()
            .find(|provider| provider.provider_id == provider_id);
        let Some(provider) = provider else {
            let (status, description) =
                unavailable_status(provider_id, None, self.claude_bridge_enabled, locale);
            return (status, description, 3);
        };
        match provider.status {
            ProviderStatus::Available => {
                let updated = provider.last_success_unix_seconds.unwrap_or_default();
                let age = now.saturating_sub(updated);
                if age > STALE_AFTER_SECONDS {
                    let description = match locale {
                        Locale::Uk => {
                            format!("Останні дані {} хв тому; потрібне оновлення", age / 60)
                        }
                        Locale::En => {
                            format!("Last data was {} min ago; waiting for an update", age / 60)
                        }
                        Locale::Pl => format!(
                            "Ostatnie dane sprzed {} min; oczekiwanie na aktualizację",
                            age / 60
                        ),
                        Locale::Ru => format!(
                            "Последние данные {} мин назад; ожидается обновление",
                            age / 60
                        ),
                    };
                    let status = match locale {
                        Locale::Uk => "Застаріло",
                        Locale::En => "Stale",
                        Locale::Pl => "Nieaktualne",
                        Locale::Ru => "Устарели",
                    };
                    return (status.into(), description, 1);
                }
                let age_label = match locale {
                    Locale::Uk => format!("Оновлено {} хв тому", age / 60),
                    Locale::En => format!("Updated {} min ago", age / 60),
                    Locale::Pl => format!("Zaktualizowano {} min temu", age / 60),
                    Locale::Ru => format!("Обновлено {} мин назад", age / 60),
                };
                let status = match locale {
                    Locale::Uk => "Підключено",
                    Locale::En => "Connected",
                    Locale::Pl => "Połączono",
                    Locale::Ru => "Подключено",
                };
                (status.into(), age_label, 0)
            }
            ProviderStatus::Error => {
                let (status, description) = if provider_id == "claude"
                    && let Some((status, description)) =
                        claude_error_copy(provider.error.as_ref(), locale)
                {
                    (status.into(), description.into())
                } else {
                    localized_pair(
                        locale,
                        ("Помилка", "Не вдалося отримати дані провайдера"),
                        ("Error", "Could not read provider data"),
                        ("Błąd", "Nie udało się odczytać danych dostawcy"),
                        ("Ошибка", "Не удалось прочитать данные провайдера"),
                    )
                };
                (status, description, 2)
            }
            ProviderStatus::Unavailable => {
                let (status, description) = unavailable_status(
                    provider_id,
                    provider.error.as_ref().map(|error| error.code.as_str()),
                    self.claude_bridge_enabled,
                    locale,
                );
                (status, description, 3)
            }
        }
    }

    /// Chip level matching `settings_status`: 0 connected, 1 stale/demo,
    /// 2 error, 3 neutral (disabled, loading, waiting, unavailable).
    pub fn settings_status_level(&self, provider_id: &str, enabled: bool, now: i64) -> i32 {
        self.settings_status_inner(provider_id, enabled, now, Locale::En)
            .2
    }

    pub fn alert_providers(
        &self,
        codex_enabled: bool,
        claude_enabled: bool,
    ) -> Vec<ProviderSnapshot> {
        self.providers
            .iter()
            .filter(|provider| match provider.provider_id.as_str() {
                "codex" => codex_enabled,
                "claude" => claude_enabled,
                _ => false,
            })
            .cloned()
            .collect()
    }

    pub fn demo(now: i64) -> Self {
        let window = |used_percent, reset| RateLimitWindow {
            used_percent,
            window_duration_mins: None,
            resets_at: Some(reset),
        };
        let provider = |id: &str, plan: &str, five, weekly| ProviderSnapshot {
            provider_id: id.into(),
            status: ProviderStatus::Available,
            version: None,
            limits: vec![RateLimitSnapshot {
                limit_id: None,
                limit_name: None,
                primary: Some(window(five, now + 2 * 3_600)),
                secondary: Some(window(weekly, now + 3 * 86_400)),
                plan_type: Some(plan.into()),
                rate_limit_reached_type: None,
            }],
            last_success_unix_seconds: Some(now),
            error: None,
        };
        Self {
            providers: vec![
                provider("codex", "Plus", 42.0, 68.0),
                provider("claude", "Pro", 84.0, 100.0),
            ],
            demo: true,
            loading: false,
            claude_bridge_enabled: false,
            claude_usage: ClaudeUsageSnapshot::default(),
        }
    }

    #[cfg(all(target_os = "macos", debug_assertions))]
    pub(crate) fn notification_qa(providers: Vec<ProviderSnapshot>) -> Self {
        Self {
            providers,
            demo: false,
            loading: false,
            claude_bridge_enabled: false,
            claude_usage: ClaudeUsageSnapshot::default(),
        }
    }

    pub fn unavailable() -> Self {
        Self {
            providers: vec![empty_provider("codex"), empty_provider("claude")],
            demo: false,
            loading: false,
            claude_bridge_enabled: false,
            claude_usage: ClaudeUsageSnapshot::default(),
        }
    }

    pub fn loading(claude_bridge_enabled: bool) -> Self {
        Self {
            providers: vec![empty_provider("codex"), empty_provider("claude")],
            demo: false,
            loading: true,
            claude_bridge_enabled,
            claude_usage: ClaudeUsageSnapshot::default(),
        }
    }

    /// Same data with the Claude status-line listener marked on or off (the
    /// Store build can toggle it at run time); provider values are kept.
    pub fn with_claude_bridge(&self, enabled: bool) -> Self {
        let mut next = self.clone();
        next.claude_bridge_enabled = enabled;
        next
    }

    pub fn replace_codex(&self, codex: ProviderSnapshot) -> Self {
        let mut next = self.clone();
        replace_provider(&mut next.providers, codex);
        next.loading = false;
        next
    }

    pub fn replace_claude(&self, claude_status_line: ClaudeStatusLineSnapshot) -> Self {
        let mut next = self.clone();
        next.claude_usage
            .merge(claude_status_line.to_usage_snapshot());
        if let Some(provider) = next.claude_usage.to_provider_snapshot() {
            replace_provider(&mut next.providers, provider);
        }
        next
    }

    pub fn merge_claude_usage(&self, usage: ClaudeUsageSnapshot) -> Self {
        let mut next = self.clone();
        next.claude_usage.merge(usage);
        if let Some(provider) = next.claude_usage.to_provider_snapshot() {
            replace_provider(&mut next.providers, provider);
        }
        next
    }

    /// Claude CLI refresh is on but no Claude CLI is installed (nothing was
    /// started). Without any Claude data this is "not installed", not an
    /// error; data from the status line, if any, is kept as it is.
    pub fn replace_claude_cli_missing(&self) -> Self {
        self.set_claude_status(
            ProviderStatus::Unavailable,
            CLAUDE_CLI_UNAVAILABLE.into(),
            "Claude CLI not found on PATH",
            true,
        )
    }

    pub fn replace_claude_bridge_error(&self) -> Self {
        self.set_claude_status(
            ProviderStatus::Error,
            "claude_bridge_error".into(),
            "Claude Code status line did not provide an update",
            false,
        )
    }

    pub fn replace_claude_refresh_error(&self, failure: ClaudeRefreshFailure) -> Self {
        self.set_claude_status(
            ProviderStatus::Error,
            format!("claude_refresh_{}", failure.category()),
            "Claude background refresh failed",
            false,
        )
    }

    fn set_claude_status(
        &self,
        status: ProviderStatus,
        code: String,
        message: &str,
        keep_existing_limits: bool,
    ) -> Self {
        let mut next = self.clone();
        let mut claude = next
            .providers
            .iter()
            .find(|provider| provider.provider_id == "claude")
            .cloned()
            .unwrap_or_else(|| empty_provider("claude"));
        if keep_existing_limits && !claude.limits.is_empty() {
            return next;
        }
        claude.status = status;
        claude.error = Some(ProviderError {
            code,
            message: message.into(),
        });
        replace_provider(&mut next.providers, claude);
        next
    }
}

fn claude_error_copy(
    error: Option<&ProviderError>,
    locale: Locale,
) -> Option<(&'static str, &'static str)> {
    let code = error?.code.as_str();
    if code == "claude_bridge_error" {
        return Some(locale.claude_bridge_error());
    }
    let category = code.strip_prefix("claude_refresh_")?;
    locale.claude_refresh_failure(ClaudeRefreshFailure::from_category(category)?)
}

/// Error code of a Claude CLI refresh that found no installed CLI.
pub const CLAUDE_CLI_UNAVAILABLE: &str = "claude_cli_unavailable";
/// Error code of a Codex refresh that found no installed CLI (core crate).
const CODEX_CLI_UNAVAILABLE: &str = "codex_unavailable";

fn localized_pair<'a>(
    locale: Locale,
    uk: (&'a str, &'a str),
    en: (&'a str, &'a str),
    pl: (&'a str, &'a str),
    ru: (&'a str, &'a str),
) -> (String, String) {
    let (a, b) = match locale {
        Locale::Uk => uk,
        Locale::En => en,
        Locale::Pl => pl,
        Locale::Ru => ru,
    };
    (a.into(), b.into())
}

fn unavailable_status(
    provider_id: &str,
    error_code: Option<&str>,
    bridge_enabled: bool,
    locale: Locale,
) -> (String, String) {
    // A missing CLI: say so, and how to connect it (AUM never installs it).
    match error_code {
        Some(CODEX_CLI_UNAVAILABLE) => {
            return localized_pair(
                locale,
                (
                    "CLI не знайдено",
                    "Встановіть Codex CLI і виконайте codex login, потім оновіть ліміти",
                ),
                (
                    "CLI not found",
                    "Install the Codex CLI and run codex login, then refresh limits",
                ),
                (
                    "Nie znaleziono CLI",
                    "Zainstaluj Codex CLI i uruchom codex login, a potem odśwież limity",
                ),
                (
                    "CLI не найден",
                    "Установите Codex CLI и выполните codex login, затем обновите лимиты",
                ),
            );
        }
        Some(CLAUDE_CLI_UNAVAILABLE) => {
            return localized_pair(
                locale,
                (
                    "CLI не знайдено",
                    "Встановіть Claude Code і увійдіть (claude) або вимкніть фонове оновлення",
                ),
                (
                    "CLI not found",
                    "Install Claude Code and sign in (claude), or turn off Background refresh",
                ),
                (
                    "Nie znaleziono CLI",
                    "Zainstaluj Claude Code i zaloguj się (claude) albo wyłącz odświeżanie w tle",
                ),
                (
                    "CLI не найден",
                    "Установите Claude Code и войдите (claude) или выключите фоновое обновление",
                ),
            );
        }
        _ => {}
    }
    if provider_id == "claude" {
        if bridge_enabled {
            return localized_pair(
                locale,
                (
                    "Очікування даних",
                    "Очікується подія від Claude Code status line",
                ),
                (
                    "Waiting for data",
                    "Waiting for a Claude Code status-line event",
                ),
                (
                    "Oczekiwanie na dane",
                    "Oczekiwanie na zdarzenie Claude Code status line",
                ),
                (
                    "Ожидание данных",
                    "Ожидается событие от Claude Code status line",
                ),
            );
        }
        return localized_pair(
            locale,
            (
                "Потрібне налаштування",
                "Увімкніть фонове оновлення або налаштуйте status line",
            ),
            (
                "Setup required",
                "Turn on Background refresh or set up the status line",
            ),
            (
                "Wymagana konfiguracja",
                "Włącz odświeżanie w tle lub skonfiguruj status line",
            ),
            (
                "Требуется настройка",
                "Включите фоновое обновление или настройте status line",
            ),
        );
    }
    localized_pair(
        locale,
        ("Недоступно", "Codex app-server ще не повернув дані"),
        ("Unavailable", "Codex app-server has not returned data"),
        ("Niedostępne", "Codex app-server nie zwrócił danych"),
        ("Недоступно", "Codex app-server ещё не вернул данные"),
    )
}

fn replace_provider(providers: &mut [ProviderSnapshot], value: ProviderSnapshot) {
    if let Some(provider) = providers
        .iter_mut()
        .find(|provider| provider.provider_id == value.provider_id)
    {
        *provider = value;
    }
}

fn empty_provider(id: &str) -> ProviderSnapshot {
    ProviderSnapshot {
        provider_id: id.into(),
        status: ProviderStatus::Unavailable,
        version: None,
        limits: Vec::new(),
        last_success_unix_seconds: None,
        error: None,
    }
}

pub fn apply_config(
    window: &MainWindow,
    snapshot: &UiSnapshot,
    now: i64,
    settings: &AppSettings,
    locale: Locale,
    system_light: bool,
) {
    window.set_codex_enabled(settings.codex_enabled);
    window.set_claude_enabled(settings.claude_enabled);
    let popup = locale.popup();
    window.set_labels(PopupLabels {
        five_hour: popup.five_hour.into(),
        weekly: popup.weekly.into(),
        settings: popup.settings.into(),
        disabled: popup.monitoring_disabled.into(),
        usage_title: popup.usage_title.into(),
        refresh: popup.refresh.into(),
        close: popup.close.into(),
    });
    window.set_warning_threshold(settings.warning_threshold as i32);
    window.set_critical_threshold(settings.critical_threshold as i32);
    window.set_theme_kind(theme_kind(settings.theme_mode, system_light));
    window.invoke_apply_theme_palette();
    let icons = crate::provider_icons::local();
    #[cfg(target_os = "macos")]
    let light = system_light;
    #[cfg(not(target_os = "macos"))]
    let light = settings.theme_mode == crate::settings::ThemeMode::Light;
    // Flyout marks are 14 logical px (14/18/21/28 device px at 100/125/150/200 %).
    let scale = slint::ComponentHandle::window(window).scale_factor();
    window.set_codex(provider_ui_for_locale(
        snapshot,
        "codex",
        now,
        locale,
        icons.icon(crate::provider_icons::Provider::Codex, light, 14.0, scale),
    ));
    window.set_claude(provider_ui_for_locale(
        snapshot,
        "claude",
        now,
        locale,
        icons.icon(crate::provider_icons::Provider::Claude, light, 14.0, scale),
    ));
}

pub(crate) fn theme_kind(mode: crate::settings::ThemeMode, _system_light: bool) -> i32 {
    // macOS has exactly two appearances. The legacy mode is ignored there:
    // `_system_light` already reflects the resolved native appearance. It is
    // unused on the platforms with the three legacy themes.
    #[cfg(target_os = "macos")]
    {
        let _ = mode;
        if _system_light { 2 } else { 0 }
    }
    #[cfg(not(target_os = "macos"))]
    match mode {
        crate::settings::ThemeMode::Graphite => 0,
        crate::settings::ThemeMode::BluishDark => 1,
        crate::settings::ThemeMode::Light => 2,
    }
}

#[cfg(test)]
fn provider_ui(snapshot: &UiSnapshot, id: &str, now: i64) -> ProviderCardData {
    provider_ui_for_locale(snapshot, id, now, Locale::Uk, None)
}

fn provider_ui_for_locale(
    snapshot: &UiSnapshot,
    id: &str,
    now: i64,
    locale: Locale,
    icon: Option<slint::Image>,
) -> ProviderCardData {
    let has_icon = icon.is_some();
    let icon = icon.unwrap_or_default();
    let Some(provider) = snapshot
        .providers
        .iter()
        .find(|provider| provider.provider_id == id)
    else {
        return ProviderCardData {
            icon,
            has_icon,
            plan: "".into(),
            status: locale.popup().unavailable.into(),
            status_level: 3,
            five: missing_quota(locale),
            weekly: missing_quota(locale),
        };
    };
    let fresh = provider.status == ProviderStatus::Available
        && provider
            .last_success_unix_seconds
            .is_some_and(|last| last <= now && now.saturating_sub(last) <= STALE_AFTER_SECONDS);
    let has_last_good = provider.last_success_unix_seconds.is_some();
    let strings = locale.popup();
    let (status, status_level) = if snapshot.demo {
        (strings.demo.into(), 1)
    } else if snapshot.loading && id == "codex" {
        (strings.loading.into(), 3)
    } else if provider.status == ProviderStatus::Error && id == "claude" && !has_last_good {
        let error_label = claude_error_copy(provider.error.as_ref(), locale)
            .map(|(status, _)| status)
            .unwrap_or_else(|| provider_error_label(locale));
        (error_label.into(), 2)
    } else if snapshot.claude_bridge_enabled && id == "claude" && !has_last_good {
        (strings.waiting.into(), 3)
    } else if fresh {
        let age = provider
            .last_success_unix_seconds
            .map(|last| now.saturating_sub(last))
            .unwrap_or_default();
        (relative_age(age, locale, strings.fresh), 0)
    } else if has_last_good {
        (strings.stale.into(), 1)
    } else if provider.status == ProviderStatus::Error {
        (provider_error_label(locale).into(), 2)
    } else {
        (strings.unavailable.into(), 3)
    };
    let limit = provider.limits.first();
    let claude_data = (id == "claude").then_some(&snapshot.claude_usage);
    // Claude's supported metadata does not expose an exact subscription tier.
    // Until both providers can reliably report one, the approved UI fallback
    // is to hide both badges while retaining their parsed metadata in Core.
    let plan = String::new();
    ProviderCardData {
        icon,
        has_icon,
        plan: plan.into(),
        status: status.into(),
        status_level,
        five: window_ui(
            limit.and_then(|limit| limit.primary.as_ref()),
            claude_data
                .and_then(|data| data.five_hour.as_ref())
                .and_then(|window| window.resets_at),
            now,
            has_last_good,
            locale,
        ),
        weekly: window_ui(
            limit.and_then(|limit| limit.secondary.as_ref()),
            claude_data
                .and_then(|data| data.weekly.as_ref())
                .and_then(|window| window.resets_at),
            now,
            has_last_good,
            locale,
        ),
    }
}

fn missing_quota(locale: Locale) -> QuotaView {
    QuotaView {
        remaining: "—".into(),
        reset: locale.popup().reset_unknown.into(),
        value: 0.0,
        available: false,
    }
}

fn window_ui(
    window: Option<&RateLimitWindow>,
    reset_override: Option<i64>,
    now: i64,
    has_data: bool,
    locale: Locale,
) -> QuotaView {
    let window = window.filter(|window| {
        window.used_percent.is_finite() && (0.0..=100.0).contains(&window.used_percent)
    });
    let remaining = window.map(RateLimitWindow::remaining_percent);
    let reset = reset_override.or_else(|| window.and_then(|window| window.resets_at));
    QuotaView {
        remaining: match (remaining, has_data) {
            (Some(value), true) => format!("{}%", value.round() as u8).into(),
            _ => "—".into(),
        },
        reset: match reset.filter(|reset| *reset > now) {
            Some(reset) => localized_countdown(reset.saturating_sub(now), locale).into(),
            None => locale.popup().reset_unknown.into(),
        },
        value: remaining.unwrap_or_default() as f32,
        available: has_data && remaining.is_some(),
    }
}

/// "щойно" for the first minute, then "N хв тому" (minutes since the last
/// successful read). Only called for fresh, real data.
fn relative_age(age_seconds: i64, locale: Locale, just_now: &str) -> String {
    let minutes = age_seconds.max(0) / 60;
    if minutes == 0 {
        return just_now.into();
    }
    match locale {
        Locale::Uk => format!("{minutes} хв тому"),
        Locale::En => format!("{minutes} min ago"),
        Locale::Pl => format!("{minutes} min temu"),
        Locale::Ru => format!("{minutes} мин назад"),
    }
}

fn localized_countdown(seconds: i64, locale: Locale) -> String {
    match locale {
        Locale::Uk => return ukrainian_countdown(seconds),
        Locale::Ru => return russian_countdown(seconds),
        Locale::En | Locale::Pl => {}
    }
    let seconds = seconds.max(0);
    let days = seconds / 86_400;
    let hours = seconds % 86_400 / 3_600;
    let minutes = seconds % 3_600 / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m")
    } else {
        "< 1 min".into()
    }
}

// Compact forms from the approved flyout reference: "4 год 19 хв", "2д 3г".
fn ukrainian_countdown(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let day = seconds / 86_400;
    let hour = seconds % 86_400 / 3_600;
    let minute = seconds % 3_600 / 60;
    if day > 0 {
        format!("{day}д {hour}г")
    } else if hour > 0 {
        format!("{hour} год {minute} хв")
    } else if minute > 0 {
        format!("{minute} хв")
    } else if seconds > 0 {
        "< 1 хв".into()
    } else {
        "час минув".into()
    }
}

fn russian_countdown(seconds: i64) -> String {
    let seconds = seconds.max(0);
    let day = seconds / 86_400;
    let hour = seconds % 86_400 / 3_600;
    let minute = seconds % 3_600 / 60;
    if day > 0 {
        format!("{day}д {hour}ч")
    } else if hour > 0 {
        format!("{hour} ч {minute} мин")
    } else if minute > 0 {
        format!("{minute} мин")
    } else {
        "< 1 мин".into()
    }
}

fn provider_error_label(locale: Locale) -> &'static str {
    match locale {
        Locale::Uk => "Помилка провайдера",
        Locale::En => "Provider error",
        Locale::Pl => "Błąd dostawcy",
        Locale::Ru => "Ошибка провайдера",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscription_badges_are_hidden_until_both_tiers_are_reliable() {
        let snapshot = UiSnapshot::demo(1);
        assert!(provider_ui(&snapshot, "codex", 1).plan.is_empty());
        assert!(provider_ui(&snapshot, "claude", 1).plan.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_theme_kind_has_exactly_two_values_from_the_resolved_appearance() {
        use crate::settings::ThemeMode;

        for mode in [ThemeMode::Graphite, ThemeMode::BluishDark, ThemeMode::Light] {
            assert_eq!(theme_kind(mode, true), 2);
            assert_eq!(theme_kind(mode, false), 0);
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn theme_kind_maps_exactly_three_modes() {
        use crate::settings::ThemeMode;

        assert_eq!(theme_kind(ThemeMode::Graphite, true), 0);
        assert_eq!(theme_kind(ThemeMode::BluishDark, true), 1);
        assert_eq!(theme_kind(ThemeMode::Light, false), 2);
    }

    fn snapshot(
        status: ProviderStatus,
        last: Option<i64>,
        window: Option<RateLimitWindow>,
    ) -> UiSnapshot {
        UiSnapshot {
            providers: vec![ProviderSnapshot {
                provider_id: "codex".into(),
                status,
                version: None,
                limits: vec![RateLimitSnapshot {
                    limit_id: None,
                    limit_name: None,
                    primary: window,
                    secondary: None,
                    plan_type: None,
                    rate_limit_reached_type: None,
                }],
                last_success_unix_seconds: last,
                error: None,
            }],
            demo: false,
            loading: false,
            claude_bridge_enabled: false,
            claude_usage: ClaudeUsageSnapshot::default(),
        }
    }

    #[test]
    fn missing_or_stale_percentages_never_become_zero() {
        let missing = provider_ui(&UiSnapshot::unavailable(), "codex", 100);
        assert_eq!(missing.five.remaining, "—");
        assert!(!missing.five.available);

        let stale = provider_ui(
            &snapshot(ProviderStatus::Available, Some(1), None),
            "codex",
            1000,
        );
        assert_eq!(stale.status, "Дані застаріли");
        assert_eq!(stale.five.remaining, "—");
    }

    /// Clean install: a missing CLI is "not installed" with a short how-to,
    /// never an error and never zero usage. AUM does not install anything.
    #[test]
    fn missing_clis_show_not_installed_with_instructions_and_no_values() {
        let mut codex_missing = UiSnapshot::unavailable();
        codex_missing.providers[0].error = Some(ProviderError {
            code: "codex_unavailable".into(),
            message: String::new(),
        });
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let (status, description) = codex_missing.settings_status("codex", true, 100, locale);
            assert!(status.contains("CLI"), "{locale:?}: {status}");
            assert!(
                description.contains("codex login"),
                "{locale:?}: {description}"
            );
        }
        assert_eq!(codex_missing.settings_status_level("codex", true, 100), 3);
        let view = provider_ui(&codex_missing, "codex", 100);
        assert_eq!(
            (view.five.remaining.as_str(), view.five.available),
            ("—", false)
        );

        let claude_missing = UiSnapshot::unavailable().replace_claude_cli_missing();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let (status, description) = claude_missing.settings_status("claude", true, 100, locale);
            assert!(status.contains("CLI"), "{locale:?}: {status}");
            assert!(description.contains("claude"), "{locale:?}: {description}");
        }
        assert_eq!(claude_missing.settings_status_level("claude", true, 100), 3);
        assert_eq!(
            provider_ui(&claude_missing, "claude", 100).five.remaining,
            "—"
        );

        // Data from the status line is never replaced by "not installed".
        let status_line = ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(40.0),
            five_hour_reset_at: Some(500),
            weekly_remaining_percent: Some(70.0),
            weekly_reset_at: Some(900),
            snapshot_at: 100,
        };
        let with_data = UiSnapshot::loading(true)
            .replace_claude(status_line)
            .replace_claude_cli_missing();
        assert_eq!(provider_ui(&with_data, "claude", 101).five.remaining, "40%");
    }

    #[test]
    fn fresh_values_and_reset_countdowns_are_localized() {
        let data = snapshot(
            ProviderStatus::Available,
            Some(100),
            Some(RateLimitWindow {
                used_percent: 75.0,
                window_duration_mins: None,
                resets_at: Some(3700),
            }),
        );
        let view = provider_ui(&data, "codex", 100);
        assert_eq!(view.five.remaining, "25%");
        assert_eq!(view.five.reset, "1 год 0 хв");
        assert!(view.five.available);
    }

    #[test]
    fn failed_claude_refresh_keeps_last_good_values_and_does_not_mark_them_fresh() {
        let status_line = ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(40.0),
            five_hour_reset_at: Some(500),
            weekly_remaining_percent: Some(70.0),
            weekly_reset_at: Some(900),
            snapshot_at: 100,
        };
        let last_good = UiSnapshot::loading(true).replace_claude(status_line);
        let failed = last_good.replace_claude_refresh_error(ClaudeRefreshFailure::NonzeroExit);
        let view = provider_ui(&failed, "claude", 101);
        assert_eq!(view.five.remaining, "40%");
        assert_eq!(view.weekly.remaining, "70%");
        assert_eq!(view.status, "Дані застаріли");
        assert_ne!(view.status, "щойно");
    }

    #[test]
    fn demo_data_is_explicit_and_unavailable_data_has_no_fake_percent() {
        assert_eq!(
            provider_ui(&UiSnapshot::demo(100), "codex", 100).status,
            "Демо · приклад"
        );
        assert_eq!(
            provider_ui(&UiSnapshot::unavailable(), "claude", 100)
                .weekly
                .remaining,
            "—"
        );
        assert_eq!(ukrainian_countdown(30), "< 1 хв");
    }

    #[test]
    fn settings_provider_health_distinguishes_demo_live_waiting_and_disabled() {
        let demo = UiSnapshot::demo(100);
        assert_eq!(
            demo.settings_status("codex", true, 100, Locale::En).0,
            "Demo"
        );
        assert!(
            demo.settings_status("codex", true, 100, Locale::En)
                .1
                .contains("no live")
        );

        let waiting = UiSnapshot::loading(true);
        assert_eq!(
            waiting.settings_status("claude", true, 100, Locale::En).0,
            "Waiting for data"
        );
        assert_eq!(
            UiSnapshot::loading(false)
                .settings_status("claude", true, 100, Locale::En)
                .0,
            "Setup required"
        );
        assert_eq!(
            waiting.settings_status("codex", true, 100, Locale::En).0,
            "Loading"
        );
        assert_eq!(
            waiting.settings_status("codex", false, 100, Locale::En).0,
            "Disabled"
        );
        assert_eq!(
            UiSnapshot::unavailable()
                .settings_status("codex", true, 100, Locale::En)
                .0,
            "Unavailable"
        );
    }

    #[test]
    fn demo_values_are_explicit_and_live_startup_never_uses_demo_data() {
        let demo = crate::initial_snapshot(true, false, false, 100);
        assert!(demo.demo);
        assert_eq!(provider_ui(&demo, "codex", 100).five.remaining, "58%");

        let live = crate::initial_snapshot(false, true, false, 100);
        assert!(!live.demo);
        assert_eq!(provider_ui(&live, "codex", 100).five.remaining, "—");
        assert_eq!(provider_ui(&live, "codex", 100).status, "Завантаження");

        let empty = crate::initial_snapshot(false, false, false, 100);
        assert!(!empty.demo);
        assert_eq!(provider_ui(&empty, "codex", 100).five.remaining, "—");
    }

    #[test]
    fn provider_selection_filters_alert_inputs_independently() {
        let snapshot = UiSnapshot::demo(100);
        assert_eq!(
            snapshot.alert_providers(true, false)[0].provider_id,
            "codex"
        );
        assert_eq!(
            snapshot.alert_providers(false, true)[0].provider_id,
            "claude"
        );
        assert!(snapshot.alert_providers(false, false).is_empty());
    }

    /// F-11 fixtures: (used) percentages per provider; `None` = window missing.
    fn tray_snapshot(
        codex: (Option<f64>, Option<f64>),
        claude: (Option<f64>, Option<f64>),
        updated: i64,
    ) -> UiSnapshot {
        let window = |used: Option<f64>| {
            used.map(|used_percent| RateLimitWindow {
                used_percent,
                window_duration_mins: None,
                resets_at: None,
            })
        };
        let provider = |id: &str, (five, weekly): (Option<f64>, Option<f64>)| ProviderSnapshot {
            provider_id: id.into(),
            status: ProviderStatus::Available,
            version: None,
            limits: vec![RateLimitSnapshot {
                limit_id: None,
                limit_name: None,
                primary: window(five),
                secondary: window(weekly),
                plan_type: None,
                rate_limit_reached_type: None,
            }],
            last_success_unix_seconds: Some(updated),
            error: None,
        };
        UiSnapshot {
            providers: vec![provider("codex", codex), provider("claude", claude)],
            demo: false,
            loading: false,
            claude_bridge_enabled: true,
            claude_usage: ClaudeUsageSnapshot::default(),
        }
    }

    fn remaining(values: [crate::tray::QuotaValue; 2]) -> [Option<u8>; 2] {
        [values[0].remaining_percent, values[1].remaining_percent]
    }

    /// F-11 contract with the agreed example: Codex 100 % / 94 %, Claude
    /// 96 % / 44 % remaining. Each column is one fixed window; the tightest
    /// window is never picked.
    #[test]
    fn tray_columns_follow_the_fixed_window_contract() {
        let now = 1_700_000_000;
        // used = 100 − remaining
        let snapshot = tray_snapshot((Some(0.0), Some(6.0)), (Some(4.0), Some(56.0)), now);
        // Both: left Codex 5 h, right Claude 5 h (not 94 / 44).
        assert_eq!(
            remaining(snapshot.tray_values(true, true, now)),
            [Some(100), Some(96)]
        );
        // Codex only: Codex 5 h, Codex weekly.
        assert_eq!(
            remaining(snapshot.tray_values(true, false, now)),
            [Some(100), Some(94)]
        );
        // Claude only: Claude 5 h, Claude weekly.
        assert_eq!(
            remaining(snapshot.tray_values(false, true, now)),
            [Some(96), Some(44)]
        );
        // Neither: both unavailable.
        let off = snapshot.tray_values(false, false, now);
        assert_eq!(remaining(off), [None, None]);
        assert!(
            off.iter()
                .all(|value| value.freshness == crate::tray::DataFreshness::Unavailable)
        );
        for mode in [(true, true), (true, false), (false, true)] {
            let values = snapshot.tray_values(mode.0, mode.1, now);
            assert!(
                values
                    .iter()
                    .all(|value| value.freshness == crate::tray::DataFreshness::Fresh),
                "{mode:?}"
            );
        }
        // Different weekly values never move the 5-hour columns.
        let other_weekly = tray_snapshot((Some(0.0), Some(99.0)), (Some(4.0), Some(1.0)), now);
        assert_eq!(
            remaining(other_weekly.tray_values(true, true, now)),
            [Some(100), Some(96)]
        );
    }

    /// A missing primary or secondary window makes only its own column
    /// unavailable; the other column and the other provider stay live.
    #[test]
    fn missing_windows_affect_only_their_own_column() {
        use crate::tray::DataFreshness::{Fresh, Unavailable};
        let now = 1_700_000_000;
        let no_codex_five = tray_snapshot((None, Some(6.0)), (Some(4.0), Some(56.0)), now);
        let values = no_codex_five.tray_values(true, true, now);
        assert_eq!(remaining(values), [None, Some(96)]);
        assert_eq!(
            (values[0].freshness, values[1].freshness),
            (Unavailable, Fresh)
        );
        let values = no_codex_five.tray_values(true, false, now);
        assert_eq!(remaining(values), [None, Some(94)]);
        assert_eq!(
            (values[0].freshness, values[1].freshness),
            (Unavailable, Fresh)
        );

        let no_claude_weekly = tray_snapshot((Some(0.0), Some(6.0)), (Some(4.0), None), now);
        let values = no_claude_weekly.tray_values(false, true, now);
        assert_eq!(remaining(values), [Some(96), None]);
        assert_eq!(
            (values[0].freshness, values[1].freshness),
            (Fresh, Unavailable)
        );
        // The weekly gap does not matter when both providers show 5-hour.
        assert_eq!(
            remaining(no_claude_weekly.tray_values(true, true, now)),
            [Some(100), Some(96)]
        );

        // A provider without any data leaves the other provider's column live.
        let degraded = UiSnapshot {
            providers: vec![
                empty_provider("codex"),
                tray_snapshot((None, None), (Some(35.0), Some(12.0)), now).providers[1].clone(),
            ],
            ..no_claude_weekly
        };
        let values = degraded.tray_values(true, true, now);
        assert_eq!(remaining(values), [None, Some(65)]);
        assert_eq!(
            (values[0].freshness, values[1].freshness),
            (Unavailable, Fresh)
        );
        // Invalid percentages are treated as missing, never as zero.
        let invalid = tray_snapshot((Some(f64::NAN), Some(150.0)), (Some(4.0), Some(56.0)), now);
        assert_eq!(
            remaining(invalid.tray_values(true, false, now)),
            [None, None]
        );
    }

    /// Stale last-known-good values keep their own window and are marked
    /// stale (rendered solid and muted by the tray, F-7).
    #[test]
    fn stale_last_known_good_values_keep_their_window() {
        let now = 1_700_000_000;
        let old = now - STALE_AFTER_SECONDS - 1;
        let snapshot = tray_snapshot((Some(0.0), Some(6.0)), (Some(4.0), Some(56.0)), old);
        for (mode, expected) in [
            ((true, true), [Some(100), Some(96)]),
            ((true, false), [Some(100), Some(94)]),
            ((false, true), [Some(96), Some(44)]),
        ] {
            let values = snapshot.tray_values(mode.0, mode.1, now);
            assert_eq!(remaining(values), expected, "{mode:?}");
            assert!(
                values
                    .iter()
                    .all(|value| value.freshness == crate::tray::DataFreshness::Stale),
                "{mode:?}"
            );
        }
        // Last-known-good data after a failure stays visible as stale.
        let mut failed = tray_snapshot((Some(0.0), Some(6.0)), (Some(4.0), Some(56.0)), now - 10);
        failed.providers[0].status = ProviderStatus::Error;
        let values = failed.tray_values(true, true, now);
        assert_eq!(remaining(values), [Some(100), Some(96)]);
        assert_eq!(values[0].freshness, crate::tray::DataFreshness::Stale);
        assert_eq!(values[1].freshness, crate::tray::DataFreshness::Fresh);
    }

    #[test]
    fn loading_and_last_known_good_states_remain_distinguishable() {
        assert_eq!(
            provider_ui(&UiSnapshot::loading(false), "codex", 100).status,
            "Завантаження"
        );
        assert_eq!(
            provider_ui(&UiSnapshot::loading(false), "claude", 100).status,
            "Недоступно"
        );
        assert_eq!(
            provider_ui(&UiSnapshot::loading(true), "claude", 100).status,
            "Очікування"
        );

        let stale = snapshot(
            ProviderStatus::Error,
            Some(1),
            Some(RateLimitWindow {
                used_percent: 80.0,
                window_duration_mins: Some(300),
                resets_at: None,
            }),
        );
        let view = provider_ui(&stale, "codex", 2_000);
        assert_eq!(view.status, "Дані застаріли");
        assert_eq!(view.five.remaining, "20%");
        assert!(view.five.available);
    }

    #[test]
    fn status_line_resets_reach_the_flyout_and_count_down_locally() {
        let now = 1_700_000_000;
        let raw = format!(
            r#"{{"rate_limits":{{"five_hour":{{"used_percentage":33,"resets_at":{} }},"seven_day":{{"used_percentage":14,"resets_at":{} }}}}}}"#,
            now + 3_600,
            now + 86_400
        );
        let normalized = ClaudeStatusLineSnapshot::from_status_line_json(&raw, now).unwrap();
        let initial = UiSnapshot::loading(true);
        let with_claude = initial.replace_claude(normalized);
        assert_eq!(
            provider_ui(&with_claude, "claude", now).five.remaining,
            "67%"
        );
        assert_eq!(
            provider_ui(&with_claude, "claude", now).weekly.remaining,
            "86%"
        );
        assert_eq!(
            provider_ui(&with_claude, "claude", now).weekly.reset,
            "1д 0г"
        );
        let ticked = provider_ui(&with_claude, "claude", now + 60);
        assert_eq!(ticked.five.reset, "59 хв");
        assert_eq!(ticked.weekly.reset, "23 год 59 хв");
        let newer_status_line = ClaudeStatusLineSnapshot {
            five_hour_remaining_percent: Some(68.0),
            five_hour_reset_at: None,
            weekly_remaining_percent: Some(84.0),
            weekly_reset_at: None,
            snapshot_at: now + 120,
        };
        let merged = with_claude.replace_claude(newer_status_line);
        let merged_view = provider_ui(&merged, "claude", now + 120);
        assert_eq!(merged_view.five.remaining, "68%");
        assert_eq!(merged_view.five.reset, "58 хв");
        assert_eq!(merged_view.weekly.remaining, "84%");
        assert_eq!(merged_view.weekly.reset, "23 год 58 хв");
        assert_eq!(
            provider_ui(&with_claude, "codex", now).status,
            "Завантаження"
        );
        let codex = snapshot(ProviderStatus::Available, Some(now), None)
            .providers
            .into_iter()
            .next()
            .unwrap();
        let updated = with_claude.replace_codex(codex);
        assert_eq!(provider_ui(&updated, "codex", now).status, "щойно");
        assert_eq!(
            provider_ui(&with_claude, "claude", now + STALE_AFTER_SECONDS + 1).status,
            "Дані застаріли"
        );
    }

    #[test]
    fn enabled_bridge_errors_are_visible_without_fabricated_values() {
        let snapshot = UiSnapshot::loading(true).replace_claude_bridge_error();
        let view = provider_ui(&snapshot, "claude", 1_700_000_000);
        assert_eq!(view.status, Locale::Uk.claude_bridge_error().0);
        assert_eq!(view.five.remaining, "—");
        assert!(!view.five.available);
    }

    #[test]
    fn claude_refresh_categories_survive_adapter_and_localize_separately_from_bridge_errors() {
        let failures = [
            ClaudeRefreshFailure::InvalidOverride,
            ClaudeRefreshFailure::PermissionDenied,
            ClaudeRefreshFailure::UntrustedExecutable,
            ClaudeRefreshFailure::UnsupportedExecutable,
            ClaudeRefreshFailure::IncompatibleCli,
            ClaudeRefreshFailure::DiscoveryFailure,
            ClaudeRefreshFailure::SpawnFailure,
            ClaudeRefreshFailure::NonzeroExit,
            ClaudeRefreshFailure::Timeout,
            ClaudeRefreshFailure::EmptyOutput,
            ClaudeRefreshFailure::UnrecognizedFormat,
            ClaudeRefreshFailure::NoQuotaValues,
            ClaudeRefreshFailure::ProcessIoFailure,
        ];
        for failure in failures {
            let snapshot = UiSnapshot::loading(true).replace_claude_refresh_error(failure);
            let code = snapshot
                .providers
                .iter()
                .find(|provider| provider.provider_id == "claude")
                .and_then(|provider| provider.error.as_ref())
                .map(|error| error.code.as_str());
            assert_eq!(
                code,
                Some(format!("claude_refresh_{}", failure.category()).as_str())
            );

            for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
                let (status, description) = locale.claude_refresh_failure(failure).unwrap();
                assert!(!status.is_empty());
                assert!(!description.is_empty());
                assert!(!status.to_ascii_lowercase().contains("bridge"));
                assert_eq!(
                    provider_ui_for_locale(&snapshot, "claude", 100, locale, None).status,
                    status
                );
                let (settings_status, settings_description) =
                    snapshot.settings_status("claude", true, 100, locale);
                assert_eq!(settings_status, status);
                assert_eq!(settings_description, description);
            }
        }

        let bridge = UiSnapshot::loading(true).replace_claude_bridge_error();
        for locale in [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru] {
            let (status, description) = locale.claude_bridge_error();
            assert_eq!(
                provider_ui_for_locale(&bridge, "claude", 100, locale, None).status,
                status
            );
            assert_eq!(
                bridge.settings_status("claude", true, 100, locale),
                (status.into(), description.into())
            );
        }
    }

    #[test]
    fn reset_countdown_never_goes_negative_or_fabricates_missing_reset() {
        let elapsed = snapshot(
            ProviderStatus::Available,
            Some(100),
            Some(RateLimitWindow {
                used_percent: 25.0,
                window_duration_mins: None,
                resets_at: Some(50),
            }),
        );
        assert_eq!(provider_ui(&elapsed, "codex", 100).five.reset, "—");
        let unknown = snapshot(
            ProviderStatus::Available,
            Some(100),
            Some(RateLimitWindow {
                used_percent: 25.0,
                window_duration_mins: None,
                resets_at: None,
            }),
        );
        assert_eq!(provider_ui(&unknown, "codex", 100).five.reset, "—");
    }
}
