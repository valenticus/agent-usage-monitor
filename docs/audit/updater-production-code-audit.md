# Другий прохід: якість production-коду updater (snapshot 58b35d7)

Аудит read-only: файли не змінював, збірку не запускав. Читав `engine.rs` (рядки 1–1015), `macos_handoff.rs` (production-частину цілком), потрібні ділянки `macos_runtime.rs` і `adapter.rs`, wiring updater у `main.rs` (5372–5930), `update_channel.rs`, `update_service.rs`, `update_orchestration.rs`. Номери рядків наведені за snapshot.

**Про skills.**
- Я прочитав текст плагіна `code-review`. Це багатоагентний запуск, який коментує PR, тому я його не запускав.
- Тексти `simplify` і `security-review` на диску не знайшов. `simplify` ще й застосовує правки, тож запуск суперечить режиму read-only.
- Критерії я застосував вручну. Від `code-review` це лише знахідки, перевірені читанням коду. Від `simplify` це повторне використання, простота, ефективність і «altitude». Від `security-review` це лише конкретний сценарій, без загальних побоювань.
- Усе, що я не зміг підтвердити читанням, винесене окремо в розділ про механізми, які потребують рішення.

**Межі.** Лічильники викликів нижче я вивів з графа викликів, а не виміряв. macOS-код не запускав. Про кількість «зайвих рядків» кажу діапазонами й позначаю, що це оцінка.

## Головний висновок

Код не роздутий дрібними копіями. Складність зосереджена в двох місцях, які без Codex і фізичного macOS QA чіпати не можна. Справжніх «безкоштовних» спрощень небагато: ≈400–550 рядків, і вони розкидані.

Знайшовся один підтверджений дефект продуктивності, який з'явиться в момент увімкнення прапора. Ще один — повторювана валідація при recovery на macOS. Решта — поліпшення без впливу на користувача.

---

## Дефекти (підтверджені читанням)

### D1. Кожну хвилину ця перевірка пише у файлову систему і парсить налаштування (medium, виправити до релізу)

