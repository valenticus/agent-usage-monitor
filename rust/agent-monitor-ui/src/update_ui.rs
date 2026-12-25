//! F9.3: what Settings -> About shows for the updater, as plain data.
//!
//! [`view`] turns (channel surface, controller phase, installer readiness)
//! into a [`ViewModel`] with the localized text and the visibility of every
//! control. The Slint window only displays it, so the whole state table is
//! testable without a window, and the QA previews and the real flow share one
//! renderer. Progress comes from real events only: a percentage exists only
//! while bytes are being received; every other busy step is indeterminate.

use crate::localization::Locale;
use crate::update_service::{Failure, OfferInfo, Phase, Stage, Surface};

pub struct UpdateTexts {
    pub update_now: &'static str,
    pub cancel: &'static str,
    pub retry: &'static str,
    pub retry_check: &'static str,
    pub downloading: &'static str,
    pub verifying: &'static str,
    pub preparing: &'static str,
    pub installing: &'static str,
    pub restarting: &'static str,
    pub recommended: &'static str,
    pub unverified: &'static str,
    pub tls: &'static str,
    pub busy: &'static str,
    pub storage: &'static str,
    pub disk_full: &'static str,
    pub blocked: &'static str,
    pub retry_blocked: &'static str,
    pub integrity: &'static str,
    pub not_ready: &'static str,
    pub install_reverted: &'static str,
    pub install_unconfirmed: &'static str,
    pub foreign_leftovers: &'static str,
    pub corrupt_journal: &'static str,
    pub homebrew_hint: &'static str,
    pub release_hint: &'static str,
    pub invitation_title: &'static str,
    pub invitation_description: &'static str,
    pub invitation_accept: &'static str,
    pub invitation_decline: &'static str,
    pub auto_description: &'static str,
    pub toast_title: &'static str,
    pub toast_body: &'static str,
    pub tray_item: &'static str,
    pub megabytes: &'static str,
    pub of: &'static str,
}

pub fn texts(locale: Locale) -> &'static UpdateTexts {
    match locale {
        Locale::Uk => &UK,
        Locale::En => &EN,
        Locale::Pl => &PL,
        Locale::Ru => &RU,
    }
}

static UK: UpdateTexts = UpdateTexts {
    update_now: "Оновити",
    cancel: "Скасувати",
    retry: "Спробувати ще раз",
    retry_check: "Перевірити ще раз",
    downloading: "Завантаження",
    verifying: "Перевірка пакета…",
    preparing: "Підготовка до встановлення…",
    installing: "Встановлення…",
    restarting: "Перезапуск застосунку…",
    recommended: "Увага: встановлену версію відкликано. Оновіть якомога швидше.",
    unverified: "Не вдалося підтвердити підпис оновлення. Нові версії дивіться на сторінці релізів.",
    tls: "Не вдалося встановити захищене з’єднання.",
    busy: "Сховище оновлень зайняте іншим процесом. Спробуйте трохи пізніше.",
    storage: "Не вдалося використати папку оновлень.",
    disk_full: "Недостатньо місця на диску для завантаження.",
    blocked: "Оновлення зараз недоступні для цієї збірки.",
    retry_blocked: "Попередня спроба встановити цю версію не вдалася, тому повтор тимчасово заблоковано: на 24 години, а після трьох невдач до виходу новішої версії.",
    integrity: "Завантажений пакет не збігається з підписаним, його відхилено.",
    not_ready: "Встановлення ще недоступне для цієї збірки.",
    install_reverted: "Не вдалося встановити оновлення. Встановлену версію відновлено, вона не змінилась.",
    install_unconfirmed: "Встановлення не завершилось. Стан встановленої версії не підтверджено: перезапустіть програму й перевірте версію в цьому розділі.",
    foreign_leftovers: "Оновлення не встановлено: у папці _aum-update поруч із програмою є сторонні файли. AUM їх не видаляє. Перенесіть їх в інше місце, перевірте версію в цьому розділі та спробуйте ще раз.",
    corrupt_journal: "Запис оновлення пошкоджений. Автоматичне відновлення зупинено; файл не змінено.",
    homebrew_hint: "Оновіть через Homebrew: brew upgrade --cask agent-usage-monitor",
    release_hint: "Завантажте її зі сторінки релізів.",
    invitation_title: "Перевіряти оновлення автоматично?",
    invitation_description: "AUM перевірятиме нові версії раз на 24 години. Завантаження й встановлення починаються лише після натискання «Оновити». Поки ви не відповіли, запитів немає.",
    invitation_accept: "Увімкнути",
    invitation_decline: "Не зараз",
    auto_description: "Перевірка нових версій раз на 24 години, поки AUM запущений. Завантаження й встановлення починаються лише після натискання «Оновити».",
    toast_title: "Доступне оновлення AUM",
    toast_body: "Нова версія v{version}. Відкрийте Налаштування, розділ «Оновлення».",
    tray_item: "Доступне оновлення v{version}",
    megabytes: "МБ",
    of: "з",
};

