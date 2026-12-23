# Agent Usage Monitor

**Лимиты Codex и Claude Code всегда на виду.** AUM показывает пятичасовые и
недельные лимиты, время до сброса и предупреждения в Windows и macOS.

Это независимый community-проект на Rust и Slint. Приложение читает данные из
локальных интерфейсов Codex и Claude Code, хранит настройки в профиле пользователя
и не сохраняет учётные данные провайдеров.

## Текущий выпуск

Опубликована версия [v0.5.2](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2). Доступны Windows x64 (Installer и Portable
ZIP), Microsoft Store и macOS 14+ (Intel и Apple Silicon). [Полный README на
английском](README.md) содержит описание функций, снимки экрана и инструкции для
платформ.
v0.5.2 исправляет обработку перенаправлений при загрузке релизов GitHub для Windows Installer, Portable ZIP и macOS DMG.

Загружайте только со [страницы выпуска](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2) и сверяйте SHA-256 с
`SHA256SUMS.txt`. Сборки macOS не нотаризованы; не отключайте Gatekeeper и не
удаляйте quarantine. Пакеты Windows не подписаны кодом (SmartScreen).

## Загрузка и установка

- Windows: [Installer](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-setup.exe) или [Portable ZIP](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-portable.zip). Запустите Installer либо распакуйте ZIP и откройте agent-usage-monitor.exe. Обновление через Installer сохраняет настройки.
- Microsoft Store: [Agent Usage Monitor](https://apps.microsoft.com/detail/9N20DHG8SSS1); обновления этой версии устанавливаются через Store.
- macOS 14+: [Apple Silicon DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Apple-Silicon.dmg) или [Intel DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Intel.dmg). Перетащите приложение в Applications. Сборки не нотариально заверены, поэтому при первом запуске Gatekeeper может показать предупреждение.
- Контрольные суммы: [SHA256SUMS.txt](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/SHA256SUMS.txt).
- Homebrew: brew install --cask valenticus/tap/agent-usage-monitor.
## Обновления

Начиная с v0.5.0 в AUM есть встроенное обновление для GitHub Installer, Portable
ZIP и macOS DMG (Intel и Apple Silicon; в macOS нужно один раз включить «Разрешить установку обновлений»): автоматическая проверка раз в 24 часа
(для новых профилей включена по умолчанию, отключается в **Настройки →
Обновления**), уведомление о новой версии и обновление в один клик с проверкой
подписи и SHA-256, автоматическим перезапуском, сохранением настроек и откатом
при сбое. Microsoft Store обновляется через Store, Homebrew — через `brew`. С
v0.4.1 и старше нужно один раз установить v0.5.2 вручную.

**Пользователям v0.5.0 и v0.5.1:** один раз обновитесь до v0.5.2 вручную (GitHub Installer, Portable ZIP или macOS DMG) — встроенное обновление в этих версиях не сработало. Настройки сохраняются. Версии из Microsoft Store и Homebrew обновляются через свои каналы.

## Конфиденциальность

Автоматическая проверка отправляет HTTPS-запросы к публичным GitHub release
endpoints не чаще раза в 24 часа; GitHub видит IP-адрес и обычные HTTP-метаданные.
AUM не отправляет данные об использовании провайдеров, учётные данные, разговоры,
настройки или идентификатор аккаунта. Сборка Microsoft Store запросов об
обновлении не делает. Интеграции Claude необязательны и по умолчанию выключены;
AUM не читает данные входа или историю разговоров. Подробности на четырёх
языках — в [privacy note](docs/privacy.md); изменения выпуска — в
[release notes](docs/release-notes/v0.5.2.md).
