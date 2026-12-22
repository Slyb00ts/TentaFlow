# CRA, SBOM, SSDLC i integracje DevSecOps - zestawienie wymagań i dobrych praktyk (stan: 3 grudnia 2026)

Odbiorca: producent oprogramowania sprzedawanego w UE, budujący narzędzie do zarządzania cyklem życia oprogramowania (zadania, git, SBOM, podatności).

## 0. Metodologia i legenda

- Wszystkie źródła sprawdzone 2026-12-03 (data dostępu). Przy każdym fakcie podaję URL i datę dokumentu, jeśli jest znana.
- Tekst CRA czytałem w pełnym brzmieniu z Urzędu Publikacji UE (to samo co Dz.U. L 2024/2847 na EUR-Lex). Wytyczne Komisji C/2026/6013 czytałem w całości (PDF z Komisji, wersja opublikowana w Dz.U. C 17.11.2026). Dokumenty BSI TR-03183-2, CISA 2026 Minimum Elements i ENISA SBOM State of Play czytałem z PDF.
- Oznaczenia pewności:
  - **[P]** potwierdzone w źródle pierwotnym (akt prawny, strona organu, specyfikacja, oficjalna dokumentacja),
  - **[W]** potwierdzone tylko w źródle wtórnym (kancelaria, vendor, serwis branżowy),
  - **[N]** niepotwierdzone / sprzeczne źródła,
  - **[I]** moja interpretacja (nie fakt ze źródła).
- To nie jest porada prawna.

---

## 1. Cyber Resilience Act - Rozporządzenie (UE) 2024/2847

Tekst: https://eur-lex.europa.eu/eli/reg/2024/2847/oj (Dz.U. L 2024/2847 z 20.11.2024). Kopia, z której czytałem: https://publications.europa.eu/resource/celex/32024R2847

### 1.1. Daty stosowania [P]

| Data | Co | Podstawa |
|---|---|---|
| 10.12.2024 | Wejście w życie | art. 71(1); potwierdzone w wytycznych Komisji pkt 1 |
| 11.06.2026 | Rozdział IV (jednostki notyfikowane, art. 35-51) | art. 71(2) |
| **11.09.2026** | **Art. 14 (obowiązki zgłoszeniowe producentów)** | art. 71(2) |
| **11.12.2027** | **Pełne stosowanie** | art. 71(2) |
| 11.12.2027 | Obowiązki zgłoszeniowe stewardów open source (art. 24(3)) | strona Komisji o raportowaniu (aktualizacja 23.11.2026) |
| 11.06.2028 | Ważność dotychczasowych certyfikatów badania typu UE z innych aktów | art. 69(1) |

Potwierdzenie: art. 71 ust. 2 brzmi: "This Regulation shall apply from 11 December 2027. However, Article 14 shall apply from 11 September 2026 and Chapter IV (Articles 35 to 51) shall apply from 11 June 2026."

Przepisy przejściowe (art. 69) [P]:
- Produkty wprowadzone do obrotu przed 11.12.2027 podlegają CRA tylko, jeśli od tej daty przejdą "istotną modyfikację" (art. 69(2)).
- **Wyjątek: art. 14 (raportowanie) dotyczy wszystkich produktów w zakresie CRA, także tych wprowadzonych przed 11.12.2027** (art. 69(3)). Wytyczne Komisji (pkt 210) dodają, że obowiązki zgłoszeniowe trwają także po zakończeniu okresu wsparcia, natomiast obowiązki z części II załącznika I (obsługa podatności) nie dotyczą produktów sprzed 11.12.2027 ani produktów po końcu okresu wsparcia.
- Brak obowiązku wstecznego zgłaszania: jeśli producent wiedział o aktywnym wykorzystaniu przed 11.09.2026, nie musi tego zgłaszać; jeśli dowiedział się o wykorzystaniu po tej dacie, zgłasza (wytyczne, pkt 217).

### 1.2. Czy narzędzie do zarządzania SDLC podlega CRA i do jakiej kategorii [P] + [I]

- Zakres: "produkt z elementami cyfrowymi" = oprogramowanie lub sprzęt **wraz z rozwiązaniami zdalnego przetwarzania danych (RDPS)** (art. 3 pkt 1 i 2).
- **Czysty SaaS** co do zasady jest objęty NIS2, nie CRA (motyw 12 CRA: "Directive (EU) 2022/2555 applies to cloud computing services and cloud service models, such as Software as a Service (SaaS)..."). Backend chmurowy jest w zakresie CRA tylko wtedy, gdy spełnia definicję RDPS dla produktu wprowadzanego do obrotu (oprogramowanie instalowane, agent, CLI, aplikacja desktop, wersja self-hosted). Wytyczne Komisji, rozdz. 8 (pkt 178-182) wyjaśniają RDPS i wyłączają z niego m.in. wewnętrzne CI/CD producenta, HR, CRM, systemy dystrybucji aktualizacji do węzłów brzegowych.
- [I] Jeśli produkt będzie sprzedawany jako instalowalne oprogramowanie (on-prem / self-hosted / desktop / CLI / agent), jest w zakresie CRA; jego backend chmurowy wymagany do działania funkcji będzie RDPS.
- Klasyfikacja: lista produktów ważnych (zał. III) i krytycznych (zał. IV) nie zawiera kategorii "narzędzia do zarządzania cyklem życia oprogramowania". Opisy techniczne kategorii doprecyzowuje **Rozporządzenie wykonawcze Komisji (UE) 2025/2392 z 28.11.2025** (Dz.U. L 1.12.2025, wejście w życie 20. dnia po publikacji) - https://eur-lex.europa.eu/eli/reg_impl/2025/2392/oj [P]. Motyw 3 tego aktu: integracja komponentu z funkcją produktu ważnego (np. wbudowanej przeglądarki) "does not in itself render" całego produktu ważnym; decyduje "core functionality".
- [I] Narzędzie typu "zadania + git + SBOM + podatności" najpewniej jest **produktem domyślnym (nie ważnym)**, więc wystarcza moduł A (kontrola wewnętrzna). Ryzyko przeklasyfikowania: gdyby jego **podstawową** funkcją było zarządzanie tożsamością/dostępem uprzywilejowanym (kl. I, pkt 1) lub "network management systems" (kl. I pkt 6: "manage connected network elements ... by monitoring them and controlling their network operations and configuration"), lub SIEM (kl. I pkt 7: zbieranie i korelacja danych dla celów bezpieczeństwa). Moduł podatności/alertów trzeba projektować tak, by nie stał się "core functionality" SIEM - to warto potwierdzić z prawnikiem.

### 1.3. Art. 13 - obowiązki producenta [P]

Wybrane ustępy (cytaty skrócone, numeracja z tekstu):

| Ust. | Obowiązek |
|---|---|
| 13(1) | Projektowanie, rozwój i produkcja zgodnie z częścią I zał. I. |
| 13(2)-(4) | **Ocena ryzyka cyberbezpieczeństwa** uwzględniana w planowaniu, projektowaniu, rozwoju, produkcji, dostawie i utrzymaniu; udokumentowana, aktualizowana w okresie wsparcia; musi wskazać, czy i jak stosuje się wymogi z zał. I cz. I pkt 2 oraz jak stosowane są wymogi obsługi podatności (cz. II). Dołączana do dokumentacji technicznej; brak zastosowania danego wymogu wymaga uzasadnienia. |
| 13(5) | **Należyta staranność** przy integrowaniu komponentów stron trzecich, "including when integrating components of free and open-source software that have not been made available on the market in the course of a commercial activity". |
| 13(6) | Po wykryciu podatności w komponencie (także open source) - **zgłosić ją podmiotowi wytwarzającemu lub utrzymującemu komponent**, usunąć zgodnie z cz. II zał. I; jeśli producent opracował poprawkę - **udostępnić kod/dokumentację** opiekunowi, w miarę możliwości w formacie czytelnym maszynowo. |
| 13(7) | Systematyczne dokumentowanie aspektów cyberbezpieczeństwa, w tym znanych podatności i informacji od stron trzecich; aktualizacja oceny ryzyka. |
| 13(8) | Skuteczna obsługa podatności przez **okres wsparcia**. Okres ma odzwierciedlać oczekiwany czas użytkowania (rozsądne oczekiwania użytkowników, charakter produktu, prawo UE; opcjonalnie okresy wsparcia konkurencji, dostępność środowiska, okresy wsparcia kluczowych komponentów). **"the support period shall be at least five years. Where the product ... is expected to be in use for less than five years, the support period shall correspond to the expected use time."** Informacje użyte do ustalenia okresu - do dokumentacji technicznej. Wymagana polityka CVD. |
| 13(9) | Każda aktualizacja bezpieczeństwa udostępniona w okresie wsparcia pozostaje dostępna **min. 10 lat** od wydania lub przez resztę okresu wsparcia (dłuższe z nich). |
| 13(10) | Przy kolejnych istotnie zmodyfikowanych wersjach oprogramowania można usuwać podatności (cz. II pkt 2) tylko w ostatniej wersji, jeśli użytkownicy poprzednich mają do niej dostęp **bezpłatnie** i bez dodatkowych kosztów dostosowania środowiska. |
| 13(11) | Publiczne archiwa starych wersji dozwolone, z jasną informacją o ryzyku. |
| 13(12) | Dokumentacja techniczna (art. 31) przed wprowadzeniem do obrotu, procedura oceny zgodności (art. 32), deklaracja zgodności UE (art. 28), oznakowanie CE (art. 30). |
| 13(13) | Przechowywanie dokumentacji technicznej i deklaracji **min. 10 lat** lub przez okres wsparcia (dłuższe). |
| 13(15)-(16) | Identyfikacja produktu (typ/wersja/numer), dane kontaktowe producenta. |
| 13(17) | **Pojedynczy punkt kontaktowy** dla użytkowników (m.in. do zgłaszania podatności), nie może ograniczać się do narzędzi automatycznych. |
| 13(18) | Informacje i instrukcje z zał. II, dostępne min. 10 lat lub przez okres wsparcia. |
| 13(19) | **Data końca okresu wsparcia** (min. miesiąc i rok) jasno podana w momencie zakupu; jeśli technicznie wykonalne - powiadomienie użytkownika o końcu wsparcia. |
| 13(20) | Kopia deklaracji zgodności UE lub uproszczona deklaracja z adresem URL pełnej. |
| 13(21)-(23) | Działania naprawcze, współpraca z organami nadzoru rynku, informowanie o zaprzestaniu działalności. |
| 13(24) | Komisja **może** aktem wykonawczym określić format i elementy SBOM. |
| 13(25) | ADCO może przeprowadzić unijną ocenę zależności; organy mogą żądać SBOM. |

