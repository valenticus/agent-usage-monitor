# Agent Usage Monitor

**Ліміти Codex і Claude Code завжди перед очима.** AUM показує п’ятигодинні та
тижневі ліміти, відлік до скидання й попередження у Windows та macOS.

Це незалежний community-проєкт на Rust і Slint. Програма читає дані з локальних
інтерфейсів Codex і Claude Code, зберігає налаштування у профілі користувача та
не зберігає облікові дані провайдерів.

## Поточний випуск

Опублікована версія — [v0.5.2](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2). Доступні Windows x64 (Installer і Portable
ZIP), Microsoft Store та macOS 14+ (Intel і Apple Silicon). [Повний README
англійською](README.md) містить опис функцій, скриншоти й інструкції для кожної
платформи.
v0.5.2 виправляє обробку перенаправлень під час завантаження релізів GitHub для Windows Installer, Portable ZIP і macOS DMG.

Завантажуйте тільки зі [сторінки релізу](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2) та звіряйте SHA-256 із
`SHA256SUMS.txt`. macOS-збірки не нотаризовані; не вимикайте Gatekeeper і не
видаляйте quarantine. Пакети Windows не підписані кодом (SmartScreen).

## Завантаження й установлення

- Windows: [Installer](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-setup.exe) або [Portable ZIP](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-portable.zip). Запустіть Installer або розпакуйте ZIP і відкрийте agent-usage-monitor.exe. Оновлення Installer зберігає налаштування.
- Microsoft Store: [Agent Usage Monitor](https://apps.microsoft.com/detail/9N20DHG8SSS1); Store керує оновленнями цієї версії.
- macOS 14+: [Apple Silicon DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Apple-Silicon.dmg) або [Intel DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Intel.dmg). Перетягніть застосунок у Applications. Збірки не нотаризовані, тож Gatekeeper може попередити під час першого запуску.
- Контрольні суми: [SHA256SUMS.txt](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/SHA256SUMS.txt).
- Homebrew: brew install --cask valenticus/tap/agent-usage-monitor.
## Оновлення

Із v0.5.0 AUM має вбудоване оновлення для GitHub Installer, Portable ZIP і macOS
DMG (Intel та Apple Silicon; у macOS потрібно один раз увімкнути «Дозволити встановлення оновлень»): автоматична перевірка раз на 24 години (для нових
профілів типово увімкнена, вимикається в **Налаштування → Оновлення**), сповіщення
про нову версію й оновлення в один клік із перевіркою підпису та SHA-256,
автоматичним перезапуском, збереженням налаштувань і відкатом у разі невдачі.
Microsoft Store оновлюється через Store, Homebrew — через `brew`. Із v0.4.1 та
старіших потрібно один раз встановити v0.5.2 вручну.

**Користувачам v0.5.0 і v0.5.1:** один раз оновіться до v0.5.2 вручну (GitHub Installer, Portable ZIP або macOS DMG) — вбудоване оновлення в цих версіях не спрацювало. Налаштування зберігаються. Версії з Microsoft Store і Homebrew оновлюються через свої канали.

## Конфіденційність

Автоматична перевірка надсилає HTTPS-запити до публічних GitHub release
endpoints не частіше ніж раз на 24 години; GitHub бачить IP-адресу та звичайні
HTTP-метадані. AUM не надсилає використання провайдерів, облікові дані, дані
розмов, налаштування чи ідентифікатор облікового запису. У збірці Microsoft
Store запитів про оновлення немає. Інтеграції Claude необов’язкові й типово
вимкнені; AUM не читає облікові дані або історію розмов. Деталі чотирма мовами —
у [privacy note](docs/privacy.md); зміни випуску — у
[release notes](docs/release-notes/v0.5.2.md).
