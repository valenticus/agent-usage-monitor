<!-- HISTORICAL — completed for v0.5.0, published 2026-12-18. Kept as the record of the release gate; not current instructions. -->

# v0.5.0 release bootstrap and installation notes

Languages: English · Українська · Polski · Русский

## English

### Release bootstrap gate

This document records the remaining release bootstrap steps; it does not perform
them. Keep the product version at 0.4.1 and production update activation disabled
until the owner separately approves a release and completes the production key
ceremony. No production signing keys currently exist. The feature-gated offline
signer can sign prebuilt documents; it does not generate manifests or keys.
Test-channel fixtures are not production release assets, and no production root
is installed.

Before a future release:

1. Build final Intel and Apple Silicon macOS bundles and DMGs on native Macs from
   the approved commit. Public CI artifacts are ad-hoc signed and are not
   notarized.
2. Build the Windows installer, Portable ZIP and MSIX using the existing package
   workflows. Check that the generated artifacts contain the third-party
   notices; the Portable ZIP includes them in its managed README so its current
   updater transaction can replace that document safely.
3. Prepare the production key-status and release-manifest documents, sign them
   with the offline signer and owner-controlled keys, and verify the exact final
   assets. This step remains blocked until production keys, the owner ceremony,
   and a reviewed production root-anchor change exist.
4. Obtain owner decisions on production trust anchors, activation, signing,
   notarization and publication. None is implied by this draft.