static EN: UpdateTexts = UpdateTexts {
    update_now: "Update",
    cancel: "Cancel",
    retry: "Try again",
    retry_check: "Check again",
    downloading: "Downloading",
    verifying: "Verifying the package…",
    preparing: "Preparing the installation…",
    installing: "Installing…",
    restarting: "Restarting the app…",
    recommended: "Warning: the installed version has been revoked. Update as soon as possible.",
    unverified: "The update signature could not be confirmed. See the releases page for new versions.",
    tls: "A secure connection could not be established.",
    busy: "The update store is in use by another process. Try again in a moment.",
    storage: "The update folder could not be used.",
    disk_full: "Not enough disk space for the download.",
    blocked: "Updates are not available for this build right now.",
    retry_blocked: "An earlier attempt to install this version failed, so retrying is paused: for 24 hours, or after three failures until a newer version is released.",
    integrity: "The downloaded package does not match the signed one and was rejected.",
    not_ready: "Installing is not available for this build yet.",
    install_reverted: "The update could not be installed. The previous version was restored and is unchanged.",
    install_unconfirmed: "The installation did not finish. The installed version could not be confirmed: restart the app and check the version in this section.",
    foreign_leftovers: "The update was not installed: the _aum-update folder next to the app contains other files. AUM does not delete them. Move them elsewhere, check the version in this section and try again.",
    corrupt_journal: "The update record is corrupted. Automatic recovery stopped; the file was left unchanged.",
    homebrew_hint: "Update with Homebrew: brew upgrade --cask agent-usage-monitor",
    release_hint: "Download it from the releases page.",
    invitation_title: "Check for updates automatically?",
    invitation_description: "AUM will look for new versions once every 24 hours. Downloading and installing start only after you press “Update”. Nothing is requested until you answer.",
    invitation_accept: "Turn on",
    invitation_decline: "Not now",
    auto_description: "Looks for new versions once every 24 hours while AUM is running. Downloading and installing start only after you press “Update”.",
    toast_title: "AUM update available",
    toast_body: "New version v{version}. Open Settings, Updates.",
    tray_item: "Update available v{version}",
    megabytes: "MB",
    of: "of",
};

