# Agent Usage Monitor

**Ліміти Codex і Claude Code завжди перед очима.** AUM показує п’ятигодинні та
тижневі ліміти, відлік до скидання й попередження у Windows та macOS.

Це незалежний community-проєкт на Rust і Slint. Програма читає дані з локальних
інтерфейсів Codex і Claude Code, зберігає налаштування у профілі користувача та
не зберігає облікові дані провайдерів.

## Поточний випуск

Опублікована версія — [v0.4.1](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.4.1).
Доступні Windows x64 (Installer і Portable ZIP), Microsoft Store та macOS 14+
(Intel і Apple Silicon). [Повний README англійською](README.md) містить опис
функцій, скриншоти й інструкції для кожної платформи.

Завантажуйте тільки зі [сторінки релізу](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.4.1)
та звіряйте SHA-256 із `SHA256SUMS.txt`. macOS-збірки не нотаризовані; не
вимикайте Gatekeeper і не видаляйте quarantine.

## Конфіденційність та оновлення

У v0.4.1 перевірку оновлень програми та updater вимкнено. Це не вимикає
оновлення локальних даних використання провайдерів. Інтеграції Claude
необов’язкові й типово вимкнені; AUM не читає облікові дані або історію розмов.
Деталі чотирма мовами — у [privacy note](docs/privacy.md).

Чернетки підготовки v0.5.0 не є релізом і не вмикають production updater.
Читайте [чернеткові release notes](docs/release-notes/v0.5.0.md) та
[інструкції bootstrap/install](docs/release-bootstrap-v0.5.0.md).