Do not install CI artifacts as production builds. To install the published
v0.4.1, follow the current [README installation guide](../README.md#download-and-install).
On macOS, use the matching Intel or Apple Silicon DMG, compare its SHA-256 with
the release checksum, drag the app to Applications, and follow the README's
Gatekeeper instructions. Do not disable Gatekeeper or remove quarantine.

## Українська

### Блокер підготовки релізу

Цей документ фіксує кроки підготовки, але не виконує їх. Зберігайте версію
продукту 0.4.1 і вимкнений production updater, доки власник окремо не схвалить
реліз та не проведе церемонію production-ключів. Production signing keys ще не
існують. Feature-gated offline signer підписує підготовлені документи, але не
створює manifest або ключі; test-channel fixtures не є production-артефактами.

Перед майбутнім релізом:

1. Зберіть фінальні Intel та Apple Silicon bundles і DMG на відповідних Mac із
   затвердженого commit. Публічні CI-артефакти мають ad-hoc підпис і не
   нотаризовані.
2. Зберіть Windows installer, Portable ZIP і MSIX наявними package workflows.
   Перевірте наявність third-party notices у сформованих пакетах; Portable ZIP
   містить їх у керованому README, щоб поточна транзакція updater могла безпечно
   замінити цей документ.
3. Підготуйте production key-status та release-manifest, підпишіть їх offline
   signer-ом із ключами власника та перевірте саме фінальні артефакти. Цей крок
   заблокований до появи production keys, церемонії власника й окремої перевіреної
   зміни з production root anchor.
4. Отримайте окремі рішення власника щодо production trust anchors, активації,
   підписання, нотаризації та публікації. Цей чернетковий документ нічого з цього
   не схвалює.

Не встановлюйте CI-артефакти як production-збірки. Для встановлення опублікованої
v0.4.1 скористайтеся поточними [інструкціями README](../README.md#download-and-install).
На macOS виберіть DMG для своєї архітектури, звірте SHA-256, перенесіть програму
до Applications та виконуйте інструкції Gatekeeper з README. Не вимикайте
Gatekeeper і не видаляйте quarantine.

## Polski

### Blokada przygotowania wydania

Ten dokument zapisuje pozostałe kroki, ale ich nie wykonuje. Pozostaw wersję
produktu 0.4.1 i wyłączony produkcyjny updater, dopóki właściciel osobno nie
zatwierdzi wydania i nie przeprowadzi ceremonii kluczy produkcyjnych. Klucze
produkcyjne jeszcze nie istnieją. Feature-gated offline signer podpisuje
przygotowane dokumenty, ale nie generuje manifestów ani kluczy; testowe fixtures
nie są produkcyjnymi artefaktami.

Przed przyszłym wydaniem:

1. Zbuduj finalne pakiety Intel i Apple Silicon na natywnych Macach z
   zatwierdzonego commitu. Publiczne artefakty CI są podpisane ad-hoc i nie są
   notaryzowane.
2. Zbuduj instalator Windows, Portable ZIP i MSIX istniejącymi workflow.
   Sprawdź obecność notices w gotowych pakietach; Portable ZIP zawiera je w
   zarządzanym README, aby bieżąca transakcja updatera mogła bezpiecznie wymienić
   ten dokument.
3. Przygotuj produkcyjne dokumenty key-status i release-manifest, podpisz je
   offline signerem z kluczami właściciela i sprawdź dokładnie finalne artefakty.
   Ten krok pozostaje zablokowany do czasu uzyskania kluczy, ceremonii właściciela
   i osobnej, sprawdzonej zmiany z produkcyjnym root anchor.
4. Uzyskaj osobne decyzje właściciela dotyczące produkcyjnych trust anchors,
   aktywacji, podpisywania, notaryzacji i publikacji. Ten szkic niczego z tego nie
   zatwierdza.

Nie instaluj artefaktów CI jako wersji produkcyjnych. Aby zainstalować opublikowaną
v0.4.1, skorzystaj z aktualnych [instrukcji instalacji w README](../README.md#download-and-install).
Na macOS wybierz DMG dla właściwej architektury, porównaj SHA-256, przeciągnij
aplikację do Applications i postępuj zgodnie z instrukcjami Gatekeeper w README.
Nie wyłączaj Gatekeepera ani nie usuwaj kwarantanny.

## Русский

### Блокировка подготовки выпуска

Документ фиксирует оставшиеся шаги подготовки, но не выполняет их. Оставьте
версию продукта 0.4.1 и production updater выключенным, пока владелец отдельно
не одобрит выпуск и не проведёт церемонию production-ключей. Production signing
keys пока не существуют. Feature-gated offline signer подписывает подготовленные
документы, но не создаёт manifest или ключи; test-channel fixtures не являются
production-артефактами.

Перед будущим выпуском:

1. Соберите финальные Intel и Apple Silicon bundles и DMG на соответствующих Mac
   из одобренного commit. Публичные CI-артефакты подписаны ad-hoc и не
   нотариализованы.
2. Соберите Windows installer, Portable ZIP и MSIX существующими workflows.
   Проверьте наличие third-party notices в готовых пакетах; Portable ZIP
   включает их в управляемый README, чтобы текущая транзакция updater могла
   безопасно заменить этот документ.
3. Подготовьте production key-status и release-manifest, подпишите их offline
   signer с ключами владельца и проверьте финальные артефакты. Шаг остаётся
   заблокирован до появления production keys, церемонии владельца и отдельного
   проверенного изменения с production root anchor.
4. Получите отдельные решения владельца о production trust anchors, активации,
   подписи, нотариализации и публикации. Этот черновик ничего из этого не
   утверждает.

Не устанавливайте CI-артефакты как production-сборки. Для установки
опубликованной v0.4.1 используйте текущую [инструкцию README](../README.md#download-and-install).
На macOS выберите DMG нужной архитектуры, сверьте SHA-256, перетащите приложение
в Applications и следуйте инструкции Gatekeeper из README. Не отключайте
Gatekeeper и не удаляйте quarantine.

## Internal notes

- Manifest compatibility: preserve the strict signed `release-manifest.json` v1 contract and parser for v0.5.0. Manifest v2 is deferred to v0.6.0 and must use the existing trust verification mechanism with separate signature context `AUM-UPDATE-MANIFEST-v2`.