**Файли:** [main.rs:5906-5926](rust/agent-monitor-ui/src/main.rs#L5906), [main.rs:5772-5784](rust/agent-monitor-ui/src/main.rs#L5772), [update_service.rs:850-858](rust/agent-monitor-ui/src/update_service.rs#L850), [update_channel.rs:272-289](rust/agent-monitor-ui/src/update_channel.rs#L272), [update_channel.rs:451-472](rust/agent-monitor-ui/src/update_channel.rs#L451).

**Що відбувається.** Таймер викликає `tick` щороку 60 секунд:

```rust
timer.start(slint::TimerMode::Repeated, Duration::from_secs(60), tick);
// tick: if consent_enabled && !busy { spawn_update_worker(.. run_check(Automatic)) }
```

Далі `CoreEngine::check` **першим кроком** викликає `self.source.conditions()`. Лише після цього `issue_automatic` перевіряє, чи пройшло 24 години:

```rust
let conditions = self.source.conditions();      // update_service.rs:851
... CheckPermit::issue_automatic(&conditions, &self.ledger, ..)  // тут NotDue
```

Замикання `conditions()` робить таке:
- викликає `update_channel::detect()`, що читає реєстр (Windows), `canonicalize`, `try_exists` і маркер Portable;
- викликає `dir_writable` у теці встановлення, який **створює й видаляє файл** `.aum-write-probe-<pid>`;
- викликає `storage_health`, який читає й парсить settings JSON та робить ще один `dir_writable` у теці налаштувань.

**Наслідок.** З автоперевіркою за замовчуванням (рішення D4: нові профілі мають її ввімкненою) це 1 440 разів на добу:
- 2 створення й видалення файлу;
- новий потік ОС;
- читання й парсинг JSON.

Лише після цього engine відповідає «ще рано». Записи в теку exe помічають антивіруси й EDR. У теці OneDrive кожен запис стає подією синхронізації. QA Portable уже перевіряв шлях `onedrive`. Якщо процес впаде між create і remove, у теці залишиться сміттєвий файл.

**Рішення.** Спершу перевірити «чи настав час» по ledger (дешево, в пам'яті або одне читання). Умови збирати лише для перевірки, яка справді мусить бути виконана. Альтернатива: кешувати `Conditions` на кілька хвилин.

**Скорочення коду:** 0. **Ризик:** низький. **Трудомісткість:** ≈20 рядків і один тест.

### D2. Recovery на macOS перевіряє одне й те саме топологію 8–11 разів за один restore (medium; B)

**Файли:** [macos_runtime.rs:5584-5640](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L5584) (`authorize_recovery_operation`), [5367-5582](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L5367) (`validate_swap_slots`), [6313-6340](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L6313), [6371-6395](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L6371), [6669-6680](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L6669).

**Що відбувається.** Кожен виклик `authorize_recovery_operation` проходить цей ланцюг:
1. Читає `read_recovery_identity` і `read_recovery_swap_state`.
2. Викликає `validate_recorded_bundle_pair`, а це `validate_swap_slots` (≈215 рядків).
3. Викликає `derive_running_helper_slot` (5036), який **ще раз** викликає `validate_swap_slots` (5049).
4. Захоплює helper-и й перевіряє підписи коду.

Поверх цього кожен метод `ChannelOps` після `authorize` повторює явний блок:

```rust
self.authorize_recovery_operation(journal, RecoveryOperation::Inspect)?;   // 6670
let persisted = read_recovery_identity(&self.work, journal)?;             // 6672
validate_recorded_bundle_pair(&self.work, journal, ..., &persisted)?;      // 6674  (знову)
```

Один шлях `restore_backup` виглядає так:
- `authorize(Restore)` дає 2 валідації.
- `matches_backup` дає 2 від authorize плюс 1 явну.
- `backup_loadable` викликає `authorize(Inspect)`, а потім ще раз `matches_backup`, разом 5.
- Явний блок у `restore_backup` додає ще 1.

За моїм підрахунком по коду, це до 11 викликів `validate_swap_slots` за один restore (якщо немає раннього `return`).

Кожна `validate_swap_slots` двічі рахує digest backup-bundle: [рядок 5518](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L5518) і [5547](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L5547), хоча результат 5518 уже збережений у `actual`. Додайте до цього 2–3 перевірки підпису коду. Виходить порядок 20+ повних проходів по бандлу й десятки перевірок підпису під час відкату.

**Наслідок.** Відкат триває секунди замість мілісекунд. Користувач дивиться на «Restarting», а recovery при старті AUM блокує запуск. Цифр часу я не вимірював.

**Рішення.**
- Рахувати digest один раз у `validate_swap_slots` і повторно використовувати `actual`.
- Прибрати явні `read_recovery_identity` і `validate_recorded_bundle_pair` після `authorize`: вони вже всередині.
- `restore_backup` не має викликати `backup_loadable`, який знову викликає `matches_backup`.

Одна повна валідація на операцію лишається. Між різними операціями вона виправдана, бо файлова система могла змінитися.

**Скорочення:** ≈60–90 рядків. **Ризик:** середній, бо це ядро безпеки recovery; потрібен прогін macOS CI. **Трудомісткість:** ≈0,5 дня.

---

## Простота і дублювання (безпечні, behaviour-preserving)

### S1. Трейт `HandoffEngine` з єдиним реалізатором (B)

**Файли:** [update_orchestration.rs:9-41](rust/agent-monitor-ui/src/update_orchestration.rs#L9), [engine.rs:465-489](rust/agent-monitor-ui/src/update_helper/engine.rs#L465), [adapter.rs:490](rust/agent-monitor-ui/src/update_helper/adapter.rs#L490).

```rust
pub trait HandoffEngine { type Outcome; type Error;
    fn prepare(..); fn prepared_outcome(&self) -> Self::Outcome; fn hand_over(..); }
pub fn prepare_and_hand_over<E: HandoffEngine>(engine: &mut E) -> Result<..> {
    let outcome = engine.prepare().map_err(HandoffError::Prepare)?;
    if outcome != engine.prepared_outcome() { return Err(UnexpectedOutcome(outcome)); }
    engine.hand_over().map_err(HandoffError::Handoff) }
```

- Реалізатор один, `Engine`. `prepared_outcome()` повертає константу `Outcome::Nothing`.
- Адаптер відкидає варіанти помилки: `engine.prepare_and_hand_over().map_err(|_| ())`.
- ≈100 рядків із 146 у файлі — тести з `FakeEngine` для трирядкової функції.
- **Рішення:** inherent-метод `Engine::prepare_and_hand_over` (≈6 рядків), `HandoffError` лишити лише якщо його варіанти справді розрізняють. Один тест замість п'яти.
- **Скорочення:** ≈−110 рядків. **Ризик:** дуже низький.

### S2. Дев'ять циклів «прочитай файл потоком і хешуй» та сім `hex`/`sha256_hex` (B)

**Місця:** `fsx.rs:814,914`, `macos_handoff.rs:363`, `macos_runtime.rs:3549,3649,4961,6929`, `core/package.rs:103,225`. `hex`-подібні функції в `portable_zip.rs:405`, `fsx.rs:97,101`, `macos_runtime.rs:6787`, `macos_release.rs:259`, `store.rs:206`, `trust.rs:123`, `testkit.rs:29`.

- Одна `hash_reader(&mut impl Read) -> ([u8;32], u64)` і одна `hex()` у core покривають усі випадки.
- Потрібен контроль різниці: цикл у `copy_verified_dmg` хешує й пише одночасно, його залишити окремим.
- **Скорочення:** ≈−80…−120 рядків. **Ризик:** низький.

### S3. DMG хешується тричі поспіль (B, дрібниця)

**Файли:** [macos_runtime.rs:1493-1502](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L1493), [3584-3594](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L3584), [3607-3635](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L3607).

Послідовність: хеш під час копіювання → `hdiutil verify` → `verify_staged_dmg` (повний хеш) → `recheck_private_dmg` (повний хеш, між ними лише створення теки й запис у ledger). `recheck_private_dmg` перевіряє ще й inode, mtime та власника, тож `verify_staged_dmg` перекривається ним повністю.

- **Рішення:** прибрати `verify_staged_dmg` (−12 рядків і один повний прохід по DMG).
- **Додатково, опційно:** `hdiutil verify` перевіряє внутрішню цілісність образу, але SHA-256 усього файлу вже збігається з підписаним, а `attach` сам відмовить на зіпсованому образі. Прибрання скоротить один підпроцес і його 120-секундний шлях таймауту. Це чутливо; вирішувати має автор macOS-частини.
- **Ризик:** низький (перше), низько-середній (друге).

### S4. Windows: дві фабрики адаптера і дублі замикань (B)

**Файли:** [update_helper/mod.rs:76-93](rust/agent-monitor-ui/src/update_helper/mod.rs#L76), [main.rs:5816-5849](rust/agent-monitor-ui/src/main.rs#L5816).

- `windows_portable_adapter` і `windows_installer_adapter` тіло-в-тіло однакові, різниться лише `production_env`.
- Замикання «запит на вихід через `slint::invoke_from_event_loop`» скопійоване в `main.rs` двічі.
- Структура `WindowsInstallerAdapter` обслуговує і Portable; з назви цього не видно.
- **Рішення:** одна `windows_adapter(channel, exit_app, carry_bridge)` і одне замикання. Перейменування можна зробити окремо.
- **Скорочення:** ≈−25 рядків. **Ризик:** низький.

### S5. Дрібні залишки в `engine.rs` (B)

- **Невикористаний варіант.** `Outcome::Installed` ([engine.rs:644](rust/agent-monitor-ui/src/update_helper/engine.rs#L644)) ніде не конструюється (grep порожній). Коментар «awaits the health report (F9.4b)» застарілий.
- **Мертва змінна.** `Err(error) => { ...; let _ = error; ...}` у `prepare` ([engine.rs:736](rust/agent-monitor-ui/src/update_helper/engine.rs#L736)).
- **Дубль.** `report_health_to_owner` (592-610) повторює 12 рядків побудови й запису `HealthReport` з `report_health_result_in` (552-558). Виносимо `record_health(area, journal, version)`.
- **Дубль-гілка.** У `report_health_result_in` обидві гілки `if area.single_gate() { .. } else { .. }` закінчуються `drop(gate); return Ok(Finalized)` (566-575). Можна згорнути.
- **Порожній маркер.** `pub trait RuntimeLock {}` лише тримає guard. `Box<dyn Any>` або generic дали б те саме без нової сутності.
- **Зайвий обгортковий шар.** `Engine::app_present`, `installed_version`, `remove_own_backup` — чисті делегації в `ops`.
- **Скорочення:** ≈−40 рядків. **Ризик:** дуже низький.

### S6. Test seams у production-типах (B/C)

- `Faults` (з `crash_at`, `disk_full_after_chunks`, `unreadable_file` і `#[cfg(windows)] chunks`) — production-тип. Його передає в кожен метод `ChannelOps` через `&mut Faults` і в `AdapterEnv.faults`.
- Часових абстракцій три: `Clock` у core, `Host::{now_unix, sleep}` (≈16 реалізацій `now_unix`) і `WaitClock` у `adapter.rs:359`. `MacHost::now_unix` ([macos_handoff.rs:637](rust/agent-monitor-ui/src/update_helper/macos_handoff.rs#L637)) копіює `engine::unix_now`.
- `ProcessSpawner` має `#[cfg(test)] test_prefix`; `io_text(error)` — обгортка над `error.to_string()` (чотири виклики).
- Дублі типів: два `FileIdentity {device, inode}` ([macos_recovery.rs:423](rust/agent-monitor-ui/src/update_helper/macos_recovery.rs#L423) і [macos_runtime.rs:1884](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L1884)) з перейменуванням-імпортом; `HelperPin` перекривається з `VerifiedHelperFacts`.
- **Скорочення:** ≈−60…−100 рядків. **Ризик:** низько-середній, бо зачіпає тести. Краще робити, коли Codex закінчить.

### S7. Backup-digest зберігається двічі й потім звіряється (B/C)

**Файли:** [macos_runtime.rs:5148-5186](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L5148) і [5461-5553](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L5461).

- Один і той самий факт (digest резервної копії) лежить у `backup.sha256` і в `swap-state.json.backup_digest`.
- ≈60 рядків `validate_swap_slots` лише зводять їх докупи, включно з чотиригілковим `match` для «частково очищеного» стану.
- Формат ніде не випущений, тому міграції немає. Лишити одне джерело: `swap-state.json` уже має fingerprint.
- **Скорочення:** ≈−70 рядків production і частина тестів. **Ризик:** середній (формат recovery). Робити після S/D2 в одному проході.

---

## Механізми, які потребують рішення (не вважаю виправданими автоматично)

Це найбільші кандидати. Я не можу довести, що вони зайві без macOS і без пояснення автора, тож це питання, а не вирок.

### Q1. Поелементний ledger шматків бандла (≈1 600 рядків production; кандидат у C)

**Місце:** [macos_runtime.rs:1857-3450](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L1857). Основні типи й функції:
- `Ledger`, `Variant { tree: Vec<TreeNode> }`, `snapshot_tree`.
- `remove_recorded_entry` (≈200 рядків), `recorded_children_are_safe`, `remove_recorded_children`.
- `artifacts.ledger` до 4 МіБ і 200 000 вузлів.

**Що він захищає.** Видалення лише того, що транзакція створила, за (device, inode) кожного елемента.

**Чому не завершую оцінку на користь автора.**
- Тека транзакції має режим 0700, її створила сама AUM. Сторонній об'єкт усередині знищити не страшно.
- Реально небезпечне одне: видалення за іменем **після swap**. Тоді ім'я `Agent Usage Monitor.app` у теці транзакції вказує на інший об'єкт, і неправильний висновок про стан swap міг би зачепити живий застосунок. Для цього досить пінити **корінь** кожного іменованого об'єкта (їх 3–4: old, staged, backup, restore).
- Модель вже є: `Variant.root_owned` («descendants are confined to this pinned root and may be cleared») застосована лише до restore. Узагальнення її на всі корені робить `tree: Vec<TreeNode>` і поелементні перевірки зайвими.

**Питання до автора:** який конкретний сценарій атаки або збою покриває поелементний запис, але не покриває «пінований корінь + `unlinkat` з `O_NOFOLLOW` + перевірка `st_dev`»?

- **Потенціал, якщо відповіді немає:** ≈−400…−700 рядків production і відповідна частина тестів.
- **Ризик:** високий, чутлива до безпеки macOS-частина без фізичного QA. Тому C.

### Q2. Огородження осиротілих `ditto` (≈430–500 рядків; кандидат у C)

**Місце:** [macos_runtime.rs:3680-4115](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L3680): `fence_orphan_copiers` (50), `scan_registered_root_processes` (126, сканує відкриті vnode усіх процесів користувача), `process_group_members` (89), `terminate_child_group` (84), `OrphanCopier`, плюс `run_ditto_child_with_fault` (73, `cfg(test)`).

- Він потрібен, бо `ditto` — зовнішній процес, який може пережити таймаут і писати в теку, яку ми чистимо.
- Простіший варіант: після `SIGKILL` групи робити `waitpid`. Якщо процес не помер (завис у I/O), поводитися як із відкладеним cleanup: механізм `cleanup_deferred` уже є. Тоді сканування процесів не потрібне.
- Заміна `ditto` на `copyfile(3)` у процесі прибрала б усю підсистему, але я не можу перевірити, чи вона так само зберігає quarantine, ACL і xattr. Тому це лише гіпотеза.
- **Потенціал:** ≈−300 рядків production при простому варіанті. **Ризик:** середній-високий. Рішення за macOS-QA.

### Q3. Два протоколи блокувань у shared engine (C, не чіпати зараз)

- `single_gate()` розгалужує логіку у 8 місцях ([engine.rs:290,310,534,541,566,673,945](rust/agent-monitor-ui/src/update_helper/engine.rs#L290) і [lock.rs:249](rust/agent-monitor-ui/src/update_helper/lock.rs#L249)). Для цього є чотири додаткові методи трейта: `single_gate`, `helper_alive_under`, `cleanup_terminal`, `cleanup_terminal_after_release`, плюс три шляхи cleanup одного й того самого стану.
- Windows тримає короткий gate і довгий `helper.lock`, macOS — єдиний gate на весь час життя helper-а. Уніфікація змінила б поведінку Windows, що проєктні правила забороняють без причини. Просто не додавати третій варіант.

---

## Що я перевірив і вважаю виправданим

- **Типізована власність** `OwnedGate`/`Session`/`GateRef` ≈110 рядків. Вона дає перевірку на етапі компіляції, що журнал пишеться лише під gate. Це компактно.
- **Єдиний `Engine` з трьома `ChannelOps`** (Inno, Portable, macOS): дублювання між платформами я не знайшов.
- **Ідентичність процесу з часом старту** й перевірка «виходу застосунку» в `MacHost`: PID без часу старту не вистачає через повторне використання PID.
- **`look_at` з до п'яти повторів:** повторює лише невдалі огляди, а не успішні.
- **Власний ZIP-reader:** він приймає одну форму архіву; заміна на `zip` повернула б ті самі перевірки зверху.
- **Тести macOS:** серед 145 тестів `macos_runtime.rs` я не знайшов дублів за іменами чи сценаріями. Названі сценарії різні. Складність тестів лише у великих фікстурах і 11 локальних тестових двійниках.

## Підсумок за пріоритетами

| Клас | Знахідки | Скорочення (оцінка) | Ризик |
|---|---|---|---|
| **A. До релізу** | D1 (щохвилинні проби) | 0 рядків | низький |
| **B. Безпечне спрощення** | D2, S1, S2, S3, S4, S5, S7 | ≈−400…−550 рядків | низький/середній |
| **C. Відкласти** | Q1, Q2, Q3, S6 | Q1 ≈−400…−700, Q2 ≈−300, S6 ≈−60…−100 | високий |

**Рекомендований порядок.**
1. Виправити D1 до увімкнення `APP_UPDATES_ENABLED`.
2. Одним коротким проходом зробити S1, S2, S4, S5, S3 (перша половина). Це ≈−300 рядків і нульовий ризик для поведінки.
3. D2 і S7 віддати автору macOS-частини в одному комітті, з прогоном macOS CI.
4. Q1 і Q2 винести окремим питанням до автора. Без нього вони залишаються гіпотезами.

Моїм висновком є таке: складність updater відповідає глибині захисту, яку було обрано, і лише частково вимагається реальною загрозою. Скорочення коду тут ≈2% від production. Реальний виграш дають D1 і D2, бо вони стосуються поведінки, а не кількості рядків.