static PL: UpdateTexts = UpdateTexts {
    update_now: "Aktualizuj",
    cancel: "Anuluj",
    retry: "Spróbuj ponownie",
    retry_check: "Sprawdź ponownie",
    downloading: "Pobieranie",
    verifying: "Weryfikacja pakietu…",
    preparing: "Przygotowanie instalacji…",
    installing: "Instalowanie…",
    restarting: "Ponowne uruchamianie aplikacji…",
    recommended: "Uwaga: zainstalowana wersja została unieważniona. Zaktualizuj jak najszybciej.",
    unverified: "Nie udało się potwierdzić podpisu aktualizacji. Nowe wersje znajdziesz na stronie wydań.",
    tls: "Nie udało się nawiązać bezpiecznego połączenia.",
    busy: "Magazyn aktualizacji jest używany przez inny proces. Spróbuj za chwilę.",
    storage: "Nie udało się użyć folderu aktualizacji.",
    disk_full: "Za mało miejsca na dysku do pobrania.",
    blocked: "Aktualizacje są teraz niedostępne dla tej wersji.",
    retry_blocked: "Poprzednia próba instalacji tej wersji się nie powiodła, więc ponowienie jest wstrzymane: na 24 godziny, a po trzech niepowodzeniach do wydania nowszej wersji.",
    integrity: "Pobrany pakiet nie zgadza się z podpisanym i został odrzucony.",
    not_ready: "Instalowanie nie jest jeszcze dostępne dla tej wersji.",
    install_reverted: "Nie udało się zainstalować aktualizacji. Poprzednią wersję przywrócono, jest bez zmian.",
    install_unconfirmed: "Instalacja nie została ukończona. Nie potwierdzono zainstalowanej wersji: uruchom aplikację ponownie i sprawdź wersję w tej sekcji.",
    foreign_leftovers: "Aktualizacja nie została zainstalowana: w folderze _aum-update obok programu są obce pliki. AUM ich nie usuwa. Przenieś je w inne miejsce, sprawdź wersję w tej sekcji i spróbuj ponownie.",
    corrupt_journal: "Dziennik aktualizacji jest uszkodzony. Automatyczne odzyskiwanie zatrzymano; plik pozostawiono bez zmian.",
    homebrew_hint: "Zaktualizuj przez Homebrew: brew upgrade --cask agent-usage-monitor",
    release_hint: "Pobierz ją ze strony wydań.",
    invitation_title: "Sprawdzać aktualizacje automatycznie?",
    invitation_description: "AUM będzie szukać nowych wersji raz na 24 godziny. Pobieranie i instalacja zaczynają się dopiero po kliknięciu „Aktualizuj”. Do czasu odpowiedzi nic nie jest wysyłane.",
    invitation_accept: "Włącz",
    invitation_decline: "Nie teraz",
    auto_description: "Sprawdza nowe wersje raz na 24 godziny, gdy AUM działa. Pobieranie i instalacja zaczynają się dopiero po kliknięciu „Aktualizuj”.",
    toast_title: "Dostępna aktualizacja AUM",
    toast_body: "Nowa wersja v{version}. Otwórz Ustawienia, sekcja „Aktualizacje”.",
    tray_item: "Dostępna aktualizacja v{version}",
    megabytes: "MB",
    of: "z",
};

static RU: UpdateTexts = UpdateTexts {
    update_now: "Обновить",
    cancel: "Отмена",
    retry: "Повторить",
    retry_check: "Проверить ещё раз",
    downloading: "Загрузка",
    verifying: "Проверка пакета…",
    preparing: "Подготовка к установке…",
    installing: "Установка…",
    restarting: "Перезапуск приложения…",
    recommended: "Внимание: установленная версия отозвана. Обновите как можно скорее.",
    unverified: "Не удалось подтвердить подпись обновления. Новые версии смотрите на странице релизов.",
    tls: "Не удалось установить защищённое соединение.",
    busy: "Хранилище обновлений занято другим процессом. Повторите чуть позже.",
    storage: "Не удалось использовать папку обновлений.",
    disk_full: "Недостаточно места на диске для загрузки.",
    blocked: "Обновления сейчас недоступны для этой сборки.",
    retry_blocked: "Прошлая попытка установить эту версию не удалась, поэтому повтор временно заблокирован: на 24 часа, а после трёх неудач до выхода более новой версии.",
    integrity: "Загруженный пакет не совпадает с подписанным и отклонён.",
    not_ready: "Установка для этой сборки пока недоступна.",
    install_reverted: "Не удалось установить обновление. Прежняя версия восстановлена и не изменилась.",
    install_unconfirmed: "Установка не завершилась. Состояние установленной версии не подтверждено: перезапустите приложение и проверьте версию в этом разделе.",
    foreign_leftovers: "Обновление не установлено: в папке _aum-update рядом с программой есть посторонние файлы. AUM их не удаляет. Перенесите их в другое место, проверьте версию в этом разделе и повторите попытку.",
    corrupt_journal: "Журнал обновления повреждён. Автоматическое восстановление остановлено; файл оставлен без изменений.",
    homebrew_hint: "Обновите через Homebrew: brew upgrade --cask agent-usage-monitor",
    release_hint: "Скачайте её со страницы релизов.",
    invitation_title: "Проверять обновления автоматически?",
    invitation_description: "AUM будет искать новые версии раз в 24 часа. Загрузка и установка начинаются только после нажатия «Обновить». Пока вы не ответили, запросов нет.",
    invitation_accept: "Включить",
    invitation_decline: "Не сейчас",
    auto_description: "Проверка новых версий раз в 24 часа, пока AUM запущен. Загрузка и установка начинаются только после нажатия «Обновить».",
    toast_title: "Доступно обновление AUM",
    toast_body: "Новая версия v{version}. Откройте Настройки, раздел «Обновления».",
    tray_item: "Доступно обновление v{version}",
    megabytes: "МБ",
    of: "из",
};

