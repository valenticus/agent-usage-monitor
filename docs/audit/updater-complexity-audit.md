# Аудит коду AUM v0.5.0 (updater), snapshot 58b35d7

Аудит статичний і read-only. Я не запускав cargo, не змінював файлів, не перемикав гілок. Знімок розпакований у scratchpad, поза репозиторієм. Робоче дерево Codex я не чіпав. Єдиний мережевий виклик — `gh pr view 33`.

**Skills.** Доступні лише `code-review`, `simplify` і `security-review`. Окремих skills для Rust, architecture чи performance немає. Я їх не викликав: вони працюють над diff, а `simplify` ще й вносить правки. Аналіз зроблений вручну через git, grep і підрахунки.

**Межі аудиту.**
- Dead code знайдений текстовим скануванням, без компілятора. Це нижня межа, бо `#![allow(dead_code)]` у 9 модулях приховує те, що знайшов би rustc.
- Я не перечитував 27 тис. рядків production-коду. На безпеку й коректність дивився вибірково: обробка handle, таймаути, ліміти пам'яті, залежності. Попередні аудити не повторював.

---

## 1. Метрики (відносно main, 83 коміти за 9 днів)

**Масштаб PR.** Фактично змінено 273 файли, +75 685 і −1 490 рядків, чистий приріст +74 195. GitHub для head 4e40db6 показує +75 711 і −1 490. Різниця в 26 рядків — це нові коміти Codex. Цифру **42 761 я не відтворив** жодним групуванням. Метадані PR правильні, а 42 761 схоже на підсумок усічених списків UI.

| Категорія | Додано рядків |
|---|---|
| Rust: updater-код і тести | ≈55 100 |
| Rust: інтеграція в існуючі файли (main.rs +1 792/−797, settings, slint тощо) | ≈2 500 |
| QA-журнали та докази `docs/qa` (142 файли, ≈50 PNG) | 9 133 |
| Документація (architecture, плани, state, попередній audit) | 4 440 |
| Packaging: QA-скрипти та spike-код | ≈3 790 |
| Cargo.lock, CI, інше | ≈320 |

**Rust за призначенням.**

| Частина | Production | Тести (inline + окремі) |
|---|---|---|
| Спільне ядро (`core/update`) | 6 670 | 5 670 |
| Спільний UI-шар (engine, service, channel, ui) | ≈3 370 | ≈2 940 |
| Windows (installer, portable, zip, winhttp, fsx) | 6 740 | ≈1 900 + ≈3 700 окремих |
| macOS (runtime, handoff, recovery, transport, core macos_*) | **9 396** | **≈10 625** |
| **Разом** | **≈26 200** | **≈28 900** |

Тестів трохи більше, ніж production. На macOS їх ≈1,1 на 1. `macos_runtime.rs` має 14 673 рядки: ≈7 100 production і ≈7 560 тестів в одному файлі.

Дрібні неточності підрахунку:
- Розділ production/тести для `engine.rs` оцінений за розташуванням тестових імпл, а не автоматично.
- Round-числа «тести» включають `integration.rs` (1 385) і `race.rs`.

---

## 2. Знахідки

### A. Обов'язково виправити до релізу