Wytyczne Komisji o okresie wsparcia (C/2026/6013, rozdz. 5, pkt 125-131) [P]:
- 5 lat to "safeguard", **nie domyślna wartość**: "A support period of five years is therefore not to be considered as the default for all products" (pkt 126). Produkty używane dłużej powinny mieć dłuższe wsparcie (motyw 60).
- Dla oprogramowania wydawanego iteracyjnie: **każda istotnie zmodyfikowana wersja wprowadzana do obrotu musi mieć zadeklarowany okres wsparcia** zgodny z art. 13(8) (pkt 128, 131). Jednak dzięki art. 13(10) producent może przestać łatać starsze wersje, gdy użytkownicy mogą bezpłatnie przejść na nowszą (pkt 129-131; przykład 53 - oprogramowanie enterprise z wydaniami co kilka miesięcy).
- "Dodatkowe koszty" w rozumieniu art. 13(10) to np. zakup nowego sprzętu lub fundamentalne zmiany infrastruktury, a **nie** zwykły wysiłek operacyjny (testy, konfiguracja, aktualizacja zależności) (pkt 130).
- Nadal obowiązują pozostałe wymogi cz. II (polityka CVD, kanał zgłoszeń) i art. 14.

Wytyczne o należytej staranności (rozdz. 7.3, pkt 167-173) [P]: producent ma ustalić, czego produkt wymaga od komponentu (np. kryptografia, mechanizm aktualizacji) i w sposób oparty na ryzyku zweryfikować, że komponent to spełnia; dowodem może być dokumentacja dostawcy, dokumentacja zgodności lub własne testy.

Wytyczne o zgłaszaniu do opiekuna komponentu (rozdz. 9.2.1, pkt 222-229) [P]:
- zgłasza się tylko w odniesieniu do **wersji komponentu, którą producent integruje**;
- **nie trzeba** zgłaszać, jeśli można potwierdzić, że opiekun już wie (sprawdzić bazy podatności, advisories, issue trackery - unikać duplikatów);
- tylko podatności w samym komponencie, nie wynikające z integracji;
- nie trzeba zgłaszać, gdy komponent nie ma opiekuna (zalecane inne kanały, np. listy mailingowe, publiczne rekordy);
- poprawkę udostępnić w formie zgodnej z licencją komponentu; nie ma obowiązku, by opiekun ją przyjął.

Wytyczne o "znanych podatnościach możliwych do wykorzystania" (pkt 230-237) [P]: podatność jest "znana", gdy jest w publicznych bazach (np. EUVD, inne "prominent" bazy), gdy producent dowiedział się o niej niepublicznie (CVD, własne testy, w tym narzędzia AI) albo gdy została szeroko opisana w mediach. Decyzja o wydaniu produktu z nową podatnością jest oparta na ryzyku (severity, exploitability, wpływ).

Wytyczne o "effective and regular tests" (pkt 238-240) [P]: nie oznacza mechanicznego powtarzania tych samych testów; oznacza regularny przegląd, czy nowe zagrożenia/podatności wymagają nowych testów, i ich wykonanie (np. regresja).

### 1.4. Art. 14 - zgłaszanie [P]

Definicja (art. 3 pkt 42): "'actively exploited vulnerability' means a vulnerability for which there is reliable evidence that a malicious actor has exploited it in a system without permission of the system owner".

**A. Aktywnie wykorzystywana podatność (art. 14(1)-(2))** - zgłoszenie jednocześnie do CSIRT-koordynatora i ENISA, przez Single Reporting Platform:

| Etap | Termin | Minimalna treść |
|---|---|---|
| Wczesne ostrzeżenie | bez zbędnej zwłoki, **max 24 h** od uzyskania wiedzy | wskazanie państw członkowskich, w których produkt jest udostępniony (jeśli wiadomo) |
| Zgłoszenie podatności | **max 72 h** od uzyskania wiedzy | ogólne informacje o produkcie, charakter exploita i podatności, podjęte środki naprawcze/łagodzące, środki dla użytkowników, ocena wrażliwości informacji |
| Raport końcowy | **najpóźniej 14 dni po udostępnieniu środka naprawczego lub łagodzącego** | (i) opis podatności z severity i wpływem, (ii) informacje o złośliwym aktorze (jeśli dostępne), (iii) szczegóły aktualizacji bezpieczeństwa / środków naprawczych |

**B. Poważny incydent mający wpływ na bezpieczeństwo produktu (art. 14(3)-(5))**:

| Etap | Termin | Minimalna treść |
|---|---|---|
| Wczesne ostrzeżenie | **max 24 h** | czy podejrzenie działania bezprawnego lub złośliwego; państwa członkowskie |
| Zgłoszenie incydentu | **max 72 h** | charakter incydentu, wstępna ocena, środki podjęte i dla użytkowników, wrażliwość |
| Raport końcowy | **w ciągu 1 miesiąca od zgłoszenia 72 h** | szczegółowy opis z severity i wpływem, typ zagrożenia lub przyczyna źródłowa, zastosowane i trwające środki łagodzące |

Incydent jest "poważny", gdy (a) wpływa lub może wpłynąć na zdolność produktu do ochrony dostępności, autentyczności, integralności lub poufności wrażliwych/ważnych danych lub funkcji, albo (b) doprowadził lub może doprowadzić do wprowadzenia/wykonania złośliwego kodu w produkcie lub w systemach użytkownika (art. 14(5)).

