# Agent Usage Monitor

**Limity Codex i Claude Code zawsze pod ręką.** AUM pokazuje limity pięciogodzinne
i tygodniowe, odliczanie do resetu oraz alerty w Windows i macOS.

To niezależny projekt społecznościowy napisany w Rust i Slint. Aplikacja odczytuje
dane z lokalnych interfejsów Codex i Claude Code, przechowuje ustawienia w profilu
użytkownika i nie zapisuje danych logowania dostawców.

## Co daje seria v0.6

Jedna linia wydań: v0.6.0 (tylko Microsoft Store), v0.6.1, v0.6.2 i v0.6.3.

- **Mniejszy rozmiar i poprawki (v0.6.3):** w Windows zainstalowany program zajmuje o około 12% mniej miejsca, a obrazy DMG dla macOS są o około jedną czwartą mniejsze. Uruchamianie po zalogowaniu odpowiada teraz ustawieniu Windows; naprawiono też kilka problemów w Windows i macOS.
- **Lżejsza aplikacja:** mechanizm aktualizacji i aplikację przebudowano, aby były prostsze. W bezczynności jest mniej pracy w tle, a ukryte okno ustawień jest odświeżane dopiero po otwarciu.
- **Poprawki:** odliczanie do resetu Claude nie znika już, gdy reset przypada w innym roku. Podfolder w folderze programu nie psuje aktualizacji Windows Installer, foldery oznaczone przez OneDrive jako tylko do odczytu nie blokują Windows Portable, a porzucona aktualizacja w macOS nie blokuje kolejnych.
- **Interfejs:** wstrzymane ponowienie informuje o tym i podaje czas; w macOS zarządzanie aktualizacjami to przełącznik, jak pozostałe ustawienia, oddzielony od automatycznego sprawdzania; instalator Windows nie miga już stroną powitalną.
- **Niezawodność i bezpieczeństwo:** przerwane aktualizacje są obsługiwane przy następnym uruchomieniu, a weryfikacja podpisu, rozmiaru i SHA-256 oraz wycofanie zmian pozostały. W macOS wyszukiwanie narzędzi sprawdza jeden otwarty plik, a DMG jest montowany tylko z zapieczętowanej prywatnej kopii.
- **Aktualizacje w Windows i macOS:** zobacz [Aktualizacje](#aktualizacje).

Szczegóły: [CHANGELOG](CHANGELOG.md), [v0.6.3](docs/release-notes/v0.6.3.md), [v0.6.2](docs/release-notes/v0.6.2.md), [v0.6.1](docs/release-notes/v0.6.1.md).

## Aktualne wydanie

Opublikowana wersja to [v0.6.3](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.6.3). Dostępne są Windows x64 (Installer i Portable
ZIP), Microsoft Store oraz macOS 14+ (Intel i Apple Silicon). [Pełny README po
angielsku](README.md) zawiera opis funkcji, zrzuty ekranu i instrukcje dla
każdej platformy.
v0.6.3 zmniejsza rozmiar programu i pakietów oraz naprawia kilka problemów w Windows i macOS, w tym stan uruchamiania po zalogowaniu.

Pobieraj pliki wyłącznie ze [strony wydania](https://github.com/valenticus/agent-usage-monitor/releases/tag/v0.6.3) i porównuj SHA-256 z
`SHA256SUMS.txt`. Kompilacje macOS nie są notaryzowane; nie wyłączaj Gatekeepera
i nie usuwaj quarantine. Pakiety Windows nie są podpisane kodem (SmartScreen).

## Pobieranie i instalacja

- Windows: [Installer](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.6.3/AgentUsageMonitor-0.6.3-win-x64-setup.exe) lub [Portable ZIP](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.6.3/AgentUsageMonitor-0.6.3-win-x64-portable.zip). Uruchom Installer albo rozpakuj ZIP i uruchom agent-usage-monitor.exe. Aktualizacja instalatora zachowuje ustawienia.
- Microsoft Store: [Agent Usage Monitor](https://apps.microsoft.com/detail/9N20DHG8SSS1); aktualizacje tej wersji obsługuje Store.
- macOS 14+: [Apple Silicon DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.6.3/Agent-Usage-Monitor-0.6.3-macOS-Apple-Silicon.dmg) lub [Intel DMG](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.6.3/Agent-Usage-Monitor-0.6.3-macOS-Intel.dmg). Przeciągnij aplikację do Applications. Kompilacje nie są notaryzowane, więc Gatekeeper może wyświetlić ostrzeżenie przy pierwszym uruchomieniu.
- Sumy kontrolne: [SHA256SUMS.txt](https://github.com/valenticus/agent-usage-monitor/releases/download/v0.6.3/SHA256SUMS.txt).
- Homebrew: brew install --cask valenticus/tap/agent-usage-monitor.

## Aktualizacje

Wersje GitHub Installer, Portable ZIP i macOS DMG (Intel i Apple Silicon) aktualizują się same. Bez twojego potwierdzenia nic nie jest instalowane.

- **Sprawdzanie:** automatycznie co 24 godziny (domyślnie włączone w nowych profilach; w profilach ze starszych wersji aplikacja zapyta raz) lub ręcznie w **Ustawienia → Aktualizacje**.
- **Powiadomienie:** o dostępnej wersji (raz na wersję) oraz pozycja w zasobniku / pasku menu.
- **Instalacja:** po naciśnięciu **Aktualizuj**. W macOS najpierw włącz **Zarządzanie aktualizacjami AUM**; zgoda dotyczy tej kopii aplikacji.
- **Weryfikacja:** podpisy metadanych wydania, a potem rozmiar i SHA-256 pakietu.
- **Restart:** automatyczny, ustawienia zostają zachowane.
- **Odzyskiwanie:** aktualizacja zatrzymana przed zastąpieniem aplikacji jest zamykana przy następnym uruchomieniu, a ta sama wersja może zostać zaproponowana ponownie po 24 godzinach. Przerwana podczas zastępowania jest podejmowana przy następnym uruchomieniu i kończona albo cofana.
- **Wycofanie:** jeśli instalacja lub pierwsze uruchomienie nowej wersji się nie powiedzie, wraca poprzednia wersja.
- **Inne kanały:** Microsoft Store aktualizuje się przez Store; Homebrew poleceniem `brew upgrade --cask valenticus/tap/agent-usage-monitor`, a AUM tylko informuje o nowej wersji.

**Co sprawdzono.** Prawdziwe aktualizacje przez publiczny kanał wydań: v0.6.2 → v0.6.3 w Windows (Installer i Portable ZIP) oraz na Macu z procesorem Intel; wcześniej v0.5.2 → v0.6.1 w Windows i v0.6.1 → v0.6.2 na Macu z procesorem Intel (po ręcznym usunięciu z drogi niedokończonej aktualizacji po wcześniejszej próbie). Przed wydaniem v0.6.2 fizyczne testy na Macu z procesorem Intel obejmowały też odzyskanie po zawieszonej aktualizacji i wycofanie zmian. Apple Silicon jest budowany i testowany w CI, ale nie na fizycznym sprzęcie.

**Zainstaluj raz ręcznie aktualny DMG,** jeśli masz macOS i v0.5.x w `/Applications` albo v0.6.1 stale pokazuje „Magazyn aktualizacji jest używany przez inny proces”. Zamknij AUM i przeciągnij aplikację do Applications, zastępując starą kopię; ustawienia zostają zachowane. Z v0.4.1 i starszych oraz z v0.5.0 i v0.5.1 także trzeba zainstalować ręcznie. Jeśli aktualizacja Windows Installer z v0.5.2 za każdym razem się nie udaje, uruchom ręcznie instalator v0.6.3 ([informacje o wydaniu](docs/release-notes/v0.6.3.md)).

## Prywatność

Automatyczne sprawdzanie wysyła żądania HTTPS do publicznych endpointów wydań
GitHub co najwyżej raz na 24 godziny; GitHub widzi adres IP i zwykłe metadane
HTTP. AUM nie wysyła danych o użyciu dostawców, danych logowania, rozmów,
ustawień ani identyfikatora konta. Wersja Microsoft Store nie wysyła żądań
aktualizacji. Integracje Claude są opcjonalne i domyślnie wyłączone; AUM nie
odczytuje danych logowania ani transkryptów. Szczegóły w czterech językach:
[privacy note](docs/privacy.md); zmiany wydania: [release notes](docs/release-notes/v0.6.3.md).