**A1. Застарілі модульні коментарі, що суперечать коду** (low, 15 хв, 0 рядків)
- [update_channel.rs:8](rust/agent-monitor-ui/src/update_channel.rs#L8) каже «nothing calls `detect` yet», хоча [main.rs:5750](rust/agent-monitor-ui/src/main.rs#L5750) викликає його.
- [update_helper/mod.rs:1-6](rust/agent-monitor-ui/src/update_helper/mod.rs#L1) каже «production runner is NotReady, real Setup runner is F9.4b». Але `setup_runner.rs`, `InnoSetupRunner` і `ProductionAuthorizer` уже існують.
- [portable_zip.rs:22](rust/agent-monitor-ui/src/portable_zip.rs#L22) каже «extraction is F9.5d and later».
- Заголовок «Goal and constraints» у `docs/state/feat-v0.5.0-updater.md` каже «no network, no cryptography, no new dependencies». Насправді додані `ed25519-dalek`, `sha2`, `flate2` і WinHTTP.
- **Наслідок:** наступний агент або рев'юер буде діяти за хибним контекстом. Це реальне джерело зайвих зупинок.

**A2. `#![allow(dead_code)]` у 9 модулях потрібно зняти разом з увімкненням `APP_UPDATES_ENABLED`** (medium, 0 рядків, 0,5–1 дня)
- Місця: `update_helper/mod.rs:7`, `portable_ops.rs:28`, `portable_channel.rs:28`, `portable_zip.rs:29`, `update_channel.rs:10`, `update_service.rs:23`, `transport_winhttp.rs:14`, `transport_macos.rs:27`, `macos_handoff.rs:26`.
- Увесь updater ≈26 тис. рядків сьогодні недосяжний, бо `APP_UPDATES_ENABLED = false` ([update_checker.rs:10](rust/agent-monitor-ui/src/update_checker.rs#L10)). Blanket-allow гасить єдиний автоматичний детектор забутого wiring.
- **Дія:** перед вмиканням прапора зняти allow і прогнати CI. Це робота для Codex, не для read-only аудиту.

**A3. Рішення за обсягом: macOS updater у 0.5.0**
- macOS-код (9,4 тис. production і 10,6 тис. тестів) створений здебільшого за 14 грудня (+15 585 рядків churn у `macos_runtime.rs`).
- Фізичний QA на Intel і Apple Silicon не проведений. План F9.6 прямо каже «production activation stays off until security review and runtime QA».
- Я не знайшов у ньому підтверджених дефектів, але й не перевіряв його глибоко. Це питання власника продукту: випускати macOS updater разом із Windows чи окремо. Від рішення залежить, чи блокує macOS-хвіст реліз.

За цей прохід я **не знайшов жодного підтвердженого дефекту** втрати даних, rollback чи витоку ресурсів. Вибіркова перевірка не знайшла проблем:
- Job Object у `setup_runner.rs` закривається в Drop з `KILL_ON_JOB_CLOSE`, Setup має ліміт 10 хв.
- Handle WinHTTP закриваються в Drop.
- ZIP читається з лімітами (архів 64 МБ, exe 32 МБ, перевірка співвідношення розпакування).
- Опитування в helper (50 і 200 мс) відбувається лише під час транзакції.
- Нові залежності мінімальні й уже були в lock-файлі.

### B. Безпечне швидке спрощення до релізу

**B1. Чотири практично однакові trace-логи** (medium, −4 736 рядків і ≈550 КБ, ризик нульовий, 10 хв)
- У `docs/qa/f9-5f/n1-final-package-3/` лежать `k1-current-trace.log` (1 617 рядків), `l1-current-trace.log` (1 600), `n1-current-trace.log` (1 584) і `n1-trace.log` (1 552).
- Я порівняв множини унікальних рядків. Усі рядки l1, n1-current і n1-trace — підмножини k1. Це один і той самий трейс чотири рази. Це підтверджено.
- **Дія:** лишити один, у решти зберегти посилання або хеш (вже є `evidence-sha256.json`).

**B2. Spike-код у `packaging/windows/tests/portable-spikes/`** (low, −838 рядків)
- `zipprobe-main.rs.txt` (572) і `fsx-spikes.rs.txt` (266) — результати S1–S5 записані в `docs/f9-5a-spike-results.md`. Сам код більше нічого не перевіряє.
- Це припущення за назвою й призначенням. Перед видаленням перевірити, що CI на них не посилається.

**B3. Стиснути `docs/state/feat-v0.5.0-updater.md`** (medium, 1 034 → ≈150 рядків, −880)
- Файл став хронікою. Він містить ≈15 розділів вигляду «audit of X: P1…» і «accepted / awaiting acceptance».
- Історія вже є в git і в `docs/f9-updater-architecture.md`. Handoff-файл має містити поточний стан і Next actions.

**B4. Вісім функцій без жодного виклику** (low, ≈−55 рядків)
Ці функції не мають викликів ні в production, ні в тестах:
- `helper_copy_path` ([adapter.rs:530](rust/agent-monitor-ui/src/update_helper/adapter.rs#L530)).
- `hash_text` ([backup.rs:467](rust/agent-monitor-ui/src/update_helper/backup.rs#L467)).
- `gate_lock_path` і `helper_lock_path` ([lock.rs:169-175](rust/agent-monitor-ui/src/update_helper/lock.rs#L169)).
- `remove_handoff_files` ([macos_handoff.rs:689](rust/agent-monitor-ui/src/update_helper/macos_handoff.rs#L689)).
- `commit_authorized` ([macos_runtime.rs:1651](rust/agent-monitor-ui/src/update_helper/macos_runtime.rs#L1651)).
- `journal_channel` ([startup.rs:56](rust/agent-monitor-ui/src/update_helper/startup.rs#L56)).

Вони чекають на F5–F8-wiring, тому видаляти їх зараз не варто. Достатньо звірити після завершення Codex.

Три функції в [update_channel.rs:43-69](rust/agent-monitor-ui/src/update_channel.rs#L43) (`record_management_consent`, `management_consent_applies`, `new_management_install_id`) теж без викликів. Це незавершений macOS-consent wiring, а не dead code.

**B5. Дубльовані тестові двійники** (low–medium, оцінка ≈−500–700 рядків)
- В updater-тестах понад 30 локальних реалізацій `Authorizer`, `Host`, `Relauncher` та `ChannelOps` (`Allow`, `TestHost`, `FakeHost`, `NewApp` та інші) у `engine.rs`, `integration.rs`, `portable_*/tests.rs`, `macos_handoff.rs` і `macos_runtime.rs`. Вони дублюють одне одного.
- Спільний `testkit` є лише в core, а UI-крейт ним не користується.
- Це оцінка за кількістю імпл, а не за точним порівнянням. Робити після завершення Codex, бо файли зараз редагуються.

### C. Відкласти до наступної версії

**C1. `macos_runtime.rs` на 14,7 тис. рядків в одному файлі** (medium)
- 28 вкладених тестових модулів, інтеграційні тести на 5,5 тис. рядків.
- Поділ на модулі (`swap`, `digest`, `ditto`, `recovery`) дасть читабельність, але **не скоротить код**. Ризик високий, поки файл активно змінюється.

**C2. Назва й місце спільного engine** (low)
- Спільний engine лежить у `update_helper/engine.rs`, тобто в Windows-теці. На macOS він підключається через `#[path]` як `shared_update_engine` ([main.rs:65-67](rust/agent-monitor-ui/src/main.rs#L65)).
- Це не баг, але вводить в оману. Перенесення в нейтральний модуль зачепить усі шляхи імпорту.

**C3. Часткове дублювання примітивів ФС і блокувань** (medium, потенціал ≈300–500 рядків, ризик високий)
- Блокування є в двох місцях: `core/update/lockfile.rs` (≈250 production) і `update_helper/lock.rs` (≈330, `LockFileEx`).
- No-follow операції з директоріями теж у двох місцях: `core/secure_fs.rs` (≈550) і `update_helper/fsx.rs` (≈930, NT handle). На macOS є ще окремий fd-код.
- Це **необхідні платформні реалізації**. Спільною може бути лише верхня частина, і зрушення чутливе до безпеки. Я не бачу вигідного скорочення зараз.

**C4. Пропорційність моделі загроз** (judgement, не дефект)
- Значна частина коду захищає від зловмисника, який у тому ж профілі підміняє директорії (junction, reparse, swap).
- Для per-user застосунку такий зловмисник уже може змінити сам exe. Рішення D1–D8 фінальні, тому це лише спостереження для планування наступної версії.

**C5. Власний ZIP-reader замість `zip`** (low)
- D1 схвалював `zip`, а реалізовано власний strict-reader (449 production, 828 тестів) на `flate2`.
- Заміна не принесе вигоди: reader навмисно приймає лише одну форму архіву, а `zip` вимагав би повернути ті самі перевірки зверху.

---

## 3. Дублювання: реальне чи необхідне

- **Реальне:** тестові двійники (B5), чотири копії трейсу (B1), хронологічний state-файл, що дублює architecture-документ (B3).
- **Необхідне платформне:**
  - Три реалізації `ChannelOps` (Inno, Portable, macOS) поверх одного `Engine`. Архітектура здорова: один driver, один journal, одна політика rollback.
  - Два транспорти: WinHTTP і системний curl. Вони реалізують один trait `Transport`, а вся політика URL і редиректів спільна в core.
- **Незалежні перевірки безпеки:** повторні `bundle_digest` на macOS (≈10 викликів за транзакцію). Це навмисне повторення перед і після кожного кроку, воно не є помилкою. Диск навантажується лише під час оновлення.

---

## 4. Чому розробка тривала

За даними комітів і state-файлу:

- **Gated-цикл «реалізація → незалежний audit → remediation → acceptance» для кожного підкроку.** Це F9.2 (3 раунди), F9.4a/b/c/d, F9.5a–f і F9.6-A–E. 18 із 83 комітів прямо згадують audit, remediation, harden чи round, а 25 з 83 мають тип fix.
- **Hardening до дрібних відмов у коді, який вимкнений прапором.** З 12 по 14 грудня було ≈14 комітів лише на macOS (orphan copiers, cleanup durability, fence). Фізичного QA на цей код немає.
- **Зростання тестової поверхні.** Тести становлять ≈52% усіх рядків Rust, а QA-докази й документи ще 18% PR.
- **Правила агентів.** `AGENTS.md` у репозиторії короткий (20 рядків) і сам по собі не заважає. Тертя створюють глобальні правила: «оновлюй state після кожного шматка роботи», handoff-коміти і per-step acceptance. Конкретного протиріччя між файлами правил я не знайшов, тому «суперечливих правил» не вигадую.

---

## 5. Підсумок

| Показник | Значення |
|---|---|
| Реальний обсяг production-коду updater | ≈26 200 рядків (Win 6 740, macOS 9 396, спільне ≈10 000) |
| Тести | ≈28 900 рядків |
| Підтверджений мертвий код | ≈55 рядків без жодного виклику (B4). Ще ≈30 рядків macOS-consent чекають wiring. Справжню цифру дасть лише rustc без `allow(dead_code)` |
| Підтверджене дублювання | 4 736 рядків трейсів (B1). Тестові двійники ≈500–700 (оцінка). Production-дублювання підтвердити не вдалося, а наявне платформно необхідне |
| Потенціал безпечного скорочення | ≈6 500 рядків (≈8,5% PR), майже все не production: B1 4 736, B3 ≈880, B2 838, B4 ≈55. Плюс B5, коли Codex закінчить |
| Скорочення production-коду | практично нульове. Складність у платформній ізоляції, а не в надлишковому коді |

**Оцінка архітектури updater: добра за конструкцією, але надмірна за обсягом.**
- Один shared Engine, trait `ChannelOps`, typed journal, тонкі платформні транспорти, мінімум залежностей, fail-closed політика. Дублювання логіки між Windows і macOS я не знайшов.
- Проблема в масштабі, а не в дизайні. Код, що ще не дійшов до користувача (прапор вимкнений), отримав глибину hardening і 1,1 тесту на рядок production, а фізичного QA на macOS немає.

## Рекомендований план

1. **Зараз, 1 година, без ризику.** Видалити три дубльовані трейси (B1) і spike-код (B2), якщо CI на них не посилається. Виправити застарілі коментарі та заголовок state-файлу (A1). Стиснути state-файл (B3).
2. **Рішення власника.** Чи випускати macOS updater у 0.5.0 (A3). Якщо ні, увімкнути прапор лише для Windows. macOS-код залишається в дереві, але фінальний hardening припинити до появи фізичного QA.
3. **Перед увімкненням `APP_UPDATES_ENABLED`.** Зняти 9 `allow(dead_code)`, прибрати те, що rustc покаже мертвим (A2, B4), і прогнати всі чотири CI-таргети.
4. **Припинити нові цикли audit → remediation на коді за вимкненим прапором.** Наступний audit має бути одним фінальним проходом перед релізом, а не після кожного підкроку.
5. **Після 0.5.0.** Об'єднати тестові двійники (B5), розділити `macos_runtime.rs` (C1), перенести engine в нейтральний модуль (C2). Це чисте обслуговування без впливу на користувача.