Inne:
- CSIRT może zażądać raportu pośredniego (art. 14(6)).
- Właściwy CSIRT: państwo **głównej siedziby** w UE = gdzie zapadają przeważnie decyzje o cyberbezpieczeństwie produktów; gdy nie da się ustalić - państwo z największą liczbą pracowników (art. 14(7)).
- **Informowanie użytkowników (art. 14(8))**: po uzyskaniu wiedzy producent informuje użytkowników dotkniętych (i w razie potrzeby wszystkich) o podatności/incydencie i środkach zaradczych, "where appropriate in a structured, machine-readable format that is easily automatically processable". Jeśli tego nie zrobi, może to zrobić CSIRT. Wytyczne (pkt 219-221): stosować proporcjonalnie, nie oznacza obowiązku publicznego ujawnienia szczegółów; można ograniczyć do dotkniętych klientów.
- **Moment "uzyskania wiedzy"** (wytyczne pkt 211-215): gdy po wstępnej ocenie producent ma "reasonable degree of certainty", że podatność jest aktywnie wykorzystywana lub wystąpił poważny incydent; wstępną ocenę trzeba przeprowadzić niezwłocznie. Zharmonizowane z NIS2 (rozp. wyk. 2024/2690, motyw 31) i wytycznymi EROD 9/2022.
- **Komponenty stron trzecich** (wytyczne pkt 218): aktywnie wykorzystywaną podatność pochodzącą z komponentu trzeciego producent zgłasza. Jeśli jednak podatność w komponencie (i) nie jest możliwa do wykorzystania w produkcie (np. kod nieosiągalny) lub (ii) nie została wykorzystana w produkcie, **nie podlega obowiązkowemu zgłoszeniu** (może być zgłoszona dobrowolnie z art. 15), ale nadal obowiązuje obsługa z cz. II zał. I i zgłoszenie do opiekuna z art. 13(6).
- Akt delegowany dot. opóźniania rozpowszechniania zgłoszeń przez CSIRT (art. 14(9), art. 16(2)): przyjęty 11.12.2025 (strona Komisji, aktualizacja 23.11.2026, https://digital-strategy.ec.europa.eu/en/policies/cra-reporting) [P]; opublikowany jako **Rozporządzenie delegowane (UE) 2026/881**, Dz.U. L 20.4.2026 - https://eur-lex.europa.eu/eli/reg_del/2026/881/oj [W - numer i data z wyników wyszukiwania wskazujących EUR-Lex; pełnego tekstu nie czytałem].
- Akt wykonawczy o formacie i procedurach zgłoszeń (art. 14(10)): **nie znalazłem informacji o przyjęciu** [N].

**Single Reporting Platform (ENISA) - stan na 3.12.2026** [P]
- Uruchomiona **11.09.2026** w wersji "initial operating capability" - https://www.enisa.europa.eu/news/the-cra-single-reporting-platform-is-launched (11.09.2026). Portal: https://portal.cra-srp.enisa.europa.eu/
- Strona SRP (https://www.enisa.europa.eu/topics/product-security/single-reporting-platform-srp): **1.12.2026 platforma zaktualizowana do wersji 1.5**; dokumentacja w trakcie aktualizacji (AR User Manual z 2026-09, glosariusz pól, FAQ, factsheet, T&C v1.0 z 10.09.2026). Wcześniejsza wersja 1.2.1 z 20.10.2026 wynika tylko z wyniku wyszukiwania [W].
- FAQ (aktualizacja 17.11.2026, https://www.enisa.europa.eu/topics/product-security/single-reporting-platform-srp/frequently-asked-questions):
  - logowanie przez **EU Login z obowiązkowym MFA**; rola "Assigned Representative" (AR): 1 główny AR + do 20 dodatkowych na producenta; główny AR wybiera CSIRT-koordynatora; weryfikację prowadzi CSIRT, a zgłaszać można w trakcie weryfikacji;
  - etapy: Early Warning (24 h), 72-hour Notification, Final Report (14 dni po środku naprawczym dla AEV; 1 miesiąc po 72 h dla SI); część pól wymagana dopiero w późniejszych etapach;
  - przykładowe pola: dla AEV - **CVE ID, EUVD ID (jeśli dostępne), severity i impact, informacje o złośliwym aktorze**; dla SI - charakter incydentu, środki łagodzące, prawdopodobne zagrożenie/przyczyna. Pełna lista pól jest w "SRP Glossary" (nie czytałem jej treści - [N] co do kompletnej listy pól);
  - **brak API** w wersji początkowej - tylko interfejs WWW; API "may be considered in a future phase";
  - **zgłoszenia dobrowolne (art. 15) jeszcze niedostępne**;
  - tylko język angielski;
  - licznik 72 h liczony obecnie od złożenia Early Warning (ENISA zapowiada zmianę tej logiki);
  - ENISA jako CNA może pomóc nadać CVE; może dodać zgłoszone, publicznie znane podatności do EUVD.
- Lista CSIRT-koordynatorów (aktualizacja 10.09.2026): dla **Polski** wskazano https://cert.pl/en/cvd/ (nazwy CSIRT na stronie brak; [I] w praktyce CERT Polska / CSIRT NASK) - https://www.enisa.europa.eu/topics/product-security/single-reporting-platform-srp/list-of-csirts-designated-as-coordinators

Europejska baza podatności EUVD (ENISA, NIS2 art. 12(2)): uruchomiona w maju 2025 (komunikat Komisji 13.05.2025) - https://digital-strategy.ec.europa.eu/en/news/eu-launches-european-vulnerability-database-boost-its-digital-security [P].

[I] Wniosek dla produktu: skoro SRP nie ma API, narzędzie może przygotowywać pakiet danych do ręcznego wklejenia (szablon 24 h / 72 h / raport końcowy, liczniki terminów, CVE/EUVD ID, lista państw członkowskich, informacja o środkach dla użytkowników) i śledzić terminy; automatyczne wysyłanie nie jest dziś możliwe.

### 1.5. Załącznik I [P]

**Część I - wymagania dotyczące właściwości produktu** (pkt 1: odpowiedni poziom bezpieczeństwa wg ryzyka; pkt 2, "where applicable", na podstawie oceny ryzyka):
(a) bez znanych podatności możliwych do wykorzystania; (b) bezpieczna konfiguracja domyślna z możliwością resetu; (c) możliwość usuwania podatności przez aktualizacje, w tym domyślnie włączone automatyczne aktualizacje bezpieczeństwa z opt-out, powiadomieniem i możliwością odroczenia; (d) ochrona przed nieuprawnionym dostępem (uwierzytelnianie, zarządzanie tożsamością/dostępem) i raportowanie prób; (e) poufność danych (szyfrowanie at rest / in transit); (f) integralność danych, poleceń, programów, konfiguracji; (g) minimalizacja danych; (h) dostępność funkcji podstawowych, odporność na DoS; (i) minimalizacja negatywnego wpływu na inne urządzenia/sieci; (j) ograniczenie powierzchni ataku; (k) mechanizmy ograniczania skutków exploitów; (l) rejestrowanie i monitorowanie istotnej aktywności (z opt-out); (m) trwałe, bezpieczne usunięcie danych i ustawień oraz bezpieczny transfer danych.

**Część II - wymagania dotyczące obsługi podatności** (producent ma):
1. identyfikować i dokumentować podatności i komponenty, m.in. przez **SBOM "in a commonly used and machine-readable format covering at the very least the top-level dependencies"**;
2. usuwać podatności **"without delay"** w odniesieniu do ryzyka, m.in. przez aktualizacje bezpieczeństwa; gdy technicznie możliwe - **aktualizacje bezpieczeństwa oddzielnie od funkcjonalnych**;
3. stosować skuteczne i regularne testy i przeglądy bezpieczeństwa;
4. po udostępnieniu aktualizacji - **publicznie ujawniać informacje o naprawionych podatnościach** (opis, identyfikacja produktu, wpływ, severity, instrukcje naprawy); w uzasadnionych przypadkach można opóźnić publikację do czasu, aż użytkownicy będą mogli zainstalować poprawkę;
5. wdrożyć i egzekwować **politykę CVD** (coordinated vulnerability disclosure);
6. ułatwiać wymianę informacji o podatnościach (także w komponentach trzecich), w tym **adres kontaktowy do zgłaszania podatności**;
7. zapewnić mechanizmy **bezpiecznej dystrybucji aktualizacji**, a dla aktualizacji bezpieczeństwa - gdzie stosowne - automatycznej;
8. rozpowszechniać dostępne aktualizacje bezpieczeństwa bez zwłoki i **bezpłatnie** (chyba że inaczej uzgodniono z użytkownikiem biznesowym dla produktu szytego na miarę), z komunikatami doradczymi (advisory).

Uwaga: CRA nie określa liczbowych terminów naprawy (tylko "without delay" i "in relation to the risks") [P]. Terminy liczbowe pochodzą z praktyki/umów (sekcja 5).

### 1.6. Załącznik II - informacje dla użytkownika [P]

Minimum: (1) dane producenta; (2) **pojedynczy punkt kontaktowy do zgłaszania podatności i miejsce polityki CVD**; (3) identyfikacja produktu; (4) przeznaczenie, środowisko bezpieczeństwa, funkcje, właściwości bezpieczeństwa; (5) znane/przewidywalne okoliczności prowadzące do istotnego ryzyka; (6) URL deklaracji zgodności UE; (7) **rodzaj wsparcia technicznego i data końca okresu wsparcia**; (8) instrukcje: bezpieczne uruchomienie i użytkowanie, wpływ zmian na bezpieczeństwo danych, instalacja aktualizacji, bezpieczne wycofanie z użytku i usunięcie danych, wyłączenie automatycznych aktualizacji, informacje dla integratora; (9) **jeśli producent zdecyduje się udostępnić SBOM użytkownikowi** - gdzie jest dostępny (czyli udostępnienie SBOM klientowi jest dobrowolne).

### 1.7. Załącznik VII - dokumentacja techniczna [P]

1. ogólny opis: przeznaczenie, **wersje oprogramowania istotne dla zgodności**, (sprzęt: zdjęcia), informacje z zał. II;
2. opis projektu, rozwoju i produkcji oraz **procesów obsługi podatności**: architektura systemu (jak komponenty się łączą), specyfikacja procesów obsługi podatności **"including the software bill of materials, the coordinated vulnerability disclosure policy, evidence of the provision of a contact address ... and a description of the technical solutions chosen for the secure distribution of updates"**, procesy produkcji i monitorowania oraz ich walidacja;
3. ocena ryzyka cyberbezpieczeństwa (art. 13), w tym jak stosowane są wymogi cz. I zał. I;
4. informacje użyte do ustalenia okresu wsparcia;
5. lista zastosowanych norm zharmonizowanych / wspólnych specyfikacji / schematów certyfikacji, a w ich braku opis rozwiązań i innych specyfikacji technicznych;
6. **raporty z testów** weryfikujących zgodność produktu i procesów obsługi podatności z cz. I i II;
7. kopia deklaracji zgodności UE;
8. SBOM - na uzasadniony wniosek organu nadzoru rynku.

### 1.8. Ocena zgodności, deklaracja UE, CE [P]

- Art. 32(1) - dowolna procedura dla produktów domyślnych: **moduł A** (kontrola wewnętrzna), **B+C** (badanie typu UE + zgodność z typem), **H** (pełne zapewnienie jakości), lub europejski schemat certyfikacji (art. 27(9)).
- **Ważne klasy I** (art. 32(2)): moduł A możliwy tylko przy pełnym zastosowaniu norm zharmonizowanych / wspólnych specyfikacji / certyfikacji min. "substantial"; inaczej B+C lub H.
- **Ważne klasy II** (art. 32(3)): B+C, H lub certyfikacja min. "substantial".
- **Krytyczne** (art. 32(4), art. 8): europejski certyfikat, jeśli Komisja przyjmie akt delegowany; w przeciwnym razie jak klasa II.
- FOSS w kategoriach z zał. III może użyć procedur z ust. 1, jeśli dokumentacja techniczna jest publiczna (art. 32(5)).
- Lista kategorii (zał. III/IV) i opisy techniczne: zał. III kl. I (19 kategorii, m.in. IAM/PAM, przeglądarki, menedżery haseł, antymalware, VPN, network management, SIEM, boot managery, PKI, interfejsy sieciowe, systemy operacyjne, routery/modemy/przełączniki, mikroprocesory/mikrokontrolery/ASIC/FPGA z funkcjami bezpieczeństwa, asystenci smart home, produkty smart home z funkcjami bezpieczeństwa, zabawki połączone, wearables); kl. II (hipernadzorcy i runtime'y kontenerów, firewalle/IDS/IPS, mikroprocesory i mikrokontrolery odporne na manipulacje); zał. IV (urządzenia z "security boxes", bramki inteligentnych liczników, karty inteligentne / secure elements). Opisy techniczne: **Rozp. wyk. (UE) 2025/2392** (patrz 1.2).
- **Deklaracja zgodności UE** (art. 28, zał. V): identyfikacja produktu, producent, oświadczenie o wyłącznej odpowiedzialności, przedmiot, zgodność z prawodawstwem, normy/specyfikacje, jednostka notyfikowana (jeśli dotyczy), podpis. Uproszczona deklaracja (zał. VI) z adresem URL pełnej.
- **CE dla oprogramowania** (art. 30(1)): "For products with digital elements which are in the form of software, the CE marking shall be affixed either to the EU declaration of conformity ... or on the website accompanying the software product." Numer jednostki notyfikowanej przy module H (art. 30(4)).
- **Domniemanie zgodności** (art. 27(1)) tylko z normami zharmonizowanymi, których referencje opublikowano w Dz.U. UE.

### 1.9. Steward open source [P]

- Definicja (art. 3 pkt 14): osoba prawna, inna niż producent, która systematycznie i w sposób trwały wspiera rozwój konkretnych produktów FOSS przeznaczonych do działalności komercyjnej i zapewnia ich żywotność (np. fundacje).
- Obowiązki (art. 24): udokumentowana w sposób weryfikowalny polityka cyberbezpieczeństwa (obsługa podatności, wspieranie dobrowolnego raportowania), współpraca z organami nadzoru rynku, zgłaszanie aktywnie wykorzystywanych podatności (art. 14(1)) w zakresie udziału w rozwoju oraz incydentów dotyczących infrastruktury stewarda (art. 14(3), (8)) - od **11.12.2027**.
- Administracyjne kary pieniężne nie mają zastosowania do "any infringement of this Regulation by open-source software stewards" (art. 64(10)(b)) [P].
- Wytyczne Komisji, rozdz. 3 (pkt o FOSS, monetyzacji, darowiznach, stewardach) - szczegółowo w C/2026/6013 s. 11-21.

### 1.10. Wytyczne Komisji do CRA [P]

- **Komunikat Komisji C/2026/6013** "Commission guidance on the application of Regulation (EU) 2024/2847". Ogłoszenie przez Komisję: **27.07.2026** (https://digital-strategy.ec.europa.eu/en/library/commission-publishes-new-guidance-support-timely-cyber-resilience-act-implementation). Publikacja w Dz.U. C: **17.11.2026**, ELI http://data.europa.eu/eli/C/2026/6013/oj (EUR-Lex: https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=OJ:C_202606013). 61 stron, niewiążące.
- Projekt był konsultowany wcześniej w 2026 r. (Orrick podaje 3.03.2026 - [W]: https://www.orrick.com/en/Insights/2026/09/EU-Cyber-Resilience-Act-New-Guidance-Clarifies-Scope-Reporting).
- Zawartość: zakres (wprowadzenie do obrotu, oprogramowanie jako produkt, produkty sprzed CRA), FOSS i stewardzi, istotna modyfikacja i części zamienne, **okres wsparcia** (rozdz. 5), produkty ważne i krytyczne, ocena ryzyka i należyta staranność, **RDPS** (rozdz. 8), **raportowanie** (9.1), obsługa podatności (9.2). Kluczowe tezy streszczone w 1.3 i 1.4.
- Strona Komisji o raportowaniu odsyła też do "Section 5 of the Commission FAQs" - FAQ nie czytałem [N].

### 1.11. Akty delegowane i wykonawcze - stan

| Akt | Podstawa | Stan | Pewność |
|---|---|---|---|
| Opisy techniczne kategorii ważnych i krytycznych | art. 7(4) | **Rozp. wyk. (UE) 2025/2392** z 28.11.2025, Dz.U. L 1.12.2025 | [P] |
| Warunki opóźniania rozpowszechniania zgłoszeń przez CSIRT | art. 14(9) | przyjęty 11.12.2025; **Rozp. del. (UE) 2026/881**, Dz.U. L 20.4.2026 | [P] przyjęcie / [W] numer |
| Format i elementy SBOM | art. 13(24) | brak informacji o przyjęciu lub projekcie | [N] |
| Format i procedury zgłoszeń | art. 14(10) | brak informacji o przyjęciu | [N] |
| Certyfikacja produktów krytycznych | art. 8(1) | brak informacji o przyjęciu | [N] |
| Wymogi minimalnego okresu wsparcia dla kategorii | art. 13(8) | brak informacji | [N] |
| Wniosek normalizacyjny M/606 | art. 27 | decyzja wykonawcza C(2025) 618 z 3.02.2025; zaakceptowany przez CEN/CENELEC/ETSI 3.04.2025 (https://www.cencenelec.eu/news-events/news/2025/newsletter/ots-62-cra/); **zmiana C(2026) 7861 z 10.11.2026** przesuwająca terminy | [P] akceptacja / [W] szczegóły zmiany |

### 1.12. Normy zharmonizowane (CEN/CENELEC JTC 13 WG 9 i ETSI) - stan

- **Żadna norma zharmonizowana do CRA nie jest jeszcze przywołana w Dz.U. UE** (wg IBF Solutions, aktualizacja 3.12.2026 - https://www.ibf-solutions.com/en/news-and-knowledge/technical-papers-and-news-on-ce-marking/current-status-of-standardisation-for-the-cyber-resilience-act; i cyberresilienceact.eu 18.11.2026) [W]. Nie znalazłem żadnej publikacji w Dz.U. przeczącej temu.
- Seria EN 40000 (horyzontalne):
  - **EN 40000-1-1** (słownik) i **EN 40000-1-2** (zasady, zarządzanie ryzykiem produktu, czynności w cyklu życia; pokrywa zał. I cz. I pkt 1): ratyfikowane 2.11.2026, opublikowane przez CEN 18.11.2026; wg IBF "there are currently no plans for Part 1-2" do przywołania jako zharmonizowana [W]. Digital Policy Alert podaje wejście w życie na poziomie krajowym 31.05.2027 [W].
  - **EN 40000-1-3** (obsługa podatności; **pokrywa zał. I cz. II**): FprEN 40000-1-3:2026, etap 50.20 (głosowanie formalne rozpoczęte) **19.11.2026** wg genorma.com [W]; ankieta publiczna 19.12.2025-15.02.2026 wg portalu LT [W]. Oczekiwana jako horyzontalna norma dająca domniemanie zgodności dla cz. II [W]. Zakres potwierdzony w slajdach CEN-CENELEC z 5.03.2026 [P]: https://www.cencenelec.eu/media/CEN-CENELEC/Events/Webinars/2026/2026-03-05_cra_unlocked_pt2_stan4cr_slides.pdf
  - **EN 40000-1-4** (ogólne wymagania bezpieczeństwa / zabezpieczenia): termin dostarczenia 30.10.2027 [W].
- Terminy M/606 po zmianie C(2026) 7861 (10.11.2026) wg cyberresilienceact.eu [W]: normy horyzontalne typu A i obsługa podatności (typ B) - pierwotnie 30.08.2026, teraz **30.11.2026**; normy wertykalne typu C - pierwotnie 30.10.2026, teraz **31.01.2027**. Zmiana jest warunkowa - europejskie organizacje normalizacyjne mogą ją odrzucić w ciągu miesiąca (ok. 10.12.2026). Próbowałem zweryfikować dokument Komisji (https://ec.europa.eu/transparency/documents-register/api/files/C(2026)7861_0/de00000001090398) - PDF istnieje, datowany metadanymi 10.11.2026, ale nie udało mi się wyodrębnić treści [N co do konkretnych dat].
- Normy wertykalne: prEN 50770-1...-6 (CENELEC, m.in. firewalle/IDS/IPS, network management, interfejsy sieciowe, VPN, routery/przełączniki, SIEM) i 17 projektów ETSI EN 304 xxx (ankieta publiczna od sierpnia 2026) [W - IBF].
- [I] Dla narzędzia SDLC (produkt domyślny) normy wertykalne raczej nie będą miały zastosowania; kluczowe będą EN 40000-1-2 (proces/ryzyko) i EN 40000-1-3 (obsługa podatności), ewentualnie 1-4.

### 1.13. Kary [P]

Art. 64: naruszenie zał. I oraz art. 13 i 14 - do **15 mln EUR lub 2,5%** światowego rocznego obrotu (wyższa kwota); inne obowiązki (m.in. art. 28, 30, 31, 32) - do 10 mln EUR lub 2%; nieprawdziwe informacje dla organów - do 5 mln EUR lub 1%. Sankcje ustalają państwa członkowskie.

Art. 64(10) - "By way of derogation from paragraphs 3 to 9" kary nie stosuje się do: (a) mikro- i małych przedsiębiorstw za niedotrzymanie terminu **wczesnego ostrzeżenia 24 h** (art. 14(2)(a) i 14(4)(a)); (b) stewardów open source. [P] (Uwaga: przepis odwołuje się do ust. 3-9, choć kary za art. 14 są w ust. 2 - [I] intencja zwolnienia jest jasna, ale zakres warto potwierdzić z prawnikiem.)

### 1.14. Digital Omnibus [W]/[N]

Komisja zaproponowała w listopadzie 2025 r. "Digital Omnibus" z jednolitym punktem zgłaszania incydentów (Single Entry Point, budowany przez ENISA na bazie SRP z CRA). W dokumentach Rady z wiosny 2026 r. był w negocjacjach, a prezydencja sugerowała zastąpienie go "single information point". **Nie znalazłem przyjętego tekstu ani zmian materialnych w CRA** (np. https://data.consilium.europa.eu/doc/document/WK-6156-2026-INIT/en/pdf, https://cm.twobirds.com/en/insights/2025/digital-omnibus-package-single-eu-harmonised-incident-reporting-regime-across-cyber-and-data-protect). Status do sprawdzenia w procedurze 2025/0360(COD).

---

## 2. SBOM, VEX, CSAF

### 2.1. Minimalne elementy SBOM

**CRA** [P]: SBOM w "commonly used and machine-readable format", co najmniej zależności najwyższego poziomu (zał. I cz. II pkt 1); część dokumentacji technicznej (zał. VII pkt 2(b)); udostępnienie użytkownikowi dobrowolne (zał. II pkt 9). Format i elementy może określić akt wykonawczy (art. 13(24)) - nieprzyjęty [N].

**NTIA 2021 "The Minimum Elements For a Software Bill of Materials"** (12.07.2021) - https://www.ntia.gov/report/2021/minimum-elements-software-bill-materials-sbom [P - dokument historyczny, znany; nie otwierałem go ponownie]: pola danych - supplier name, component name, version, other unique identifiers, dependency relationship, author of SBOM data, timestamp; wsparcie automatyzacji (SPDX, CycloneDX, SWID); praktyki - frequency, depth, known unknowns, distribution and delivery, access control, accommodation of mistakes.

**CISA "2026 Minimum Elements for a Software Bill of Materials (SBOM)"** - opublikowane **29.07.2026** (wersja 2.1), zastępuje NTIA 2021 [P]. Projekt "2025 Minimum Elements" był wersją 2.0 z 22.08.2025 (konsultacje do 3.10.2025). Kopia TLP:CLEAR: https://www.ic3.gov/CSA/2026/260729.pdf ; strona CISA dla wersji 2025: https://www.cisa.gov/resources-tools/resources/2025-minimum-elements-software-bill-materials-sbom
- Współautorzy: CISA, NSA, FBI, ASD's ACSC, Cyber Centre (CA), NÚKIB, ANSSI, **BSI**, CERT-In, ACN, METI, NCO, NIS/NCSC (KR), KISA, NCSC-NL, NCSC-NZ, **NASK (Polska)**, NBU.
- **Nowe elementy**: SBOM Author Signature, SBOM Data Format Name, SBOM Data Format Version, SBOM Generation Context, SBOM Tool Name, SBOM Tool Version, SBOM Version, **Component Hash Value**, **Component Hash Algorithm**, **Component License**.
- **Istotnie zmienione**: SBOM Author, Component Identifiers (min. jeden identyfikator przetwarzalny maszynowo, np. PURL/CPE), Component Producer (zamiast "Supplier Name"), Component Version, Accommodation of Updates to SBOM Data, Coverage, Explicitly Identifying Unknown Information, Machine-Processable Data.
- **Drobne zmiany**: SBOM Timestamp, Component Name, Component Dependency Relationship, Distribution and Delivery, Frequency. Usunięto element "Access Controls" (włączony do Distribution and Delivery).
- Dotyczy całego oprogramowania, w tym SaaS i AI (z możliwymi elementami dodatkowymi; osobne wytyczne G7 "SBOM for AI - Minimum Elements" z maja 2026).

**BSI TR-03183-2 "Software Bill of Materials (SBOM)" - wersja 2.1.0 z 20.08.2025** (najnowsza obowiązująca) [P]: https://www.bsi.bund.de/dok/TR-03183-en ; PDF: https://www.bsi.bund.de/SharedDocs/Downloads/EN/BSI/Publications/TechGuidelines/TR03183/BSI-TR-03183-2_v2_1_0.pdf
- Na stronie BSI w archiwum jest plik "v2_2_0", ale opisany jako "Version 1.1 (outdated)" - po pobraniu zawiera historię tylko do v1.1; **nie istnieje opublikowana v2.2.0** [P/I].
- Formaty: JSON lub XML, **CycloneDX >= 1.6** lub **SPDX >= 3.0.1**, tylko oficjalnie wydane wersje specyfikacji.
- Głębokość: rekurencyjne rozwiązywanie zależności dla każdego komponentu w zakresie dostawy, co najmniej do pierwszego komponentu spoza zakresu dostawy (który musi być "zidentyfikowany"). Osobny SBOM dla każdej wersji oprogramowania. **SBOM nie może zawierać informacji o podatnościach** (od tego jest VEX/CSAF).
- Pola wymagane dla SBOM: Creator of the SBOM (e-mail lub URL), Timestamp. Dodatkowe (jeśli istnieją): SBOM-URI.
- Pola wymagane dla komponentu: Component creator (e-mail lub URL), Component name, Component version (SemVer/CalVer; gdy brak - data modyfikacji pliku RFC 3339), Filename, **Dependencies** (z oznaczeniem kompletności), **Distribution licences**, **Hash value of the deployable component (SHA-512)**, Executable property, Archive property, Structured property.
- Dodatkowe (jeśli istnieją): Source code URI, URI of the deployable form, Other unique identifiers (CPE, PURL), Original licences. Opcjonalne: Effective licence, hash kodu źródłowego.
- Licencje: identyfikatory/wyrażenia SPDX; dalej ScanCode LicenseDB; w ostateczności LicenseRef-.
- BSI publikuje własną taksonomię właściwości CycloneDX (GitHub).
- TR-03183 część 3 (obsługa zgłoszeń podatności) - wersja 1.0.0 [P, ze strony BSI].

**ENISA "SBOM Adoption State of Play - 2026"** (czerwiec 2026) [P]: https://www.enisa.europa.eu/sites/default/files/2026-06/SBOM%20Adoption%20State%20of%20Play%202026.pdf - 44% respondentów używa CycloneDX, 29% SPDX, 11% brak standardu, 17% format własny; 78% rozpoczęło wdrożenie SBOM; główne bariery: kompletność SBOM (62%), jakość danych (37%), dopasowanie podatności. Raport przywołuje wymóg TR-03183-2 (CycloneDX 1.6+ / SPDX 3.0.1+).

### 2.2. Formaty SBOM

**CycloneDX** (OWASP / Ecma TC54) [P]:
- 1.6 = **ECMA-424 1st edition (czerwiec 2024)**.
- **1.7 ogłoszona 21.10.2025** (https://cyclonedx.org/news/cyclonedx-v1.7-released): rozszerzenia CBOM (rodziny algorytmów, krzywe eliptyczne, gotowość PQC), "citations" (pochodzenie informacji), patenty/rodziny patentów. Strona Ecma podaje ECMA-424 2nd edition z grudnia 2025 (https://ecma-international.org/publications-and-standards/standards/ecma-424/) [W - z wyniku wyszukiwania]. Najnowszy tag repo specyfikacji: **1.7.2 (17.09.2026)** - https://github.com/CycloneDX/specification/releases [P].
- VEX w CycloneDX (schemat 1.7, `vulnerabilities[].analysis`) [P - odczyt schematu bom-1.7.schema.json]:
  - `state`: resolved, resolved_with_pedigree, exploitable, in_triage, false_positive, not_affected;
  - `justification`: code_not_present, code_not_reachable, requires_configuration, requires_dependency, requires_environment, protected_by_compiler, protected_at_runtime, protected_at_perimeter, protected_by_mitigating_control;
  - `response`: can_not_fix, will_not_fix, update, rollback, workaround_available.

**SPDX** (Linux Foundation) [P]:
- SPDX 2.2.1 = ISO/IEC 5962:2021. SPDX 3.0 (04.2024), **3.0.1 (17.12.2024) - najnowsze wydanie stabilne** (https://github.com/spdx/spdx-spec/releases).
- **SPDX 3.1-RC1 (24.01.2026)** - pre-release; brak wydania finalnego 3.1 na 3.12.2026 [P - GitHub releases; spdx.dev https://spdx.dev/spdx-3-1-ontology-and-schema-available-for-review/].
- ISO/IEC DIS 5962 ed. 2 (SPDX 3.0) - na etapie ankiety ISO; publikacji nie potwierdziłem [W/N] (https://www.iso.org/standard/93810.html).
- SPDX 3.x ma profile (Core, Software, Security, Licensing, Build, AI, Dataset itd.); profil Security pozwala wyrażać informacje VEX (statusy affected / not affected / fixed / under investigation) [I - z wiedzy o specyfikacji 3.0, nie weryfikowałem w tej sesji].

### 2.3. VEX

| Format | Statusy | Uzasadnienia "not affected" | Źródło |
|---|---|---|---|
| **OpenVEX v0.2.0** (najnowsza, tag z 22.08.2023) | not_affected, affected, fixed, under_investigation | component_not_present, vulnerable_code_not_present, vulnerable_code_not_in_execute_path, vulnerable_code_cannot_be_controlled_by_adversary, inline_mitigations_already_exist; not_affected wymaga justification lub impact_statement | https://github.com/openvex/spec/blob/main/OPENVEX-SPEC.md [P] |
| **CSAF VEX** (profil "VEX" w CSAF 2.0/2.1) | product_status: known_affected, known_not_affected, fixed, under_investigation (oraz first_affected, last_affected, first_fixed, recommended) | flagi: component_not_present, inline_mitigations_already_exist, vulnerable_code_cannot_be_controlled_by_adversary, vulnerable_code_not_in_execute_path, vulnerable_code_not_present | CSAF 2.1 CS01 [P] |
| **CycloneDX VEX** | state (6 wartości, patrz wyżej) | 9 wartości justification + response | schemat 1.7 [P] |

Uzasadnienia OpenVEX i flagi CSAF są identyczne (pochodzą z dokumentu CISA "Minimum Requirements for VEX"). CycloneDX ma własny, szerszy słownik [P/I].

### 2.4. CSAF jako format advisory [P]

- **CSAF 2.0** - OASIS Standard (listopad 2022); przyjęty jako **ISO/IEC 20153:2025** [W - komunikat OASIS, https://www.oasis-open.org/tag/csaf].
- **CSAF 2.1** - **Committee Specification 01 z 09.11.2026** (https://docs.oasis-open.org/csaf/csaf/v2.1/cs01/csaf-v2.1-cs01.html). To jeszcze **nie jest OASIS Standard** [P]. Profile w 2.1: CSAF Base, Security Incident Response, Informational Advisory, Security Advisory, VEX, Deprecated Security Advisory, Withdrawn, Superseded, Vulnerability Report.
- [I] CSAF dobrze pasuje do wymogów CRA: art. 14(8) ("structured, machine-readable format") i zał. I cz. II pkt 4 i 8 (publiczne ujawnianie naprawionych podatności, advisory). BSI promuje CSAF; TR-03183-3 dotyczy zgłoszeń podatności.

### 2.5. Narzędzia open source (wersje z GitHub Releases, stan 3.12.2026) [P - wersje; opis funkcji wg dokumentacji projektów]

| Narzędzie | Najnowsza wersja | Rola |
|---|---|---|
| **Syft** (Anchore) | v1.57.2 (16.11.2026) | generowanie SBOM z obrazów kontenerów, systemów plików, archiwów; CycloneDX i SPDX |
| **Grype** (Anchore) | v0.122.1 (18.11.2026) | skaner podatności obrazów/katalogów/SBOM; obsługa VEX (OpenVEX) |
| **cdxgen** (CycloneDX, repo cdxgen/cdxgen) | v13.9.0 (27.11.2026) | generator CycloneDX dla wielu ekosystemów (także CBOM, SaaSBOM) |
| **Trivy** (Aqua) | v0.77.0 (01.12.2026) | skaner podatności, misconfig, sekretów, licencji; generuje i skanuje SBOM (CycloneDX/SPDX); VEX |
| **OSV-Scanner** (Google) | v2.7.1 (09.11.2026) | skanowanie lockfile/SBOM/obrazów względem bazy OSV.dev |
| **Dependency-Track** (OWASP) | 5.2.2 (18.11.2026) | platforma ciągłej analizy SBOM (CycloneDX), polityki, VEX, portfel komponentów |

Uwaga: najnowsze tagi pochodzą z API GitHub `releases/latest`; cdxgen repo zostało przeniesione (CycloneDX/cdxgen przekierowuje do cdxgen/cdxgen).

---

## 3. SSDLC - ramy i co bywa dowodem

### 3.1. NIST SSDF [P]

- **SP 800-218 (SSDF v1.1), wydanie finalne 03.02.2022** - obowiązujące: https://csrc.nist.gov/pubs/sp/800/218/final
- **SP 800-218 Rev. 1 (SSDF v1.2) - initial public draft z 17.12.2025**, komentarze do 30.01.2026, przygotowany w związku z EO 14306: https://csrc.nist.gov/pubs/sp/800/218/r1/ipd ; https://csrc.nist.gov/news/2025/draft-ssdf-version-1-2. Strona publikacji SSDF (aktualizacja 06.10.2026) nadal pokazuje Rev. 1 jako **Draft** - wersji finalnej brak na 3.12.2026: https://csrc.nist.gov/projects/ssdf/publications
- SP 800-218A (profil dla GenAI) - final 26.07.2024.
- Grupy praktyk: **PO** (Prepare the Organization), **PS** (Protect the Software), **PW** (Produce Well-Secured Software), **RV** (Respond to Vulnerabilities).

### 3.2. OWASP SAMM [P/W]

- SAMM v2.0 opublikowany 01-02.2020 (https://owaspsamm.org/release-notes-v2/): 5 funkcji biznesowych (Governance, Design, Implementation, Verification, Operations), 15 praktyk bezpieczeństwa, każda w 2 strumieniach, 3 poziomy dojrzałości; model w YAML, SAMM Toolbox.
- Strona projektu OWASP wskazuje najnowszą wersję 2.2.0 (https://owasp.org/projects/samm) [W]; zmian 2.1/2.2 nie zweryfikowałem [N].

### 3.3. IEC 62443-4-1:2018 [P]

Wymagania procesowe bezpiecznego cyklu życia produktu (IACS), 8 praktyk (spis treści ISA: https://www.isa.org/getmedia/99afef02-46b1-4d75-9b46-4c4531fd1c34/isa-62443-4-1-toc.pdf):
1. Security management (SM), 2. Specification of security requirements (SR), 3. Secure by design (SD), 4. Secure implementation (SI), 5. Security verification and validation testing (SVV), 6. Management of security-related issues (DM), 7. Security update management (SUM), 8. Security guidelines (SG).
Edycja 1.0 (2018), przyjęta jako EN IEC 62443-4-1:2018 [W]. Prefiksy wymagań (SM, SR, SD, SI, SVV, DM, SUM, SG) - [I], zgodne z powszechnie stosowaną numeracją.

### 3.4. ISO/IEC 27034 (krótko) [P/W]

Seria "Application security": cz. 1 (przegląd i koncepcje, 2011), **cz. 2:2015 Organization Normative Framework** (ONF: biblioteka Application Security Controls, referencyjny model cyklu życia; potwierdzona przeglądem 2021 - https://www.iso.org/standard/55582.html), cz. 3:2018 (proces zarządzania bezpieczeństwem aplikacji, Application Normative Framework), dalsze części (protokoły i struktura danych ASC, studia przypadków, predykcja zapewnienia). Daty cz. 1, 5-7 podaję z wiedzy ogólnej [N].

### 3.5. OpenSSF Scorecard i SLSA [P]

- **OpenSSF Scorecard** - najnowsze wydanie **v5.7.0 (19.11.2026)**; 20 kontroli ocenianych 0-10: Binary-Artifacts, Branch-Protection, CI-Tests, CII-Best-Practices, Code-Review, Contributors, Dangerous-Workflow, Dependency-Update-Tool, Fuzzing, License, Maintained, Packaging, Pinned-Dependencies, SAST, SBOM, Security-Policy, Signed-Releases, Token-Permissions, Vulnerabilities, Webhooks (https://github.com/ossf/scorecard/blob/main/docs/checks.md). Wynik zbiorczy jest ważoną średnią wg ryzyka [W].
- **SLSA v1.2 - Approved**, ogłoszona w listopadzie 2025 (https://slsa.dev/blog/2025/11/announce-slsa-v1.2; dokładny dzień [N], źródło wtórne podaje 12.11.2025). Wsteczna zgodność z v1.1. Nowość: **Source Track**.
  - Build Track: **L0** brak gwarancji; **L1** "Provenance exists" (provenance pokazujące jak zbudowano pakiet); **L2** "Hosted build platform" (podpisane provenance generowane przez hostowaną platformę - ochrona przed manipulacją po buildzie); **L3** "Hardened builds" (izolacja buildów, sekrety podpisu niedostępne dla kroków użytkownika - ochrona przed manipulacją w trakcie buildu). https://slsa.dev/spec/v1.2/build-track-basics
  - Source Track: **L1** Version controlled; **L2** History & Provenance (ciągła, niezmienna historia, atestacje source provenance); **L3** Continuous technical controls; **L4** Two-party review. https://slsa.dev/spec/v1.2/source-requirements
  - Provenance: atestacja in-toto z `predicateType: https://slsa.dev/provenance/v1` (buildDefinition, runDetails); dla źródła - VSA `https://slsa.dev/verification_summary/v1`. https://slsa.dev/spec/v1.2/build-provenance

### 3.6. Co bywa "dowodem" przy ocenie zgodności z CRA [I]

CRA nie wymaga żadnej konkretnej ramy SSDLC ani certyfikatu (w module A producent sam ocenia zgodność). Dowody wynikają z zał. VII i art. 13. Praktyczne mapowanie (moja interpretacja, do weryfikacji z jednostką notyfikowaną / doradcą, gdy znane będą normy EN 40000-1-2/-1-3):

| Wymóg CRA | Typowy dowód | Rama pomocnicza |
|---|---|---|
| Ocena ryzyka (art. 13(2)-(3), zał. VII pkt 3) | model zagrożeń (np. STRIDE), rejestr ryzyk, mapowanie na zał. I cz. I z uzasadnieniem "nie dotyczy" | SSDF PO.1/PW.1, IEC 62443-4-1 SR/SD, EN 40000-1-2 |
| Należyta staranność komponentów (art. 13(5)) | polityka doboru zależności, wyniki SCA, Scorecard/OSV dla krytycznych zależności, ocena opiekunów | SSDF PW.4, PO.1.3, Scorecard |
| SBOM (zał. I cz. II pkt 1, zał. VII pkt 2b) | SBOM na każde wydanie (CycloneDX 1.6+/SPDX 3.0.1+), zgodny z TR-03183-2, wersjonowany, najlepiej podpisany/atestowany | TR-03183-2, CISA 2026 |
| Usuwanie podatności bez zwłoki (cz. II pkt 2) | procedura triage z SLA, metryki MTTR, historia zgłoszeń, VEX dla "not affected" | SSDF RV.1-RV.3, 62443-4-1 DM |
| Testy i przeglądy (cz. II pkt 3, zał. VII pkt 6) | raporty SAST/DAST/SCA/fuzzing/pentest, code review w PR, plan przeglądu testów wg nowych zagrożeń | SSDF PW.7-PW.8, 62443-4-1 SVV, SAMM Verification |
| Ujawnianie naprawionych podatności (cz. II pkt 4) | publiczne advisories (CSAF/GHSA), changelog bezpieczeństwa | CSAF 2.0, 62443-4-1 SUM |
| CVD + kontakt (cz. II pkt 5-6, zał. II pkt 2) | opublikowana polityka CVD, security.txt (RFC 9116), SECURITY.md, kanał zgłoszeń | ISO/IEC 29147 / 30111, BSI TR-03183-3 |
| Bezpieczna dystrybucja aktualizacji (cz. II pkt 7) | podpisane artefakty, provenance (SLSA L2/L3), weryfikacja podpisu po stronie klienta | SLSA, Sigstore, artifact attestations |
| Integralność łańcucha (zał. I cz. I pkt 2f, 2j) | ochrona gałęzi, wymagane review, podpisane commity/tagi, zasada najmniejszych uprawnień w CI | SLSA Source, Scorecard |
| Okres wsparcia (art. 13(8), zał. VII pkt 4) | uzasadnienie okresu, polityka EOL, data końca w ofercie | wytyczne Komisji rozdz. 5 |
| Raportowanie (art. 14) | runbook PSIRT, rejestr zgłoszeń z timestampami "awareness", konto SRP z MFA | wytyczne pkt 209-221 |

Ramy SSDF/SAMM/62443-4-1 nie dają domniemania zgodności (art. 27 - tylko normy zharmonizowane opublikowane w Dz.U.) [P], ale są typowym materiałem do zał. VII pkt 5 ("other relevant technical specifications applied") [I].

---

## 4. GitHub i GitLab - funkcje natywne i integracje (stan dokumentacji 3.12.2026)

### 4.1. GitHub [P]

- **Dependency graph + eksport SBOM**: SPDX JSON, przez UI lub REST API. Endpointy: `GET /repos/{owner}/{repo}/dependency-graph/sbom` (synchroniczny) - **wycofywany, niedostępny po 13.11.2026**; należy używać przepływu asynchronicznego: `GET .../dependency-graph/sbom/generate-report` (201 + `sbom_url`) i `GET .../dependency-graph/sbom/fetch-report/{sbom_uuid}` (202 w trakcie, 302 gdy gotowy; raporty przechowywane do tygodnia). Wymagany odczyt repozytorium. Nagłówek wersji API w dokumentacji: `X-GitHub-Api-Version: 2026-03-10`. https://docs.github.com/en/rest/dependency-graph/sboms. Wersja SPDX (2.3) nie jest podana na tej stronie [N]; GitHub nie eksportuje natywnie CycloneDX [P - dokumentacja mówi tylko o SPDX].
- **Dependabot alerts**: REST `GET /repos/{owner}/{repo}/dependabot/alerts`, także `/orgs/{org}/...` i `/enterprises/{enterprise}/...` (https://docs.github.com/en/rest/dependabot/alerts); webhook `dependabot_alert` (m.in. created, fixed, dismissed, auto_dismissed, withdrawn).
- **Code scanning (SARIF)**: `POST /repos/{owner}/{repo}/code-scanning/sarifs` (SARIF skompresowany gzip i zakodowany Base64), status `GET .../sarifs/{sarif_id}` (https://docs.github.com/en/rest/code-scanning/code-scanning); webhook `code_scanning_alert`.
- **Secret scanning + push protection**; webhooki `secret_scanning_alert`, `secret_scanning_alert_location`, `secret_scanning_scan`.
- **Licencjonowanie GitHub Advanced Security** (https://docs.github.com/en/get-started/learning-about-github/about-github-advanced-security): dwa płatne produkty dla planów Team/Enterprise - **GitHub Secret Protection** (secret scanning, push protection, AI-detected secrets, custom patterns, delegated bypass, security campaigns, security overview) i **GitHub Code Security** (code scanning/CodeQL, Copilot Autofix, AI Scan, dependency review, security campaigns, custom auto-triage Dependabot, security overview). Dla repozytoriów publicznych bezpłatnie: code scanning, CodeQL CLI, Copilot Autofix, secret scanning, push protection. Repozytoria prywatne wymagają zakupu.
- **Repository security advisories (GHSA) i private vulnerability reporting** (repozytoria publiczne): szkic advisory, tymczasowy prywatny fork na poprawkę, **wniosek o CVE do GitHub jako CNA** (zwykle przegląd do 72 h; wniosek nie publikuje advisory), publikacja do GitHub Advisory Database, Dependabot alerts dla zależnych repo (do 72 h). PVR: przycisk "Report a vulnerability", także przez REST API. https://docs.github.com/en/code-security/security-advisories/working-with-repository-security-advisories/about-repository-security-advisories ; https://docs.github.com/en/code-security/security-advisories/working-with-repository-security-advisories/configuring-private-vulnerability-reporting-for-a-repository. Webhooki `repository_advisory`, `security_advisory`.
- **Artifact attestations** (https://docs.github.com/en/actions/concepts/security/artifact-attestations; how-to: https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations/using-artifact-attestations-to-establish-provenance-for-builds): akcja `actions/attest@v4` (provenance buildu i atestacje SBOM; predykaty SPDX i CycloneDX), uprawnienia `id-token: write`, `attestations: write`; weryfikacja `gh attestation verify`. **Same atestacje = SLSA Build L2; z izolowanym reusable workflow = Build L3**. Repozytoria publiczne: Sigstore Public Good Instance z logiem przejrzystości; prywatne: instancja Sigstore GitHuba bez logu przejrzystości. Wymagania planu dla repozytoriów prywatnych - na tej stronie nieopisane [N].
- **Webhooki istotne do integracji** (lista zdarzeń potwierdzona w dokumentacji https://docs.github.com/en/webhooks/webhook-events-and-payloads): `pull_request`, `pull_request_review`, `pull_request_review_comment`, `push`, `check_run`, `check_suite`, `workflow_run`, `workflow_job`, `status`, `issues`, `issue_comment`, `sub_issues`, `issue_dependencies`, `release`, `deployment_status`, `registry_package`, `dependabot_alert`, `code_scanning_alert`, `secret_scanning_alert`, `repository_advisory`, `security_advisory`, `repository_vulnerability_alert`, `repository_ruleset`, `branch_protection_rule`, `merge_group`. Limit payloadu 25 MB. Do raportowania statusu własnych analiz w PR: Checks API (check runs).

### 4.2. GitLab [P]

- **Dependency list** (Ultimate; GitLab.com, Self-Managed, Dedicated): budowana z raportów CycloneDX (1.4/1.5/1.6) z dependency scanning / container scanning na gałęzi domyślnej; eksport JSON, CSV i **CycloneDX** (w UI wysyłany e-mailem); pokazuje podatności (stany detected/confirmed), licencje (wyrażenia SPDX od GitLab 19.4), oznaczenie malware. https://docs.gitlab.com/user/application_security/dependency_list/
- **Dependency list export API**: `POST /projects/:id/dependency_list_exports`, `POST /groups/:id/dependency_list_exports`, `POST /pipelines/:id/dependency_list_exports`, `GET /dependency_list_exports/:id`, `GET /dependency_list_exports/:id/download`; `export_type` m.in. `sbom` / `cyclonedx_1_6_json`. https://docs.gitlab.com/api/dependency_list_export/
- **Vulnerability report** (Ultimate) - agregat wyników skanerów; webhook "Vulnerability Hook" [P - nagłówek w dokumentacji webhooków].
- **Security policies** (Ultimate): scan execution policy, **merge request approval policy** (reguły zatwierdzeń zależne od wyników skanów, wymuszanie ustawień MR, wielu zatwierdzających), pipeline execution policy (także harmonogramowana), vulnerability management policy (automatyczne rozwiązywanie niewykrywanych już podatności), **dependency firewall policy** (blokowanie pakietów z niedozwoloną licencją, wysokim ryzykiem lub malware przed instalacją). https://docs.gitlab.com/user/application_security/policies/
- **Webhooki** (nagłówek `X-Gitlab-Event`, https://docs.gitlab.com/user/project/integrations/webhook_events/): Push Hook, Tag Push Hook, Issue Hook (także work items), Note Hook, **Merge Request Hook**, **Pipeline Hook**, **Job Hook**, Deployment Hook, Release Hook, Milestone Hook, Feature Flag Hook, Wiki Page Hook, Emoji Hook, Resource Access Token Hook, Resource Deploy Token Hook, Member/Project/Subgroup Hook (grupowe), **Vulnerability Hook**.
- Merge request approvals - reguły zatwierdzeń i CODEOWNERS (dokumentacji szczegółowo nie weryfikowałem w tej sesji [N]).

---

## 5. Progi SLA - praktyka, nie przepis

**Ważne**: CRA nie zawiera liczbowych terminów naprawy podatności; wymaga usuwania "without delay" w odniesieniu do ryzyka (zał. I cz. II pkt 2) oraz terminów zgłoszeń 24 h / 72 h / 14 dni / 1 miesiąc (art. 14). Poniższe liczby to praktyka rynkowa i regulacje sektorowe poza CRA.

### 5.1. Punkty odniesienia rządowe/sektorowe

| Źródło | Progi | Status |
|---|---|---|
| **CISA BOD 22-01** (03.11.2021) | KEV: 2 tygodnie dla CVE od 2021, 6 miesięcy dla CVE sprzed 2021 (domyślnie; termin w katalogu KEV) | **Uchylona 10.06.2026, zastąpiona BOD 26-04** [P] https://www.cisa.gov/binding-operational-directive-22-01 |
| **CISA BOD 26-04** "Prioritizing Security Updates Based on Risk" (10.06.2026) | macierz oparta o SSVC: ekspozycja publiczna, status KEV, automatyzowalność, wpływ techniczny (partial/total). Fazy: polityki w 60 dni, stosowanie terminów w **180 dni (07.12.2026)** [P]. Poziomy wg Tenable: **3 dni** (z triażem forensycznym: KEV + pełna kontrola), **3 dni** (bez triażu: publiczne, automatyzowalne, pełna kontrola, nie-KEV), **14 dni** (większość KEV), **60 dni** (niższe ryzyko), odroczenie do upgrade'u [W] | dla federalnych agencji cywilnych USA; https://www.cisa.gov/news-events/directives/bod-26-04-prioritizing-security-updates-based-risk ; https://www.tenable.com/blog/cisa-bod-26-04-FAQ-vulnerability-remediation-impact |
| **FedRAMP VDR (2026)** - klasa D, maks. czas mitygacji/remediacji od oceny | PAIN-5: 12 h / 1 dzień / 8 dni; PAIN-4: 2 / 8 / 32 dni; PAIN-3: 8 / 16 / 64 dni; PAIN-2: 24 / 96 / 192 dni (kolumny: LEV+internet-reachable / LEV+nie-reachable / nie-LEV); KEV wg terminów CISA; obowiązkowe od **07.12.2026**, okres przejściowy do 07.03.2027 [P] | https://fedramp.gov/2026/providers/20x/rules/vulnerability-detection-and-response/ |
| FedRAMP ConMon (dotychczasowy) | High 30 dni, Moderate 90 dni, Low 180 dni | [W/N] - powszechnie cytowane, zastępowane przez VDR; https://www.fedramp.gov/resources/documents/Continuous_Monitoring_Playbook.pdf |
| **PCI DSS v4.0.1 wym. 6.3.3** | poprawki dla podatności krytycznych w ciągu **1 miesiąca od wydania poprawki**; pozostałe wg analizy ryzyka podmiotu | [P] FAQ PCI SSC https://www.pcisecuritystandards.org/faqs/1597/ ; czy obejmuje też "high" w 4.0.1 - źródła sprzeczne [N] |

### 5.2. Przykład polityki producenta (vendor)

**GitLab Handbook - Vulnerability Resolution SLAs** (ostatnia modyfikacja 09.04.2026) [P]: https://handbook.gitlab.com/handbook/security/product-security/vulnerability-management/sla/

| CVSSv3 | Severity | Mitygacja | Remediacja (TTR) |
|---|---|---|---|
| 9.0-10.0 | Critical (S1) | w ciągu 24 h | 30 dni |
| 7.0-8.9 | High (S2) | - | 30 dni |
| 4.0-6.9 | Medium (S3) | - | 90 dni |
| 0.1-3.9 | Low (S4) | - | 180 dni |

Ciekawe zasady: dla zależności SLA liczy się od późniejszej z dat (wykrycie, dostępność poprawki upstream); przedłużenia przez formalne wyjątki; "remediated" = poprawka dostępna dla wszystkich metod wdrożenia (SaaS + wydanie self-managed). GitLab sam zaznacza, że to raczej cele (SLO).

### 5.3. Typowe progi w umowach i politykach [I - praktyka, nie przepis]

Często spotykane (w politykach bezpieczeństwa, kwestionariuszach dostawców, umowach B2B):
- **Critical (CVSS >= 9.0) lub KEV**: 7-15 dni (przy aktywnym wykorzystaniu: 24-72 h na mitygację); **High (7.0-8.9)**: 30 dni; **Medium**: 90 dni; **Low**: 180 dni lub "przy następnym wydaniu".
- Priorytetyzacja: KEV i wysokie EPSS podnoszą priorytet niezależnie od CVSS; VEX "not_affected" zamyka sprawę z uzasadnieniem. **EPSS** (FIRST) = prawdopodobieństwo (0-1) zaobserwowania aktywności exploitacji w ciągu najbliższych 30 dni, publikowane codziennie (https://www.first.org/epss/) [P]; FIRST nie podaje uniwersalnego progu [P]; progi typu "EPSS >= 0,1" lub "percentyl >= 95" to praktyka organizacji [I]. Wersji modelu EPSS nie zweryfikowałem w tej sesji [N].
- [I] Dla CRA warto zdefiniować SLA naprawy tak, by raport końcowy (14 dni po środku naprawczym) i publiczne advisory były wykonalne; dla podatności aktywnie wykorzystywanych w praktyce oznacza to mitygację w dniach, nie tygodniach.

### 5.4. SLA dla błędów (support) - przykłady

| Źródło | Priorytet | Pierwsza reakcja |
|---|---|---|
| **Red Hat** Production Support (https://access.redhat.com/support/offerings/production/sla) [P] | Sev 1 / 2 / 3 / 4 | Premium: 1 h / 2 h / 4 godz. robocze / 8 godz. roboczych; Standard: 1 godz. robocza / 4 godz. robocze / 1 dzień roboczy / 2 dni robocze. **Czasy rozwiązania nie są gwarantowane.** |
| **Atlassian** (https://confluence.atlassian.com/support/atlassian-support-offerings-193299636.html) [P] | L1 (awaria produkcji) ... L4 | Enterprise: 30 min / 2 h / 8 h / 24 h; Priority: 1 h / 2 h / 1 dzień rob. / 2 dni rob.; Standard: 2 godz. rob. / 6 godz. rob. / 1 dzień rob. / 2 dni rob. To cele ("commercially reasonable efforts"), nie gwarancje; brak czasów rozwiązania. |

Typowy wzorzec umowny P1-P4 [I]: P1 (krytyczna awaria produkcji, brak obejścia) - reakcja 30 min-1 h, obejście 4-24 h, poprawka "jak najszybciej"/hotfix; P2 (istotna degradacja) - reakcja 2-4 h, obejście 1-3 dni rob., poprawka w następnym wydaniu serwisowym; P3 (umiarkowany wpływ) - reakcja 1 dzień rob., poprawka w planowanym wydaniu; P4 (pytanie/drobny błąd) - reakcja 2 dni rob., wg roadmapy. Duzi dostawcy zwykle gwarantują tylko czas reakcji, a czas naprawy formułują jako cel lub "commercially reasonable efforts".

---

## 6. Implikacje dla budowanego narzędzia [I]

Funkcje, które bezpośrednio wspierają zgodność klienta (i samego producenta) z CRA:
1. Generowanie i wersjonowanie SBOM na każde wydanie (CycloneDX 1.6/1.7 i SPDX 3.0.1), walidacja względem TR-03183-2 i CISA 2026 (hash SHA-512, licencje SPDX, kompletność zależności, generation context, tool name).
2. Import SBOM z GitHub (async API SPDX) i GitLab (CycloneDX export API) oraz z syft/cdxgen/trivy; korelacja z OSV/NVD/EUVD/GHSA, KEV i EPSS.
3. Triage z VEX (CSAF VEX, OpenVEX, CycloneDX VEX) i uzasadnieniami; zakaz umieszczania podatności w samym SBOM (TR-03183-2).
4. Rejestr "awareness" i liczniki terminów art. 14 (24 h / 72 h / 14 dni / 1 miesiąc), szablony pól SRP (CVE, EUVD, państwa członkowskie, środki dla użytkowników), bo SRP nie ma API.
5. Workflow zgłoszeń upstream (art. 13(6)) z deduplikacją (sprawdzenie, czy opiekun już wie) i śledzeniem przekazanych poprawek.
6. Publikacja advisory CSAF 2.0 (i 2.1, gdy zostanie OASIS Standard) oraz komunikaty dla użytkowników w formacie maszynowym (art. 14(8)).
7. Zarządzanie okresem wsparcia per wersja (data EOL miesiąc/rok, uzasadnienie, powiadomienia o końcu wsparcia).
8. Zbieranie dowodów do zał. VII (raporty testów, provenance SLSA, artifact attestations, wyniki Scorecard, polityka CVD) w pakiecie dokumentacji technicznej.
9. Polityki SLA z progami CVSS/KEV/EPSS konfigurowalnymi przez klienta (z domyślnym profilem np. 7/30/90/180 i profilem BOD 26-04).

---

## 7. Czego nie udało się potwierdzić / sprzeczności

- Szczegółowa lista pól SRP (glosariusz ENISA) - nie czytałem; potwierdzone są tylko przykłady z FAQ.
- Numer i data publikacji aktu delegowanego (UE) 2026/881 - z wyników wyszukiwania wskazujących EUR-Lex; przyjęcie 11.12.2025 potwierdzone przez Komisję.
- Akty wykonawcze z art. 13(24) (format SBOM) i 14(10) (format zgłoszeń) - brak informacji o przyjęciu.
- Dokładne nowe terminy M/606 z decyzji C(2026) 7861 - tylko źródła wtórne; decyzja może jeszcze zostać odrzucona przez ESO (do ok. 10.12.2026).
- Status EN 40000-1-1/-1-2 (publikacja 18.11.2026) i EN 40000-1-3 (głosowanie formalne od 19.11.2026) - źródła wtórne (IBF, cyberresilienceact.eu, genorma). Brak jakiejkolwiek normy CRA w Dz.U. - źródła wtórne, zgodne ze sobą.
- Pełna tabela BOD 26-04 (Table 1) - tylko streszczenie Tenable; strona CISA ma tabelę jako obraz.
- SPDX 3.1 - tylko RC1; ISO/IEC 5962 ed. 2 - nie potwierdzono publikacji.
- CycloneDX 1.7 jako ECMA-424 2nd ed. - strona CycloneDX z października 2025 mówi "expected December 2025"; ratyfikację potwierdza wynik wyszukiwania strony Ecma, nie otwierałem jej.
- CSAF 2.1 - CS01 (09.11.2026), nie OASIS Standard; ISO/IEC 20153:2025 dla CSAF 2.0 - źródło OASIS z wyników wyszukiwania.
- SSDF 1.2 - tylko draft; brak wersji finalnej.
- OWASP SAMM 2.1/2.2 - zakres zmian niezweryfikowany.
- Data dzienna ogłoszenia SLSA v1.2 - tylko miesiąc (listopad 2025) potwierdzony.
- Digital Omnibus - brak przyjętego tekstu; nie wiadomo, czy zmieni CRA.
- Wersja SPDX eksportu GitHub (2.3) - nie podana w aktualnej dokumentacji.
- Czy EPSS ma obecnie model v4 lub nowszy - nie sprawdziłem.
- Polska: organ nadzoru rynku dla CRA - nie ustalono; CSIRT-koordynator wskazany przez URL cert.pl/en/cvd.

---

## 8. Źródła (z datą dokumentu, dostęp 2026-12-03)

Prawo i organy UE
- Rozporządzenie (UE) 2024/2847 (CRA), Dz.U. L 20.11.2024 - https://eur-lex.europa.eu/eli/reg/2024/2847/oj ; tekst: https://publications.europa.eu/resource/celex/32024R2847
- Komunikat Komisji C/2026/6013 (ogłoszony 27.07.2026, Dz.U. C 17.11.2026) - https://digital-strategy.ec.europa.eu/en/library/commission-publishes-new-guidance-support-timely-cyber-resilience-act-implementation ; PDF: https://ec.europa.eu/newsroom/dae/redirection/document/131455 ; EUR-Lex: https://eur-lex.europa.eu/legal-content/EN/TXT/?uri=OJ:C_202606013
- Komisja - CRA reporting (aktualizacja 23.11.2026) - https://digital-strategy.ec.europa.eu/en/policies/cra-reporting
- Rozp. wyk. (UE) 2025/2392 (28.11.2025) - https://eur-lex.europa.eu/eli/reg_impl/2025/2392/oj ; tekst: https://publications.europa.eu/resource/celex/32025R2392
- Rozp. del. (UE) 2026/881 - https://eur-lex.europa.eu/eli/reg_del/2026/881/oj
- ENISA - uruchomienie SRP (11.09.2026) - https://www.enisa.europa.eu/news/the-cra-single-reporting-platform-is-launched
- ENISA - strona SRP (wersja 1.5 z 01.12.2026) - https://www.enisa.europa.eu/topics/product-security/single-reporting-platform-srp
- ENISA - FAQ SRP (17.11.2026) - https://www.enisa.europa.eu/topics/product-security/single-reporting-platform-srp/frequently-asked-questions
- ENISA - lista CSIRT-koordynatorów (10.09.2026) - https://www.enisa.europa.eu/topics/product-security/single-reporting-platform-srp/list-of-csirts-designated-as-coordinators
- ENISA - SBOM Adoption State of Play 2026 (06.2026) - https://www.enisa.europa.eu/sites/default/files/2026-06/SBOM%20Adoption%20State%20of%20Play%202026.pdf
- Komisja - EUVD (13.05.2025) - https://digital-strategy.ec.europa.eu/en/news/eu-launches-european-vulnerability-database-boost-its-digital-security
- CEN-CENELEC - akceptacja M/606 (2025) - https://www.cencenelec.eu/news-events/news/2025/newsletter/ots-62-cra/
- CEN-CENELEC - webinar "CRA unlocked pt2" (05.03.2026) - https://www.cencenelec.eu/media/CEN-CENELEC/Events/Webinars/2026/2026-03-05_cra_unlocked_pt2_stan4cr_slides.pdf
- Decyzja Komisji C(2026) 7861 (10.11.2026) - https://ec.europa.eu/transparency/documents-register/api/files/C(2026)7861_0/de00000001090398
- Rada UE - Digital Omnibus, dokument roboczy 2026 - https://data.consilium.europa.eu/doc/document/WK-6156-2026-INIT/en/pdf

Źródła wtórne (normy, interpretacje)
- IBF Solutions - status normalizacji CRA (aktualizacja 03.12.2026) - https://www.ibf-solutions.com/en/news-and-knowledge/technical-papers-and-news-on-ce-marking/current-status-of-standardisation-for-the-cyber-resilience-act
- cyberresilienceact.eu - zmiana terminów M/606 (18.11.2026) - https://www.cyberresilienceact.eu/news/commission-extends-cra-standardisation-deadlines-10-november-2026.html
- genorma - FprEN 40000-1-3:2026 - https://genorma.com/en/standards/fpren-40000-1-3-2026-1
- Digital Policy Alert - EN 40000-1-2:2026 - https://digitalpolicyalert.org/change/22682-cen-cenelec-standard-on-cybersecurity-requirements-for-products-with-digital-elements-part-1-2-on-principles-product-risk-management-and-lifecycle-activities-en-40000-1-22026
- Orrick - wytyczne CRA (09.2026) - https://www.orrick.com/en/Insights/2026/09/EU-Cyber-Resilience-Act-New-Guidance-Clarifies-Scope-Reporting
- Bird & Bird - Digital Omnibus - https://cm.twobirds.com/en/insights/2025/digital-omnibus-package-single-eu-harmonised-incident-reporting-regime-across-cyber-and-data-protect

SBOM / VEX / CSAF
- BSI TR-03183 (strona) - https://www.bsi.bund.de/dok/TR-03183-en ; TR-03183-2 v2.1.0 (20.08.2025) - https://www.bsi.bund.de/SharedDocs/Downloads/EN/BSI/Publications/TechGuidelines/TR03183/BSI-TR-03183-2_v2_1_0.pdf
- CISA 2026 Minimum Elements for an SBOM (29.07.2026) - https://www.ic3.gov/CSA/2026/260729.pdf ; projekt 2025 - https://www.cisa.gov/resources-tools/resources/2025-minimum-elements-software-bill-materials-sbom
- NTIA Minimum Elements (12.07.2021) - https://www.ntia.gov/report/2021/minimum-elements-software-bill-materials-sbom
- CycloneDX 1.7 (21.10.2025) - https://cyclonedx.org/news/cyclonedx-v1.7-released ; schemat: https://raw.githubusercontent.com/CycloneDX/specification/master/schema/bom-1.7.schema.json ; ECMA-424 - https://ecma-international.org/publications-and-standards/standards/ecma-424/
- SPDX - releases https://github.com/spdx/spdx-spec/releases ; 3.1 RC - https://spdx.dev/spdx-3-1-ontology-and-schema-available-for-review/ ; ISO DIS 5962 - https://www.iso.org/standard/93810.html
- OpenVEX v0.2.0 - https://github.com/openvex/spec/blob/main/OPENVEX-SPEC.md
- CSAF 2.1 CS01 (09.11.2026) - https://docs.oasis-open.org/csaf/csaf/v2.1/cs01/csaf-v2.1-cs01.html ; OASIS CSAF - https://www.oasis-open.org/tag/csaf
- Narzędzia: https://github.com/anchore/syft , https://github.com/anchore/grype , https://github.com/cdxgen/cdxgen , https://github.com/aquasecurity/trivy , https://github.com/google/osv-scanner , https://github.com/DependencyTrack/dependency-track

SSDLC
- NIST SP 800-218 v1.1 (03.02.2022) - https://csrc.nist.gov/pubs/sp/800/218/final ; SP 800-218r1 ipd (17.12.2025) - https://csrc.nist.gov/pubs/sp/800/218/r1/ipd ; publikacje SSDF (aktualizacja 06.10.2026) - https://csrc.nist.gov/projects/ssdf/publications
- OWASP SAMM v2 - https://owaspsamm.org/release-notes-v2/ ; https://owasp.org/projects/samm
- IEC 62443-4-1:2018 - https://webstore.iec.ch/en/publication/33615 ; spis treści ISA - https://www.isa.org/getmedia/99afef02-46b1-4d75-9b46-4c4531fd1c34/isa-62443-4-1-toc.pdf
- ISO/IEC 27034-2:2015 - https://www.iso.org/standard/55582.html
- OpenSSF Scorecard checks - https://github.com/ossf/scorecard/blob/main/docs/checks.md ; release v5.7.0 (19.11.2026) - https://github.com/ossf/scorecard/releases
- SLSA v1.2 - https://slsa.dev/spec/v1.2/ ; ogłoszenie - https://slsa.dev/blog/2025/11/announce-slsa-v1.2 ; Build track - https://slsa.dev/spec/v1.2/build-track-basics ; Source - https://slsa.dev/spec/v1.2/source-requirements ; Provenance - https://slsa.dev/spec/v1.2/build-provenance

GitHub / GitLab
- GitHub SBOM REST - https://docs.github.com/en/rest/dependency-graph/sboms
- GitHub Dependabot alerts REST - https://docs.github.com/en/rest/dependabot/alerts
- GitHub code scanning REST - https://docs.github.com/en/rest/code-scanning/code-scanning
- GitHub Advanced Security - https://docs.github.com/en/get-started/learning-about-github/about-github-advanced-security
- GitHub repository security advisories - https://docs.github.com/en/code-security/security-advisories/working-with-repository-security-advisories/about-repository-security-advisories
- GitHub private vulnerability reporting - https://docs.github.com/en/code-security/security-advisories/working-with-repository-security-advisories/configuring-private-vulnerability-reporting-for-a-repository
- GitHub artifact attestations - https://docs.github.com/en/actions/concepts/security/artifact-attestations
- GitHub webhooks - https://docs.github.com/en/webhooks/webhook-events-and-payloads
- GitLab dependency list - https://docs.gitlab.com/user/application_security/dependency_list/
- GitLab dependency list export API - https://docs.gitlab.com/api/dependency_list_export/
- GitLab security policies - https://docs.gitlab.com/user/application_security/policies/
- GitLab webhook events - https://docs.gitlab.com/user/project/integrations/webhook_events/

SLA
- CISA BOD 22-01 (uchylona 10.06.2026) - https://www.cisa.gov/binding-operational-directive-22-01
- CISA BOD 26-04 (10.06.2026) - https://www.cisa.gov/news-events/directives/bod-26-04-prioritizing-security-updates-based-risk
- Tenable FAQ BOD 26-04 (11.06.2026) - https://www.tenable.com/blog/cisa-bod-26-04-FAQ-vulnerability-remediation-impact
- FedRAMP VDR 2026 - https://fedramp.gov/2026/providers/20x/rules/vulnerability-detection-and-response/
- FedRAMP Continuous Monitoring Playbook - https://www.fedramp.gov/resources/documents/Continuous_Monitoring_Playbook.pdf
- PCI SSC FAQ 1597 - https://www.pcisecuritystandards.org/faqs/1597/
- GitLab Handbook SLA (09.04.2026) - https://handbook.gitlab.com/handbook/security/product-security/vulnerability-management/sla/
- FIRST EPSS - https://www.first.org/epss/
- Red Hat Production Support SLA - https://access.redhat.com/support/offerings/production/sla
- Atlassian support offerings - https://confluence.atlassian.com/support/atlassian-support-offerings-193299636.html
