# Agent Usage Monitor

**Limity Codex i Claude Code zawsze pod ręką.** AUM pokazuje limity pięciogodzinne
i tygodniowe, odliczanie do resetu oraz alerty w Windows i macOS.

To niezależny projekt społecznościowy napisany w Rust i Slint. Aplikacja odczytuje
dane z lokalnych interfejsów Codex i Claude Code, przechowuje ustawienia w profilu
użytkownika i nie zapisuje danych logowania dostawców.

## Aktualne wydanie

Opublikowana wersja to [v0.5.1](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.1). Dostępne są Windows x64 (Installer i Portable
ZIP), Microsoft Store oraz macOS 14+ (Intel i Apple Silicon). [Pełny README po
angielsku](README.md) zawiera opis funkcji, zrzuty ekranu i instrukcje dla
każdej platformy.
v0.5.1 to poprawka dla Windows: pliki nie wymagają już Microsoft Visual C++ Redistributable.

Pobieraj pliki wyłącznie ze [strony wydania](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.5.1) i porównuj SHA-256 z
`SHA256SUMS.txt`. Kompilacje macOS nie są notaryzowane; nie wyłączaj Gatekeepera
i nie usuwaj quarantine. Pakiety Windows nie są podpisane kodem (SmartScreen).

## Aktualizacje

Od v0.5.0 AUM ma wbudowane aktualizacje dla GitHub Installer, Portable ZIP i macOS
DMG (Intel i Apple Silicon; w macOS trzeba raz włączyć „Zezwól na instalowanie aktualizacji”): automatyczne sprawdzanie co 24 godziny (domyślnie
włączone w nowych profilach, wyłączane w **Ustawienia → Aktualizacje**),
powiadomienie o nowej wersji i aktualizacja jednym kliknięciem z weryfikacją
podpisu i SHA-256, automatycznym restartem, zachowaniem ustawień i cofnięciem
zmian w razie błędu. Microsoft Store aktualizuje się przez Store, Homebrew przez
`brew`. Z v0.4.1 i starszych trzeba raz zainstalować v0.5.1 ręcznie.

## Prywatność

Automatyczne sprawdzanie wysyła żądania HTTPS do publicznych endpointów wydań
GitHub co najwyżej raz na 24 godziny; GitHub widzi adres IP i zwykłe metadane
HTTP. AUM nie wysyła danych o użyciu dostawców, danych logowania, rozmów,
ustawień ani identyfikatora konta. Wersja Microsoft Store nie wysyła żądań
aktualizacji. Integracje Claude są opcjonalne i domyślnie wyłączone; AUM nie
odczytuje danych logowania ani transkryptów. Szczegóły w czterech językach:
[privacy note](docs/privacy.md); zmiany wydania: [release notes](docs/release-notes/v0.5.1.md).
