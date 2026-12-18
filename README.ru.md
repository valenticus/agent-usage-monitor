# Agent Usage Monitor

**Лимиты Codex и Claude Code всегда на виду.** AUM показывает пятичасовые и
недельные лимиты, время до сброса и предупреждения в Windows и macOS.

Это независимый community-проект на Rust и Slint. Приложение читает данные из
локальных интерфейсов Codex и Claude Code, хранит настройки в профиле пользователя
и не сохраняет учётные данные провайдеров.

## Текущий выпуск

Опубликована версия [v0.4.1](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.4.1).
Доступны Windows x64 (Installer и Portable ZIP), Microsoft Store и macOS 14+
(Intel и Apple Silicon). [Полный README на английском](README.md) содержит
описание функций, снимки экрана и инструкции для платформ.

Загружайте только со [страницы выпуска](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.4.1)
и сверяйте SHA-256 с `SHA256SUMS.txt`. Сборки macOS не нотариализованы; не
отключайте Gatekeeper и не удаляйте quarantine.

## Конфиденциальность и обновления

В v0.4.1 проверка обновлений приложения и updater отключены. Это не отключает
обновление локальных данных использования провайдеров. Интеграции Claude
необязательны и по умолчанию выключены; AUM не читает данные входа или историю
разговоров. Подробности на четырёх языках — в [privacy note](docs/privacy.md).

Материалы подготовки v0.5.0 — черновики, не релиз и не включают production
updater. См. [черновые release notes](docs/release-notes/v0.5.0.md) и
[инструкции bootstrap/установки](docs/release-bootstrap-v0.5.0.md).