pub fn toast_body(locale: Locale, version: &str) -> String {
    texts(locale).toast_body.replace("{version}", version)
}

pub fn tray_item(locale: Locale, version: &str) -> String {
    texts(locale).tray_item.replace("{version}", version)
}

/// Everything the About update block displays.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewModel {
    /// False hides the whole block (demo/QA processes).
    pub visible: bool,
    pub status: String,
    pub status_accent: bool,
    /// A warning shown on its own line below the status (revoked version).
    pub warning: String,
    pub check_visible: bool,
    pub check_enabled: bool,
    pub check_label: String,
    pub primary_visible: bool,
    pub primary_label: String,
    pub cancel_visible: bool,
    pub cancel_label: String,
    pub release_visible: bool,
    pub release_label: String,
    pub progress_visible: bool,
    pub progress_indeterminate: bool,
    pub progress: f32,
    pub invitation_visible: bool,
    pub invitation_title: String,
    pub invitation_description: String,
    pub invitation_accept: String,
    pub invitation_decline: String,
    /// The automatic-check toggle card.
    pub auto_visible: bool,
    pub auto_description: String,
}

impl ViewModel {
    #[cfg(test)]
    pub fn visible_buttons(&self) -> usize {
        [
            self.check_visible,
            self.primary_visible,
            self.cancel_visible,
            self.release_visible,
        ]
        .into_iter()
        .filter(|visible| *visible)
        .count()
    }
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / (1024.0 * 1024.0))
}

fn failure_text(locale: Locale, failure: Failure) -> String {
    let own = texts(locale);
    let settings = locale.settings();
    match failure {
        Failure::Offline => settings.update_offline.to_string(),
        Failure::Timeout => settings.update_timeout.to_string(),
        Failure::Http(code) => format!("{} ({code})", settings.update_http),
        Failure::Invalid => settings.update_invalid.to_string(),
        Failure::Unverified => own.unverified.to_string(),
        Failure::Tls => own.tls.to_string(),
        Failure::Busy => own.busy.to_string(),
        Failure::Storage => own.storage.to_string(),
        Failure::DiskFull => own.disk_full.to_string(),
        Failure::Blocked | Failure::NotDue | Failure::Cancelled => own.blocked.to_string(),
        Failure::Integrity => own.integrity.to_string(),
        Failure::RetryBlocked => own.retry_blocked.to_string(),
        Failure::NotReady => own.not_ready.to_string(),
        Failure::Reverted => own.install_reverted.to_string(),
        Failure::Unconfirmed => own.install_unconfirmed.to_string(),
        Failure::ForeignLeftovers => own.foreign_leftovers.to_string(),
        Failure::CorruptJournal => own.corrupt_journal.to_string(),
    }
}

fn base() -> ViewModel {
    ViewModel {
        visible: true,
        status: String::new(),
        status_accent: false,
        warning: String::new(),
        check_visible: false,
        check_enabled: true,
        check_label: String::new(),
        primary_visible: false,
        primary_label: String::new(),
        cancel_visible: false,
        cancel_label: String::new(),
        release_visible: false,
        release_label: String::new(),
        progress_visible: false,
        progress_indeterminate: false,
        progress: 0.0,
        invitation_visible: false,
        invitation_title: String::new(),
        invitation_description: String::new(),
        invitation_accept: String::new(),
        invitation_decline: String::new(),
        auto_visible: false,
        auto_description: String::new(),
    }
}

