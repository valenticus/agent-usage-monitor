# State: refactor/test-suite-cleanup

Оновлено: 2026-12-27.

## Мета

Етапи T1 (`REMOVE`, `risk: none`), T2 (`REMOVE`, `risk: low`), T3 (`MERGE`) і T4 (`SIMPLIFY`) аудиту тестів. Реліз v0.6.3 відкладено. Реліз і merge не входять.

## Git state

- Гілка від `7b8bdb6` (`feat/v0.6.3-optimization`, запушено, CI 52122099991 4/4 PASS).
- `HEAD before handoff commit: 7b8bdb6`. T1 закомічено й запушено; окремий коміт прибирає зайвий імпорт.
- **T1 прийнято:** `7dd38b3`, CI 52132526064 4/4 PASS, незалежний аудит PASS (повідомив власник 2026-12-27).
- **T2 прийнято:** `52d28dd`, незалежний аудит PASS (повідомив власник 2026-12-27). CI 52141124069 4/4 PASS з другої спроби: у першій hosted runner не взяв job `macos-arm64` (інфраструктура).
- **T3 прийнято:** `1c36f8b`, незалежний аудит PASS (повідомив власник 2026-12-27). CI 52149004005 4/4 PASS з другої спроби (знову не виділений runner для `macos-arm64`); об'єднані macOS-тести виконались на Intel та ARM64.
- **T4 і весь цикл T1–T4 прийнято:** `60ef9e1`, незалежний аудит PASS (повідомив власник 2026-12-27). CI [52156006719](https://github.com/valenticus/agent-usage-monitor/actions/runs/52156006719) 4/4 PASS з першої спроби; на обох macOS-цілях core 310, UI 353 (+1 ignored).
- Інтеграція за вказівкою власника: fast-forward `feat/v0.6.3-optimization` (`7b8bdb6`) до коміту з цим записом. Коміт змінює лише цей документ, тож код збігається з перевіреним `60ef9e1`. Гілка `refactor/test-suite-cleanup` залишається.
- Push гілок `refactor/**` не запускає `rust.yml`, тому CI запускається вручну (`workflow_dispatch`).
- `docs/state/feat-v0.6.3-optimization.md` має незакомічені результати DMG-прогону. Він належить feat-гілці: тут його не комітити. Копія: `C:\project\aum-profile-exp\test-cleanup\feat-state-uncommitted.md`.

## T1 (прийнято)

Видалено 48 тестових функцій, production-код не змінено (code LOC 31 553 до і після).

| | До | Після |
|---|---|---|
| Rust tests, raw LOC | 30 307 | 29 342 |
| Rust tests, code LOC | 27 370 | 26 524 |
| `#[test]` функцій (усі платформи) | 953 | 905 |
| `--list` на Windows | 752 | 717 |

### Видалене та чим перекрите

Шляхи відносно `rust/agent-monitor-core/src` (core) або `rust/agent-monitor-ui/src` (ui).

| Файл: видалені тести | Перекриття |
|---|---|
| core `bin/release_signer.rs`: `loads_valid_private_32_byte_key`, `rejects_group_or_other_permissions`, `rejects_short_and_oversized_key_files` | `age_files_need_no_unix_mode_or_owner_but_raw_seeds_still_do`, `raw_seeds_stay_usable_where_allowed_and_wrong_sizes_are_still_refused` |
| там само: `rejects_symbolic_link`, `rejects_fifo_without_blocking` | `age_files_are_still_opened_safely` (той самий `open_key_file`) |
| там само: `the_key_id_of_a_migrated_seed_is_unchanged` | рівність verifying key у тестах міграції |
| там само: `a_wrong_passphrase_is_refused`, `a_damaged_file_is_refused_for_every_single_byte_change`, `a_truncated_file_is_refused` | `seed_age`: `wrong_passphrase_is_refused`, `every_single_byte_change_is_refused`, `truncation_and_trailing_data_are_refused`; `a_raw_seed_cannot_pass_as_age_and_a_failed_age_never_falls_back_to_raw` |
| core `claude_pipe.rs`: `accepts_only_bounded_recent_normalized_snapshots`, `rejects_out_of_range_percentages_and_future_reset_timestamps` | перенесено в `claude_ipc.rs` `parse_ipc_message_accepts_only_bounded_sizes_and_values`; `session_id` — `rejected_frames_are_answered_on_the_socket_only` |
| core `authorization_tests.rs`: 2 | `trust_tests` (`authorized()` проходить через `authorize_artifact`), `missing_or_inconsistent_trust_metadata_fails_closed`, `downgrade_and_equal_versions_are_rejected` |
| core `binding_tests.rs`: 2 | `an_older_verified_status_cannot_be_reused_after_a_newer_one`, `manifest_n_under_status_n_plus_1_is_rejected`, тест strictly_newer |
| core `hardening_tests.rs`: 2 | `a_matching_package_verifies_in_chunks_and_from_a_reader` (додано `!is_failed()`), `a_corrupt_short_long_or_wrongly_hashed_package_is_rejected` |
| core `package.rs`: `manifest_signature_must_bind_to_the_exact_status_statement` | `a_manifest_must_name_exactly_the_statement_it_is_checked_with` |
| core `channel.rs`: `macos_dmg_channels_are_per_architecture` | тест production_policy (обидві архітектури) |
| core `recovery.rs`: `recovery_is_deterministic` | тавтологія |
| ui `main.rs`: `every_update_state_fits_every_tab_without_scrolling`, `five_tab_pages_fit_a_vertical_window_without_scroll_or_clipping` | `update_states_keep_every_element_inside_the_window`, куди перенесено перевірки viewport, footer, status slot, gap, max висот; `settings_window_height` — у `settings_window_stays_inside_every_work_area` |
| ui `main.rs`: `native_second_fit_…`, `native_fit_resolves_748_…`, `auto_sized_settings_…`, `language_or_content_growth_…` | `settings_window_stays_inside_every_work_area`, `moving_settings_between_monitors_…`, `only_a_native_user_size_loop_…`, тести `native_first_show_remeasure_allowed` |
| ui `main.rs`: `macos_preference_pins_or_follows_the_native_appearance` | `legacy_theme_values_migrate_to_the_two_macos_appearances` (додано 2 кортежі) |
| ui `flyout.rs`: 5 | `native_styles_are_fixed_by_independent_window_role` (додано 2 рядки), `no_activate_is_decided_from_the_live_style` (додано межу бюджету), hover_action |
| ui `update_channel.rs`: 4 | `homebrew_caskroom_evidence_is_decisive_even_with_a_dmg_marker`, `contradictory_or_damaged_markers_never_prove_a_dmg_install`, `macos_dmg_marker_is_not_independent_install_provenance` |
| ui `settings.rs`: `a_v041_reader_sees_a_consistent_file_in_every_state` | тести нормалізації, unset і round-trip |
| ui `autostart.rs`: 2 | `registration_errors_report_the_actual_state_or_fail` (додано 3 перевірки `calls`), `packaged.rs` `test_processes_are_confirmed_unpackaged` |
| ui `macos_appearance.rs`: 2 | `a_differing_pixel_anywhere_is_rejected`; другий перевіряв метод AppKit, який AUM не використовує |
| ui `tray.rs`: `progress_geometry_fills_from_bottom_toward_top` | `synthetic_quota_cases_render_expected_pixel_counts` |
| ui `update_service.rs`: `an_installer_failure_is_reported_with_its_stage` | `p2_restarting_is_left_for_the_confirmed_state_…` |
| ui `notifications.rs`: `delayed_native_callback_…` | `accepted_state_commits_before_reservation_release_and_cancel_releases` |
| ui `transport_macos.rs`: `the_watchdog_kills_the_child_when_the_flag_is_set` | два cancel-тести через `Fetcher` |
| ui `installer_migration.rs`: `portable_copy_never_consumes_…` | `migration_is_off_by_default_and_applies_only_matching_pending_evidence` |
| ui `update_helper/windows_handoff.rs`: `proof_h5_…` | тавтологія (викликав власне замикання) |
| ui `update_helper/win_fs.rs`: `rename_no_replace_refuses_existing_destination` | `renames_work_beyond_max_path_and_keep_their_checks` |

Також у `ui/macos_hover.rs` видалено test-only `timer_deadline`/`timer_is_due` і 12 їхніх викликів; значення таймерів перевіряє `timer_delay`.

### Залишено, хоча звіт пропонував видалити (унікальне покриття)

`post_show_fit_uses_the_monitor_containing_settings`, `settings_navigation_uses_exactly_five_valid_tabs`, `provider_switches_round_trip_independently_through_settings_storage`, `notification_sound_follows_the_system_sound_setting`, `selected_language_resolves_to_one_of_the_supported_locales`, `menu_is_topmost_only_while_open`.

### Скорочена матриця UI-тестів (уточнення аудиту T1)

Звірено з кодом `update_states_keep_every_element_inside_the_window`; попереднє формулювання тут було надто широким.

| Перевірка | Покриття після T1 |
|---|---|
| нульовий scroll extent, viewport, footer, status slot, gap | усі 20 станів × 4 мови × 3 дистрибутиви, усі 5 вкладок, тема за замовчуванням |
| елементи в межах вікна, вкладка Updates | усі 20 станів × 4 мови × 3 дистрибутиви, тема за замовчуванням |
| елементи в межах вікна, інші 4 вкладки | лише `Idle`, `Invitation`, `Long` |
| три теми, усі 5 вкладок | лише `GitHubInstaller`: `Invitation`, `Downloading`, `FailedInstall` |

Видалений `five_tab_…` перевіряв елементи на всіх 5 вкладках для всіх станів і трьох тем (`GitHubInstaller`). `apply-theme-palette` змінює тільки кольори.

## T2

Видалено: 1 ignored-тест і 1 macOS-тест, 4 файли, які ніщо не запускало, та крихкі або дубльовані перевірки всередині тестів, що залишились. Production-код і `AgentUsageMonitor.iss` не змінені.

| | До (`7dd38b3`) | Після |
|---|---|---|
| Rust tests, raw / code LOC | 29 342 / 26 524 | 29 180 / 26 375 |
| Скрипти тестів і QA, raw / code LOC | 4 424 / 3 850 | 4 261 / 3 712 |
| Увесь репозиторій у підрахунку, raw | 79 421 | 79 096 |
| `#[test]` функцій (усі платформи) | 905 | 903 |
| `--list` на Windows | 717 | 716 |

| Видалено | Чому безпечно / що втрачено |
|---|---|
| `packaging/windows/tests/portable-zip-oracles/` (3 файли), ignored `write_differential_corpus` | разове порівняння F9.5c, не в CI; фікстури, мутанти та PS 5.1/pwsh 7 тест залишаються. `docs/f9-5c-zip-reader.md` оновлено |
| `packaging/macos/qa-synthetic-notifications.sh` | ніщо його не викликає. `cleanup-notification-qa.sh` і далі прибирає його старий профіль |
| `slint_font_fallback_reaches_the_system_font_not_helvetica`, dev-dep `fontique` (і рядок у `Cargo.lock`) | не викликав коду AUM. **Втрачено:** автоматичного сигналу, якщо оновлення Slint/fontique змінить системний шрифт macOS, більше немає; перевіряти очима |
| `installer_migration.rs`: assert'и на розміри, стиль і геометрію wizard/uninstall-вікна, тексти `docs/smart-installer-phase-b.md`, точні пробіли; евристика слова «setup» | косметика. `DisableWelcomePage` перевіряє `Test-SilentUpdate.ps1`; `ShowLanguageDialog`, відсутність `[Run]`, прихований radio ліцензії — інші тести |
| `main.rs`: assert'и `primary: true` і default `updates-ui-visible` | стиль; default перевіряє `hidden_update_block_takes_no_space_in_about` |

### Залишено, хоча звіт пропонував видалити

- 15 `.iss`-тестів не замінено на 30-рядковий інваріант. Обґрунтування звіту неточне: `Test-SilentUpdate.ps1` перевіряє лише тихий режим, `uninstall-guard` не в CI. Ліцензію, повтор після помилки, перезавантаження, згоду на видалення даних і Run-значення в CI захищають тільки ці тести.
- `portable_migration_is_independent_of_an_installed_copies_done_marker`: єдина перевірка порядку Portable-гілки та маркера.
- `bar_text_and_tray_colours_share_one_hue_per_state`, `every_close_path_leaves_the_topmost_band`: крихкі, але поведінкової заміни немає.
- gate-рядки Slint і wiring `set_updates_ui_visible` у `app_updates_run_only_…`: зокрема `!root.store-build`.
- AboutPreview-тести, `theme_kind_*`, кеш `provider_icons`, `store_cannot_offer_a_github_update`: запускаються в CI, перевіряють власний код, іншого покриття немає.

### Перевірки T2 (локально, Windows, Rust 1.101.0)

- fmt і `git diff --check`: PASS
- clippy `-D warnings` (workspace та `offline-signer`) на Windows і двох Apple-цілях; `macos-qa` на Apple: PASS
- `cargo test --workspace --locked`: core 326, UI 366 (+2 ignored), інші 22; release: PASS
- `cargo test -p agent-usage-monitor-core --features offline-signer`: PASS
- Тести macOS локально не запускались; їх перевіряє CI.
- Логи: `C:\project\aum-profile-exp\test-cleanup\t2`.

## T3

Однотипні тести об'єднано в таблиці та цикли з назвою сценарію в повідомленні; повторюваний setup прибрано. Production-код не змінено (code LOC 31 553; частини файлів до тестових модулів збігаються з `52d28dd`), Slint, `.iss` і скрипти не чіпали. Прибрано порожній роздільник differential corpus.

| | До (`52d28dd`) | Після |
|---|---|---|
| Rust tests, raw / code LOC | 29 180 / 26 375 | 28 691 / 25 918 |
| Увесь репозиторій у підрахунку, raw / code | 79 096 / 69 008 | 78 606 / 68 551 |
| `#[test]` функцій (усі платформи) | 903 | 850 |
| `--list` на Windows / core з `offline-signer` | 716 / 387 | 676 / 366 |

Економія менша за оцінку звіту (~1 106 LOC): таблиці з назвами сценаріїв займають місце, а частину пропозицій не виконано.

### Не об'єднано

| Пропозиція | Причина |
|---|---|
| 7 `.iss`-тестів в один | різні інваріанти, перший збій ховав би решту. Об'єднано лише два про момент запису маркера; setup `PrepareToInstall` винесено в `prepare_to_install()` |
| 4 macOS feedback-тести в один | перевіряють різні функції; таблицею став лише тест кнопки System Settings |
| `compact_settings_fit_every_language` у no-scroll тест | різні сценарії: нове вікно на мову проти живої зміни мови |
| 2 work-area тести, `build_overrides_*`, 3 macOS storage-тести | різні фікстури, виграшу немає |
| 3 `accept_status` replay, тести `alerts.rs` | різні поведінки |
| `ScenariosExtra.ps1`, `claude_refresher.rs`, `autostart.rs` | уже параметризовано або сценарії різні |

### Перевірки T3 (локально, Windows, Rust 1.101.0)

- fmt і `git diff --check`: PASS
- clippy `-D warnings` (workspace та `offline-signer`) на Windows і двох Apple-цілях; `macos-qa` на Apple: PASS
- `cargo test --workspace --locked`: core 306, UI 346 (+2 ignored), інші 22; release (UI 344): PASS
- `cargo test -p agent-usage-monitor-core --features offline-signer --locked`: core 330 (+2 ignored), signer 11 (+1 ignored): PASS
- Об'єднані macOS-тести (menu bar, appearance, notifications, flyout, feedback) лише скомпільовані; їх має виконати CI.
- Логи: `C:\project\aum-profile-exp\test-cleanup\t3`.

## T4

Повторювані фікстури замінено невеликими локальними helpers. Production-код не змінено (code LOC 31 553; усі зміни — у тестових модулях і helpers під `cfg(test)`), Slint і `.iss` не чіпали. Набір тестів той самий: 676 на Windows і 366 у core з `offline-signer`; чотири IPC-тести змінили модуль на `claude_pipe::pipe_tests`.

| | До (`1c36f8b`) | Після |
|---|---|---|
| Rust tests, raw / code LOC | 28 691 / 25 918 | 28 339 / 25 552 |
| Скрипти тестів і QA, raw / code LOC | 4 261 / 3 712 | 4 243 / 3 691 |
| Увесь репозиторій у підрахунку, raw / code | 78 606 / 68 551 | 78 237 / 68 164 |
| `#[test]` функцій | 850 | 850 |

Звіт оцінював T4 у ~1 293 LOC (+160–200 з `native-qa`); фактично −369. Оцінка не враховувала розгортання `rustfmt`, а частину пропозицій не виконано.

- **Updater:** `testkit::revoke_p1_for_p2` (7 копій), `Route::body` (9), `secure_fs::dir_link` замість власного в `paths.rs`, `testkit::statement`/`manifest_for` замість локальних builders.
- **Зауваження аудиту T3:** кожен сценарій reauthorization тепер має власний `TrustStore`.
- **Scheduler:** `Scheduler` harness у `claude_refresher.rs` для 7 тестів.
- **Windows helpers:** `win_fs::test_support::{make_junction, set_readonly}` замість копій `mklink`.
- **IPC, macOS discovery:** тести listener в одному модулі зі спільними `snapshot`/`occupy`; `install_extension`, `resolve_codex`, `MockVerifier::new`.
- **`main.rs`:** один список полів палітри замість двох; прибрано QA `eprintln!` і хвіст layout-тесту, що дублював `fitting_manual_size_is_preserved_…` (точну перевірку clamp перенесено туди). Разом з хвостом прибрано перерахунок у фізичні пікселі та `set_size`/`size` roundtrip тестового backend.
- **QA-скрипти:** `assert_synthetic_settings` у `cleanup-notification-qa.sh`; з `native-qa` прибрано 3 мертві функції та невживаний `$Notes`.

### Не спрощено

| Пропозиція | Причина |
|---|---|
| таблиці в `notifications.rs` | зроблено й відкинуто: після `rustfmt` файл став довшим на 9 рядків |
| 2 Run-key `.iss`-тести | спрощення прибрало б перевірки порядку рядків |
| спільний tray/settings opener у `native-qa` | без лабораторного прогону безпеку не підтвердити. Знахідку звіту про `Update-Dir` і `$hwnd` у `Lab.ps1` не виправляли |
| видалити `cleanup-notification-qa.sh` | ручний інструмент; видалення — рішення власника |
| злиття двох тестових модулів `tx.rs`, `write_journal` | виграш кілька рядків |
| дрібні файли (`alerts.rs`, `tray.rs`, `update_service.rs`, `transport_macos.rs`, `update_channel.rs`, `autostart.rs`, `claude_usage.rs`, `macos_appearance.rs`, `macos_notification_qa.rs`) | не виконано: виграш малий або потрібні нові абстракції |

### Перевірки T4 (локально, Windows, Rust 1.101.0)

- fmt і `git diff --check`: PASS
- clippy `-D warnings` (workspace та `offline-signer`) на Windows і двох Apple-цілях; `macos-qa` на Apple: PASS
- `cargo test --workspace --locked`: core 306, UI 346 (+2 ignored), інші 22; release (UI 344): PASS
- `cargo test -p agent-usage-monitor-core --features offline-signer --locked`: core 330 (+2 ignored), signer 11 (+1 ignored): PASS
- `assert_synthetic_settings` перевірено на фікстурах з локальним Python (8/8) і `bash -n`; сам cleanup не запускали. `.ps1` лише парсились.
- macOS-тести (discovery) лише скомпільовані; їх має виконати CI.
- Логи: `C:\project\aum-profile-exp\test-cleanup\t4`.

### Обмеження перевірки змінених QA-скриптів

Повний фізичний QA не запускався: він потребує окремого погодження власника. CI ці три скрипти не виконує, тож зелений CI нічого про них не доводить.

- `packaging/macos/cleanup-notification-qa.sh`: лише `bash -n` і фікстурна перевірка функції `assert_synthetic_settings` (8/8) локальним Python на Windows. Скрипт цілком, на macOS і з macOS-інструментами, не запускався.
- `packaging/windows/tests/native-qa/Lab.ps1` і `ScenariosPortable.ps1`: лише розбір PowerShell-парсером (0 помилок) і пошук посилань на видалені `Note`, `Ui-Dump`, `Wait-Terminal`, `$Notes`. Лабораторні сценарії (інсталятор, portable update, UI) не виконувалися; динамічні виклики парсер не перевіряє.

## Підсумок T1–T4

Від `7b8bdb6`. Production code LOC незмінний: 31 553.

| Етап | Rust tests, code LOC | Увесь репозиторій, raw | `#[test]` | `--list` Windows |
|---|---|---|---|---|
| до | 27 370 | 80 391 | 953 | 752 |
| T1 | 26 524 | 79 421 | 905 | 717 |
| T2 | 26 375 | 79 096 | 903 | 716 |
| T3 | 25 918 | 78 606 | 850 | 676 |
| T4 | 25 552 | 78 237 | 850 | 676 |
| Разом | −1 818 (−6,6%) | −2 154 (−2,7%) | −103 | −76 |

Звіт прогнозував ~4 500 LOC.

## Перевірки T1 (Windows, Rust 1.101.0)

- `cargo fmt --all -- --check`: PASS
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: Windows, x86_64-apple-darwin, aarch64-apple-darwin — PASS
- `cargo test --workspace --locked`: core 326, UI 366 (+3 ignored), інші 22 — PASS
- `cargo test --workspace --locked --release`: PASS
- `git diff --check`: PASS
- З `--features offline-signer`: clippy на трьох цілях і `cargo test -p agent-usage-monitor-core` (core 350, +2 ignored) — PASS
- `cargo clippy -p agent-usage-monitor-ui --features macos-qa` на обох Apple-цілях — PASS

Перший CI (run 52131171331, `4f571a6`) упав на clippy з `offline-signer`: після видалення тестів у `release_signer.rs` лишився імпорт `SeedFileError`. Локальні перевірки цієї feature не вмикали, тому цифри «326/366/22» вище не включають тести `release_signer` і `seed_age`. Імпорт прибрано другим комітом.

Логи: `C:\project\aum-profile-exp\test-cleanup`.

## Обмеження

- Тести macOS і unix-only не запускались (локально лише compile/clippy), зокрема перенесений `rejects_metadata_for_another_owner_without_chown`. Їх перевіряє CI.
- Python-тести та скрипти пакування не запускались: їхні файли не змінювались.

## Наступні дії

- Push інтегрованої `feat/v0.6.3-optimization` — за командою власника.
- Повний фізичний QA змінених скриптів — лише з погодженням власника.
- Merge і реліз — лише за рішенням власника.

## Backlog поза межами гілки: аудит Fastframe (2026-12-27)

До T1–T4 не належить. Read-only аудит `crmne/fastframe` (`7963b93`) проти AUM (`52d28dd`; цитовані місця звірено на `1c36f8b`). Збірок, тестів і замірів не було, оцінки LOC наближені.

**Рішення власника, остаточне: NO-GO** для інтеграції Fastframe та його crates. Причини: життєвий цикл і GUI прив'язані до egui; tray не передає координат і hover; updater не відновлює заміну, перервану посередині; API нестабільний, на crates.io пакетів немає. Нижче — власні зміни AUM, без нових залежностей і без копіювання коду Fastframe. Нічого не реалізовано; кожен пункт починати лише за окремою командою власника.

| ID | Зміна | Статус | Умова старту | Net production LOC |
|---|---|---|---|---|
| FF-1 | Один модуль для реєстру Windows | GO | команда власника | −90…−150 |
| FF-2 | Прибрати трасування автозапуску macOS | GO після підтвердження | діагностика `AUM_AUTOSTART_TRACE` більше не потрібна | −60…−90 |
| FF-3 | Пауза між спробами restore | CONDITIONAL GO | проблему відтворено в ізольованій теці | +10…+20 |
| FF-4 | Враховувати `StartupApproved` | CONDITIONAL GO | перевірено реальну поведінку Windows і Task Manager | +30…+50 |
| FF-5 | Фонове опитування | MEASURE FIRST | замір AUM разом із дочірніми процесами, від 15 хв | 0; пауза опитування +60…+120 |

Технічні обмеження:

- **FF-1:** схожий код є в `notifications.rs`, `autostart.rs`, `update_channel.rs` і `update_helper/windows_installer.rs`. Зберегти різницю між «немає ключа», «немає значення» і «не читається», а також різне трактування пошкоджених значень. Знімки ключів для rollback потребують точних байтів, тому читання лишити на `RegQueryValueExW`: `RegGetValueW` може додати завершальний нуль.
- **FF-2:** `trace_macos_timing` викликається з `autostart.rs` і `settings_ui.rs`. Поведінку login item не змінювати.
- **FF-3:** `rollback_loop` у `update_helper/tx.rs` робить до 3 спроб без паузи, після чого ставить `Broken`. Коротке блокування файлу антивірусом може витратити їх усі; знайдено читанням, не відтворено. Ліміт спроб, журнал і перевірки хешів не послаблювати. `tx.rs` спільний для Windows і macOS.
- **FF-4:** `is_enabled_for` порівнює лише команду в ключі `Run`. `reconcile_autostart` викликає `set_enabled` під час кожного старту, тому старт не повинен стирати вибір користувача в Task Manager. Формат значення не документований. Стосується лише EXE. Простіше робити після FF-1.
- **FF-5:** замір «0 мс CPU за 20 с» коротший за таймери 60 с і опитування кожні 5 хв. Реальні провайдери — лише з окремого дозволу. Пауза опитування може затримати сповіщення про ліміт.
