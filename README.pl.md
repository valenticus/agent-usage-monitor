# Agent Usage Monitor

**Limity Codex i Claude Code zawsze pod ręką.** AUM pokazuje limity pięciogodzinne
i tygodniowe, odliczanie do resetu oraz alerty w Windows i macOS.

To niezależny projekt społecznościowy napisany w Rust i Slint. Aplikacja odczytuje
dane z lokalnych interfejsów Codex i Claude Code, przechowuje ustawienia w profilu
użytkownika i nie zapisuje danych logowania dostawców.

## Aktualne wydanie

Opublikowana wersja to [v0.4.1](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.4.1).
Dostępne są Windows x64 (Installer i Portable ZIP), Microsoft Store oraz macOS 14+
(Intel i Apple Silicon). [Pełny README po angielsku](README.md) zawiera opis
funkcji, zrzuty ekranu i instrukcje dla platform.

Pobieraj wyłącznie ze [strony wydania](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.4.1)
i porównuj SHA-256 z `SHA256SUMS.txt`. Kompilacje macOS nie są notaryzowane; nie
wyłączaj Gatekeepera ani nie usuwaj kwarantanny.

## Prywatność i aktualizacje

W v0.4.1 sprawdzanie aktualizacji aplikacji i updater są wyłączone. Nie wyłącza to
odświeżania lokalnych danych użycia dostawców. Integracje Claude są opcjonalne i
domyślnie wyłączone; AUM nie odczytuje danych logowania ani transkryptów rozmów.
Szczegóły w czterech językach znajdziesz w [privacy note](docs/privacy.md).

Materiały przygotowawcze v0.5.0 są szkicami, nie wydaniem i nie włączają
produkcyjnego updatera. Zobacz [szkic informacji o wydaniu](docs/release-notes/v0.5.0.md)
i [instrukcje bootstrap/instalacji](docs/release-bootstrap-v0.5.0.md).