/// The About update block for a surface and a phase. `installer_ready` is true
/// only when a platform installer can really replace the application.
pub fn view(
    locale: Locale,
    surface: Surface,
    phase: &Phase,
    installer_ready: bool,
    installed: &str,
) -> ViewModel {
    let own = texts(locale);
    let settings = locale.settings();
    let mut vm = base();
    match surface {
        Surface::Hidden => {
            vm.visible = false;
            return vm;
        }
        Surface::NoticeStore => {
            vm.status = settings.update_store.to_string();
            return vm;
        }
        Surface::Unavailable => {
            vm.status = settings.update_unknown.to_string();
            return vm;
        }
        Surface::Invitation => {
            vm.invitation_visible = true;
            vm.invitation_title = own.invitation_title.to_string();
            vm.invitation_description = own.invitation_description.to_string();
            vm.invitation_accept = own.invitation_accept.to_string();
            vm.invitation_decline = own.invitation_decline.to_string();
        }
        Surface::Checks { .. } => {
            vm.auto_visible = true;
            vm.auto_description = own.auto_description.to_string();
        }
    }
    let (self_updating, homebrew) = match surface {
        Surface::Checks {
            self_updating,
            homebrew,
            ..
        } => (self_updating, homebrew),
        // During the invitation only a manual check exists, as for any channel
        // that updates itself.
        _ => (true, false),
    };
    vm.check_label = settings.update_check.to_string();
    vm.release_label = settings.update_release.to_string();
    // Default: the manual check, always possible.
    vm.check_visible = true;

    let available = |offer: &OfferInfo, vm: &mut ViewModel| {
        let mut text = format!(
            "{}: v{} → v{}",
            settings.update_available, installed, offer.version
        );
        if offer.current_revoked {
            // Its own prominent line, not a clause of the status.
            vm.warning = own.recommended.to_string();
        }
        if !self_updating {
            text.push_str(" · ");
            text.push_str(if homebrew {
                own.homebrew_hint
            } else {
                own.release_hint
            });
        }
        vm.status = text;
        vm.status_accent = true;
        vm.release_visible = true;
    };
    match phase {
        Phase::Idle => {}
        Phase::Checking => {
            vm.status = settings.update_checking.to_string();
            vm.check_enabled = false;
        }
        Phase::Current => vm.status = settings.update_current.to_string(),
        Phase::Available(offer) => {
            available(offer, &mut vm);
            if self_updating && installer_ready {
                vm.check_visible = false;
                vm.primary_visible = true;
                vm.primary_label = own.update_now.to_string();
            }
        }
        Phase::Downloading { received, total } => {
            vm.check_visible = false;
            vm.cancel_visible = true;
            vm.cancel_label = own.cancel.to_string();
            vm.progress_visible = true;
            if *total > 0 {
                let fraction = (*received as f64 / *total as f64).clamp(0.0, 1.0);
                vm.progress = fraction as f32;
                vm.status = format!(
                    "{} {}% ({} {} {} {})",
                    own.downloading,
                    (fraction * 100.0).floor() as u32,
                    megabytes(*received),
                    own.of,
                    megabytes(*total),
                    own.megabytes
                );
            } else {
                vm.progress_indeterminate = true;
                vm.status = format!("{}…", own.downloading);
            }
        }
        Phase::Verifying | Phase::Preparing | Phase::Installing | Phase::Restarting => {
            vm.check_visible = false;
            vm.progress_visible = true;
            vm.progress_indeterminate = true;
            vm.status = match phase {
                Phase::Verifying => own.verifying,
                Phase::Preparing => own.preparing,
                Phase::Installing => own.installing,
                _ => own.restarting,
            }
            .to_string();
        }
        Phase::Failed { stage, failure } => {
            vm.status = failure_text(locale, *failure);
            match stage {
                Stage::Check => {
                    vm.check_label = own.retry_check.to_string();
                    // An unconfirmed signature is a notice, never an update:
                    // the releases page stays reachable.
                    vm.release_visible = *failure == Failure::Unverified;
                }
                Stage::Download | Stage::Install => {
                    vm.check_visible = false;
                    vm.primary_visible = true;
                    vm.primary_label = own.retry.to_string();
                    vm.release_visible = true;
                }
            }
        }
    }
    vm
}

