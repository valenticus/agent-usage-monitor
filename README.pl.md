# Agent Usage Monitor

**Limity Codex i Claude Code zawsze pod ręką.** AUM pokazuje limity pięciogodzinne
i tygodniowe, odliczanie do resetu oraz alerty w Windows i macOS.

To niezależny projekt społecznościowy napisany w Rust i Slint. Aplikacja odczytuje
dane z lokalnych interfejsów Codex i Claude Code, przechowuje ustawienia w profilu
użytkownika i nie zapisuje danych logowania dostawców.

## Aktualne wydanie

Opublikowana wersja to [v0.5.2](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2). Dostępne są Windows x64 (Installer i Portable
ZIP), Microsoft Store oraz macOS 14+ (Intel i Apple Silicon). [Pełny README po
angielsku](README.md) zawiera opis funkcji, zrzuty ekranu i instrukcje dla
każdej platformy.
v0.5.2 naprawia obsługę przekierowań podczas pobierania wydań GitHub dla Windows Installer, Portable ZIP i macOS DMG.

Pobieraj pliki wyłącznie ze [strony wydania](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.2) i porównuj SHA-256 z
`SHA256SUMS.txt`. Kompilacje macOS nie są notaryzowane; nie wyłączaj Gatekeepera
i nie usuwaj quarantine. Pakiety Windows nie są podpisane kodem (SmartScreen).

## Pobieranie i instalacja

- Windows: [Installer](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-setup.exe) lub [Portable ZIP](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/AgentUsageMonitor-0.5.2-win-x64-portable.zip). Uruchom Installer albo rozpakuj ZIP i uruchom agent-usage-monitor.exe. Aktualizacja instalatora zachowuje ustawienia.
- Microsoft Store: [Agent Usage Monitor](https://apps.microsoft.com/detail/9N20DHG8SSS1); aktualizacje tej wersji obsługuje Store.
- macOS 14+: [Apple Silicon DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Apple-Silicon.dmg) lub [Intel DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/Agent-Usage-Monitor-0.5.2-macOS-Intel.dmg). Przeciągnij aplikację do Applications. Kompilacje nie są notaryzowane, więc Gatekeeper może wyświetlić ostrzeżenie przy pierwszym uruchomieniu.
- Sumy kontrolne: [SHA256SUMS.txt](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.5.2/SHA256SUMS.txt).
- Homebrew: brew install --cask valenticus/tap/agent-usage-monitor.
## Aktualizacje

Od v0.5.0 AUM ma wbudowane aktualizacje dla GitHub Installer, Portable ZIP i macOS
DMG (Intel i Apple Silicon; w macOS trzeba raz włączyć „Zezwól na instalowanie aktualizacji”): automatyczne sprawdzanie co 24 godziny (domyślnie
włączone w nowych profilach, wyłączane w **Ustawienia → Aktualizacje**),
powiadomienie o nowej wersji i aktualizacja jednym kliknięciem z weryfikacją
podpisu i SHA-256, automatycznym restartem, zachowaniem ustawień i cofnięciem
zmian w razie błędu. Microsoft Store aktualizuje się przez Store, Homebrew przez
`brew`. Z v0.4.1 i starszych trzeba raz zainstalować v0.5.2 ręcznie.

**Użytkownicy v0.5.0 i v0.5.1:** zaktualizujcie raz ręcznie do v0.5.2 (GitHub Installer, Portable ZIP lub macOS DMG) — wbudowana aktualizacja w tych wersjach nie działała. Ustawienia zostają zachowane. Wersje z Microsoft Store i Homebrew aktualizują się własnymi kanałami.

## Prywatność

Automatyczne sprawdzanie wysyła żądania HTTPS do publicznych endpointów wydań
GitHub co najwyżej raz na 24 godziny; GitHub widzi adres IP i zwykłe metadane
HTTP. AUM nie wysyła danych o użyciu dostawców, danych logowania, rozmów,
ustawień ani identyfikatora konta. Wersja Microsoft Store nie wysyła żądań
aktualizacji. Integracje Claude są opcjonalne i domyślnie wyłączone; AUM nie
odczytuje danych logowania ani transkryptów. Szczegóły w czterech językach:
[privacy note](docs/privacy.md); zmiany wydania: [release notes](docs/release-notes/v0.5.2.md).