/// Shows the view model in the Settings window. Visibility of the whole block
/// (`updates-ui-visible`) is decided elsewhere.
pub fn apply(window: &crate::SettingsWindow, vm: &ViewModel) {
    window.set_update_status(vm.status.as_str().into());
    window.set_update_available(vm.status_accent);
    window.set_update_warning(vm.warning.as_str().into());
    window.set_update_check_visible(vm.check_visible);
    window.set_update_check_enabled(vm.check_enabled);
    window.set_update_check_label(vm.check_label.as_str().into());
    window.set_update_primary_visible(vm.primary_visible);
    window.set_update_primary_label(vm.primary_label.as_str().into());
    window.set_update_cancel_visible(vm.cancel_visible);
    window.set_update_cancel_label(vm.cancel_label.as_str().into());
    window.set_update_release_visible(vm.release_visible);
    window.set_update_release_label(vm.release_label.as_str().into());
    window.set_update_progress_visible(vm.progress_visible);
    window.set_update_progress_indeterminate(vm.progress_indeterminate);
    window.set_update_progress(vm.progress);
    window.set_update_invitation_visible(vm.invitation_visible);
    window.set_update_invitation_title(vm.invitation_title.as_str().into());
    window.set_update_invitation_description(vm.invitation_description.as_str().into());
    window.set_update_invitation_accept(vm.invitation_accept.as_str().into());
    window.set_update_invitation_decline(vm.invitation_decline.as_str().into());
    window.set_update_auto_visible(vm.auto_visible);
    window.set_update_auto_description(vm.auto_description.as_str().into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_service::{Failure, Phase, Stage, Surface};

    const LOCALES: [Locale; 4] = [Locale::Uk, Locale::En, Locale::Pl, Locale::Ru];

    fn checks() -> Surface {
        Surface::Checks {
            automatic: true,
            self_updating: true,
            homebrew: false,
        }
    }

    fn offer() -> OfferInfo {
        OfferInfo {
            version: "0.5.1".into(),
            current_revoked: false,
        }
    }

    fn all_phases() -> Vec<Phase> {
        let mut phases = vec![
            Phase::Idle,
            Phase::Checking,
            Phase::Current,
            Phase::Available(offer()),
            Phase::Available(OfferInfo {
                current_revoked: true,
                ..offer()
            }),
            Phase::Downloading {
                received: 0,
                total: 0,
            },
            Phase::Downloading {
                received: 12_345_678,
                total: 29_000_000,
            },
            Phase::Verifying,
            Phase::Preparing,
            Phase::Installing,
            Phase::Restarting,
        ];
        for stage in [Stage::Check, Stage::Download, Stage::Install] {
            for failure in [
                Failure::Offline,
                Failure::Timeout,
                Failure::Tls,
                Failure::Http(503),
                Failure::Invalid,
                Failure::Unverified,
                Failure::Busy,
                Failure::Storage,
                Failure::DiskFull,
                Failure::Blocked,
                Failure::RetryBlocked,
                Failure::Integrity,
                Failure::NotReady,
                Failure::Reverted,
                Failure::Unconfirmed,
                Failure::ForeignLeftovers,
                Failure::CorruptJournal,
            ] {
                phases.push(Phase::Failed { stage, failure });
            }
        }
        phases
    }

    #[test]
    fn every_text_exists_in_every_language_and_is_translated() {
        let fields = |t: &UpdateTexts| {
            vec![
                t.update_now,
                t.cancel,
                t.retry,
                t.retry_check,
                t.downloading,
                t.verifying,
                t.preparing,
                t.installing,
                t.restarting,
                t.recommended,
                t.unverified,
                t.tls,
                t.busy,
                t.storage,
                t.disk_full,
                t.blocked,
                t.retry_blocked,
                t.integrity,
                t.not_ready,
                t.install_reverted,
                t.install_unconfirmed,
                t.foreign_leftovers,
                t.corrupt_journal,
                t.homebrew_hint,
                t.release_hint,
                t.invitation_title,
                t.invitation_description,
                t.invitation_accept,
                t.invitation_decline,
                t.auto_description,
                t.toast_title,
                t.toast_body,
                t.tray_item,
                t.megabytes,
                t.of,
            ]
        };
        let english = fields(texts(Locale::En));
        for locale in LOCALES {
            let own = fields(texts(locale));
            assert!(own.iter().all(|text| !text.trim().is_empty()), "{locale:?}");
            if locale != Locale::En {
                // Everything except the shell command and the unit-free words is
                // different from English.
                let same = own.iter().zip(&english).filter(|(a, b)| a == b).count();
                assert!(same <= 1, "{locale:?}: {same} untranslated texts");
            }
            assert!(texts(locale).toast_body.contains("{version}"));
            assert!(texts(locale).tray_item.contains("{version}"));
            assert!(toast_body(locale, "0.5.1").contains("0.5.1"));
            assert!(!tray_item(locale, "0.5.1").contains('{'));
        }
    }

    #[test]
    fn corrupt_journal_failure_uses_its_localized_message() {
        for locale in LOCALES {
            let vm = view(
                locale,
                checks(),
                &Phase::Failed {
                    stage: Stage::Install,
                    failure: Failure::CorruptJournal,
                },
                true,
                "0.4.1",
            );
            assert_eq!(vm.status, texts(locale).corrupt_journal);
        }
    }

    #[test]
    fn no_more_than_two_buttons_in_any_state_and_busy_states_offer_no_new_action() {
        for locale in LOCALES {
            for surface in [checks(), Surface::Invitation] {
                for installer_ready in [false, true] {
                    for phase in all_phases() {
                        let vm = view(locale, surface, &phase, installer_ready, "0.4.1");
                        assert!(vm.visible_buttons() <= 2, "{phase:?} {vm:?}");
                        if phase.is_busy() && !matches!(phase, Phase::Checking) {
                            assert!(!vm.check_visible && !vm.primary_visible, "{phase:?}");
                        }
                        if matches!(phase, Phase::Checking) {
                            assert!(vm.check_visible && !vm.check_enabled);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn progress_is_real_a_percentage_only_while_bytes_arrive() {
        for locale in LOCALES {
            let vm = view(
                locale,
                checks(),
                &Phase::Downloading {
                    received: 14_500_000,
                    total: 29_000_000,
                },
                true,
                "0.4.1",
            );
            assert!(vm.progress_visible && !vm.progress_indeterminate);
            assert!((vm.progress - 0.5).abs() < 1e-6);
            assert!(vm.status.contains("50%"), "{}", vm.status);
            assert!(vm.cancel_visible);
            // Unknown total: no percentage at all.
            let unknown = view(
                locale,
                checks(),
                &Phase::Downloading {
                    received: 10,
                    total: 0,
                },
                true,
                "0.4.1",
            );
            assert!(unknown.progress_indeterminate && !unknown.status.contains('%'));
            // Every other busy step is indeterminate, never a made-up number.
            for phase in [
                Phase::Verifying,
                Phase::Preparing,
                Phase::Installing,
                Phase::Restarting,
            ] {
                let vm = view(locale, checks(), &phase, true, "0.4.1");
                assert!(
                    vm.progress_visible && vm.progress_indeterminate,
                    "{phase:?}"
                );
                assert!(!vm.status.contains('%'), "{phase:?}");
            }
        }
    }

    #[test]
    fn the_update_action_exists_only_with_a_ready_installer_on_a_self_updating_channel() {
        let available = Phase::Available(offer());
        for locale in LOCALES {
            let not_ready = view(locale, checks(), &available, false, "0.4.1");
            assert!(
                !not_ready.primary_visible && not_ready.check_visible && not_ready.release_visible
            );
            let ready = view(locale, checks(), &available, true, "0.4.1");
            assert!(ready.primary_visible && !ready.check_visible && ready.release_visible);
            assert_eq!(ready.primary_label, texts(locale).update_now);
            // Homebrew and unmanaged installs are told how to update, never offered it.
            for homebrew in [true, false] {
                let notice = Surface::Checks {
                    automatic: false,
                    self_updating: false,
                    homebrew,
                };
                let vm = view(locale, notice, &available, true, "0.4.1");
                assert!(!vm.primary_visible, "{homebrew}");
                assert!(vm.status.contains("0.5.1"));
                assert_eq!(
                    vm.status
                        .contains("brew upgrade --cask agent-usage-monitor"),
                    homebrew
                );
            }
        }
    }

    #[test]
    fn failures_offer_a_retry_and_an_unverified_answer_is_only_a_notice() {
        for locale in LOCALES {
            let check_failed = view(
                locale,
                checks(),
                &Phase::Failed {
                    stage: Stage::Check,
                    failure: Failure::Offline,
                },
                false,
                "0.4.1",
            );
            assert!(check_failed.check_visible && !check_failed.status_accent);
            assert_eq!(check_failed.check_label, texts(locale).retry_check);
            assert!(!check_failed.release_visible);

            let unverified = view(
                locale,
                checks(),
                &Phase::Failed {
                    stage: Stage::Check,
                    failure: Failure::Unverified,
                },
                true,
                "0.4.1",
            );
            // Never the "available" look and never the Update action.
            assert!(!unverified.status_accent && !unverified.primary_visible);
            assert!(unverified.release_visible);

            let download_failed = view(
                locale,
                checks(),
                &Phase::Failed {
                    stage: Stage::Download,
                    failure: Failure::Integrity,
                },
                true,
                "0.4.1",
            );
            assert!(download_failed.primary_visible);
            assert_eq!(download_failed.primary_label, texts(locale).retry);
            assert_eq!(download_failed.status, texts(locale).integrity);
        }
    }

    #[test]
    fn channels_without_checks_show_a_notice_and_demo_hides_the_block() {
        for locale in LOCALES {
            let store = view(locale, Surface::NoticeStore, &Phase::Idle, false, "0.4.1");
            assert_eq!(store.status, locale.settings().update_store);
            assert_eq!(store.visible_buttons(), 0);
            assert!(!store.auto_visible);
            let unknown = view(locale, Surface::Unavailable, &Phase::Idle, false, "0.4.1");
            assert_eq!(unknown.status, locale.settings().update_unknown);
            assert_eq!(unknown.visible_buttons(), 0);
            assert!(!view(locale, Surface::Hidden, &Phase::Idle, false, "0.4.1").visible);
        }
    }

    #[test]
    fn the_invitation_replaces_the_toggle_and_keeps_manual_checks() {
        for locale in LOCALES {
            let vm = view(locale, Surface::Invitation, &Phase::Idle, false, "0.4.1");
            assert!(vm.invitation_visible && !vm.auto_visible);
            assert!(vm.check_visible);
            let normal = view(locale, checks(), &Phase::Idle, false, "0.4.1");
            assert!(!normal.invitation_visible && normal.auto_visible);
        }
    }

    #[test]
    fn a_revoked_installed_version_has_its_own_warning_line() {
        let revoked = Phase::Available(OfferInfo {
            version: "0.5.1".into(),
            current_revoked: true,
        });
        for locale in LOCALES {
            let vm = view(locale, checks(), &revoked, true, "0.4.1");
            assert_eq!(vm.warning, texts(locale).recommended, "{locale:?}");
            // The status keeps the version line; the warning is not a clause of it.
            assert!(!vm.status.contains(texts(locale).recommended), "{locale:?}");
            assert!(vm.status_accent && vm.primary_visible);
            // Nothing else ever carries a warning.
            let normal = view(locale, checks(), &Phase::Available(offer()), true, "0.4.1");
            assert!(normal.warning.is_empty());
            for phase in all_phases() {
                if !matches!(phase, Phase::Available(_)) {
                    assert!(
                        view(locale, checks(), &phase, true, "0.4.1")
                            .warning
                            .is_empty()
                    );
                }
            }
        }
    }

    #[test]
    fn foreign_leftovers_have_their_own_message_in_every_language() {
        let phase = Phase::Failed {
            stage: Stage::Install,
            failure: Failure::ForeignLeftovers,
        };
        for locale in LOCALES {
            let own = texts(locale);
            let shown = view(locale, checks(), &phase, true, "0.4.1");
            assert_eq!(shown.status, own.foreign_leftovers);
            assert!(shown.status.contains("_aum-update"), "{locale:?}");
            assert_ne!(shown.status, own.install_reverted);
            assert_ne!(shown.status, own.install_unconfirmed);
            assert!(shown.primary_visible, "retry is offered");
        }
    }

    #[test]
    fn an_install_failure_claims_an_unchanged_version_only_when_that_is_confirmed() {
        let failed = |failure| Phase::Failed {
            stage: Stage::Install,
            failure,
        };
        for locale in LOCALES {
            let own = texts(locale);
            let reverted = view(locale, checks(), &failed(Failure::Reverted), true, "0.4.1");
            assert_eq!(reverted.status, own.install_reverted);
            let unconfirmed = view(
                locale,
                checks(),
                &failed(Failure::Unconfirmed),
                true,
                "0.4.1",
            );
            assert_eq!(unconfirmed.status, own.install_unconfirmed);
            assert_ne!(reverted.status, unconfirmed.status);
            // Both offer a retry; no other failure says the version is unchanged.
            assert!(reverted.primary_visible && unconfirmed.primary_visible);
            for failure in [Failure::Blocked, Failure::NotReady, Failure::Integrity] {
                let status = view(locale, checks(), &failed(failure), true, "0.4.1").status;
                assert_ne!(status, own.install_reverted);
            }
        }
        // The English texts say exactly what is known.
        assert!(texts(Locale::En).install_reverted.contains("restored"));
        assert!(!texts(Locale::En).install_unconfirmed.contains("unchanged"));
    }
}
