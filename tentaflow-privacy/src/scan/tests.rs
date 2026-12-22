// ============ File: scan/tests.rs - Rules that must hold without a model. ============

use super::contacts::{fixed_line, public_units, PHONE_GROUPS};
use super::fields::{announced_people, fields};
use super::layout::{cells, Layout};
use super::names::{base_form, name_runs, opens_sentence, Support};
use super::second::{FEMININE, MASCULINE};
use super::text::{boundary, plain_spaces, reading, whole_word, Coverage};
use super::things::contextual;
use super::*;

fn labelled(text: &str) -> Vec<&str> {
    let mut scan = Scan::default();
    fields(text, &Layout::of(text), &mut scan);
    let mut values: Vec<_> = scan.spans.iter().map(|s| &text[s.start..s.end]).collect();
    // Two rules may read the same value.
    values.dedup();
    values
}

fn kept(text: &str, value: &str, kind: &str) -> bool {
    let start = text.find(value).unwrap();
    let mut scan = Scan::default();
    let hit = Span {
        start,
        end: start + value.len(),
        category: kind.to_owned(),
    };
    contextual(text, &hit, &mut scan);
    !scan.spans.is_empty()
}

// Each word carries (person, location, other).
fn runs(text: &str, evidence: &[(f32, f32, f32)]) -> Vec<(String, bool)> {
    let classes = ["PERSON_NAME", "LOCATION", "O"].map(str::to_owned);
    let mut at = 0;
    let words: Vec<_> = text
        .split(' ')
        .zip(evidence)
        .map(|(word, &(person, location, other))| {
            let start = at;
            at += word.len() + 1;
            let scores = vec![person, location, other];
            Word::new(start, start + word.len(), scores, true, &classes)
        })
        .collect();
    name_runs(text, &words, |at| opens_sentence(text, at))
        .into_iter()
        .map(|r| {
            (
                text[r.start..r.end].to_owned(),
                r.support == Support::Certain,
            )
        })
        .collect()
}

#[test]
fn labelled_values_are_whole_and_orders_are_not_people() {
    for (text, expected) in [
        (
            "Nr ewidencyjny pracownika: KD-17/204.B",
            vec!["KD-17/204.B"],
        ),
        (
            "ur. 05.06.1980 w Nowym Mieście",
            vec!["05.06.1980", "Nowym Mieście"],
        ),
        (
            "Zamieszkały: os. Leśne 9 m. 21 w Wałczu",
            vec!["os. Leśne 9 m. 21", "Wałczu"],
        ),
        (
            "urodzony w Wałczu 3 maja 1975 r.",
            vec!["3 maja 1975", "Wałczu"],
        ),
        ("ul. Leśna 8 m. 14", vec!["ul. Leśna 8 m. 14"]),
        ("dowód osobisty seria OXG195273", vec!["OXG195273"]),
        (
            "Dowód osobisty seria i numer: ABC 123456",
            vec!["ABC 123456"],
        ),
        ("Dowód dostawy ABC 123456", vec![]),
        ("Państwo Nowakowie", vec!["Nowakowie"]),
        ("Kierowca Nguyen Van Minh", vec!["Nguyen Van Minh"]),
        ("Kierowca nie stawił się w pracy.", vec![]),
        ("Nazwisko: Bank", vec!["Bank"]),
        ("Nr zamówienia klienta: 4400917", vec![]),
        ("Ulica Leśna będzie zamknięta przez 8 dni", vec![]),
        ("Dowód osobisty:\r\nCBK 482913", vec!["CBK 482913"]),
        (
            "Nazwisko: Vogt\nNr ewidencyjny: P/0331",
            vec!["P/0331", "Vogt"],
        ),
        (
            "Imię: Vogt\nData urodzenia: ur. 04.02.1991",
            vec!["04.02.1991", "Vogt"],
        ),
        ("Maszyna: tokarka\nNr ewidencyjny: P/0331", vec![]),
        ("Nazwisko\tPremia\tUwagi\nVogt\t400\tbrak", vec![]),
        ("Nazwisko\tVogt\nPremia\t400", vec!["Vogt"]),
        ("Imię: Ewa Nazwisko: Kłos", vec!["Ewa", "Kłos"]),
        (
            "Imię i nazwisko: Ewa Kłos zamieszkała w Koninie",
            vec!["Koninie", "Ewa Kłos"],
        ),
        ("Imię i nazwisko: Ewa kłos", vec!["Ewa kłos"]),
        ("Ulica: Długa   Nr domu: 5", vec!["Długa"]),
        (
            "Nazwisko     Wew.\n---------    ----\nKłos         214",
            vec!["214"],
        ),
        (
            "Pracownik\tNr ewidencyjny\tSprzęt\nVogt\t20448\t30551",
            vec!["20448"],
        ),
    ] {
        assert_eq!(labelled(text), expected, "{text}");
    }
}

#[test]
fn context_of_things_never_releases_personal_values() {
    for (text, value, kind, protected) in [
        (
            "Dostawa nr 440918223",
            "440918223",
            "PERSON_IDENTIFIER",
            false,
        ),
        ("Zapas 2400 sztuk", "2400", "POSTAL_ADDRESS", false),
        ("Hala B2", "B2", "POSTAL_ADDRESS", false),
        ("Hala Nowa, sektor 4", "Hala Nowa", "PERSON_NAME", false),
        (
            "Hala Nowa podpisała umowę",
            "Hala Nowa",
            "PERSON_NAME",
            true,
        ),
        (
            "Nr partii: ABC 541990",
            "541990",
            "PERSON_IDENTIFIER",
            false,
        ),
        ("Imiona | Nazwisko", "Imiona", "PERSON_NAME", false),
        ("Lp. Imię Nazwisko", "Lp. Imię", "PERSON_NAME", false),
        ("Kłos Imię: Ewa", "Kłos Imię", "PERSON_NAME", true),
        (
            "PESEL odbiorcy przesyłki: 90010112345",
            "90010112345",
            "PERSON_IDENTIFIER",
            true,
        ),
        (
            "Telefon odbiorcy przesyłki: 512884903",
            "512884903",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Zamówienie 4111 1111 1111 1111",
            "4111 1111 1111 1111",
            "PAYMENT_CARD",
            true,
        ),
        ("Pacjent, 45 lat", "45", "PERSON_ATTRIBUTE", true),
        ("Leczy się przez 5 lat", "5", "PERSON_ATTRIBUTE", false),
        ("Zużyto 45 rolek", "45", "PERSON_ATTRIBUTE", false),
        (
            "Klient 2204 kody odebrał",
            "2204",
            "PERSON_IDENTIFIER",
            true,
        ),
        (
            "Dzwonić pod 512 884 905 w godz. 9-17",
            "512 884 905",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Recepcja 601 334 222 wnioski",
            "601 334 222",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Program wykonał 602118403 operacje",
            "602118403",
            "PHONE_NUMBER",
            false,
        ),
        (
            "Wniosek nr 44051401359",
            "44051401359",
            "PERSON_IDENTIFIER",
            true,
        ),
        (
            "Zamówienie nr 20261222001",
            "20261222001",
            "PERSON_IDENTIFIER",
            false,
        ),
        ("Mieszka przy Portowej 12", "12", "POSTAL_ADDRESS", true),
        ("Szafka nr 9 jest pusta", "9", "POSTAL_ADDRESS", false),
        (
            "Administrator systemu Jan Kowalski",
            "Jan Kowalski",
            "PERSON_NAME",
            true,
        ),
        (
            "Decyzję wydała Edyta Bank",
            "Edyta Bank",
            "PERSON_NAME",
            true,
        ),
        ("Rozstaw 120 x 80 x 40 mm", "80", "POSTAL_ADDRESS", false),
        ("Razem 503 479 122,35 zł", "122", "PERSON_ATTRIBUTE", false),
        (
            "W polu Nazwisko wpisz dane",
            "Nazwisko",
            "PERSON_NAME",
            false,
        ),
        ("Leśna 8 m 3", "8", "POSTAL_ADDRESS", true),
        (
            "Numer legitymacji pracownika 5512",
            "5512",
            "PERSON_IDENTIFIER",
            true,
        ),
        (
            "Bohdan Tryzna magazynier 601 224 118",
            "601 224 118",
            "PHONE_NUMBER",
            true,
        ),
        (
            "W sprawie paczki dzwonić na numer 601 224 118",
            "601 224 118",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Przesyłka numer 602118330",
            "602118330",
            "PHONE_NUMBER",
            false,
        ),
        (
            "Pacjent ur. 4 lutego 1991",
            "4 lutego 1991",
            "DATE_OF_BIRTH",
            true,
        ),
        (
            "Umowa zawarta 4 lutego 1991 r.",
            "4 lutego 1991",
            "DATE_OF_BIRTH",
            false,
        ),
        ("Klucz do pokoju 214", "214", "PERSON_IDENTIFIER", false),
        (
            "Klucze do pokojów 214, 215 i 216",
            "216",
            "PERSON_IDENTIFIER",
            false,
        ),
        (
            "Sprawa opisana znakiem SRV 20448",
            "20448",
            "PERSON_IDENTIFIER",
            false,
        ),
        ("Dokument WZ 1184/26", "1184/26", "PERSON_IDENTIFIER", false),
        ("Wiertarka nr inw. 4471", "4471", "PERSON_IDENTIFIER", false),
        (
            "Akta oznaczono jako AK-114-26",
            "AK-114-26",
            "PERSON_IDENTIFIER",
            false,
        ),
        (
            "Pacjent, w aktach KD-17/204",
            "KD-17/204",
            "PERSON_IDENTIFIER",
            true,
        ),
        (
            "Pismo w sprawie domu przy Morelowej 14/6",
            "14/6",
            "POSTAL_ADDRESS",
            true,
        ),
    ] {
        assert_eq!(kept(text, value, kind), protected, "{text}");
    }
}

// Whatever joins the parts of an address or two people is not personal, so it must stay as written.
#[test]
fn only_the_values_are_covered_and_never_what_joins_them() {
    for (text, kind, expected) in [
        (
            "62-510 Konin,\r\nul. Morelowa 14, pokój 6",
            "POSTAL_ADDRESS",
            vec!["62-510", "Konin", "ul. Morelowa 14", "pokój 6"],
        ),
        (
            "Kawnice 27, pokój 6",
            "POSTAL_ADDRESS",
            vec!["Kawnice 27", "pokój 6"],
        ),
        ("Magazyn 2, regał 14", "POSTAL_ADDRESS", vec![]),
        (
            "Kawnice 27, 62-512  Krzymów, Polska",
            "POSTAL_ADDRESS",
            vec!["Kawnice 27", "62-512", "Krzymów"],
        ),
        ("04.02.1991 r.", "DATE_OF_BIRTH", vec!["04.02.1991"]),
        ("Asante/Hoxha", "PERSON_NAME", vec!["Asante", "Hoxha"]),
        ("Noa Ben-Ami's", "PERSON_NAME", vec!["Noa Ben-Ami"]),
        ("Panu Moore’owi", "PERSON_NAME", vec!["Moore’owi"]),
        ("Obwiniona Kłos", "PERSON_NAME", vec!["Kłos"]),
        ("Inż. Kozioł", "PERSON_NAME", vec!["Kozioł"]),
        ("Olena Bondar Ukraina", "PERSON_NAME", vec!["Olena Bondar"]),
        ("Ewa Polska", "PERSON_NAME", vec!["Ewa Polska"]),
        ("Ewa   Kłos   Kraj", "PERSON_NAME", vec!["Ewa", "Kłos"]),
        ("Pani Prezes", "PERSON_NAME", vec![]),
        ("Gmina Konin", "PERSON_NAME", vec![]),
    ] {
        let mut scan = Scan::default();
        let hit = Span {
            start: 0,
            end: text.len(),
            category: kind.to_owned(),
        };
        contextual(text, &hit, &mut scan);
        combine(text, &Layout::of(text), &mut scan).unwrap();
        let found: Vec<_> = scan.spans.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(found, expected, "{text}");
    }
}

#[test]
fn labels_of_people_announce_a_surname_alone() {
    for (text, expected) in [
        (
            "Sąd Rejonowy\nPowód: Kłos\nStrona pozwana – Mróz",
            vec!["Kłos", "Mróz"],
        ),
        ("Biegli: Stern, Bąk i Lis.", vec!["Stern", "Bąk", "Lis"]),
        ("Najemca: Bocian, wynajmujący: Lis", vec!["Bocian", "Lis"]),
        ("Opiekun: Zoë Ng Podopieczny: Lis", vec!["Zoë Ng"]),
        (
            "Pracownik: Hyvönen Mikko Wymiar etatu: pełny",
            vec!["Hyvönen Mikko"],
        ),
        ("Maszyna\nNauczyciel\nKaucja\nReferent", vec![]),
        ("Powód: Awaria\nStrona: Kontakt", vec![]),
        ("Pozwany: Gmina Konin", vec![]),
        ("Dział;Kierownik\nKadry;Kłos\nZakupy;wakat", vec!["Kłos"]),
        (
            "Nazwisko    Dni urlopu    Dział\nKłos        4             Kadry",
            vec!["Kłos"],
        ),
        ("Obecni:\n- Klon\n- Lis\nMiejsce: sala", vec!["Klon", "Lis"]),
        ("Dyżur: Kłos 8-16, Mróz 16-24", vec!["Kłos", "Mróz"]),
        ("Dziękuję Panu dyrektorowi Moore’owi", vec!["Moore’owi"]),
        ("Czytamy „Pana Tadeusza”", vec![]),
    ] {
        let found: Vec<_> = announced_people(text, &cells(text))
            .iter()
            .map(|&(start, end, _)| &text[start..end])
            .collect();
        assert_eq!(found, expected, "{text}");
    }
}

#[test]
fn a_table_explains_its_headings_and_things_but_never_a_person() {
    let text = "Imię\tNazwisko panieńskie\tMarka\nEwa\tKłos\tDulux";
    let explained = Coverage::of(Layout::of(text).things);
    for (value, expected) in [
        ("Nazwisko panieńskie", true),
        ("Dulux", true),
        ("Ewa", false),
        ("Kłos", false),
    ] {
        let start = text.find(value).unwrap();
        assert_eq!(
            explained.contains(start, start + value.len()),
            expected,
            "{value}"
        );
    }
    for (text, value, expected) in [
        ("Nazwisko;Premia;Uwagi\nKłos;400;brak", "Premia", true),
        (
            "Imię;Ewa;Nazwisko;Kłos\nImię;Jan;Nazwisko;Lis",
            "Kłos",
            false,
        ),
        ("Imię;Ewa;Nazwisko;Kłos", "Kłos", false),
        (
            "Kłos;Kierownik;Dział zakupów\nLis;Monter;Serwis",
            "Kłos",
            false,
        ),
    ] {
        let start = text.find(value).unwrap();
        let found = Coverage::of(Layout::of(text).things).contains(start, start + value.len());
        assert_eq!(found, expected, "{text}");
    }
}

#[test]
fn a_view_without_foreign_marks_leads_back_to_the_original() {
    let text = "Bez Țurcanu\ti Łęckiej";
    let (view, map) = reading(text, true).unwrap();
    assert_eq!(view.as_str(), "Bez Turcanu i Łęckiej");
    let start = view.find("Turcanu").unwrap();
    let (a, b) = (boundary(&map, start), boundary(&map, start + 7));
    assert_eq!(&text[a..b], "Țurcanu");
    let text = "Tel.\u{a0}600\u{202f}111\u{2009}22\u{200b}2\u{2028}Ewa";
    let (view, map) = plain_spaces(text).unwrap();
    assert_eq!(view.as_str(), "Tel. 600 111 222\nEwa");
    for (value, original) in [
        ("600 111 222", "600\u{202f}111\u{2009}22\u{200b}2"),
        ("Ewa", "Ewa"),
    ] {
        let start = view.find(value).unwrap();
        let (a, b) = (boundary(&map, start), boundary(&map, start + value.len()));
        assert_eq!(&text[a..b], original);
    }
}

#[test]
fn a_key_or_a_joined_heading_covers_the_value_without_what_surrounds_it() {
    for (text, people, home) in [
        (
            "typ=skarga&imie=Ewa&nazwisko=Kłos&adres=Leśna 2, Konin&stan=Nowy",
            vec!["Ewa", "Kłos"],
            vec!["Leśna 2", "Konin"],
        ),
        (
            "{\"id\": 7, \"firstName\": \"Ewa\", \"surname\": \"Kłos\", \"brand\": \"Lis\"}",
            vec!["Ewa", "Kłos"],
            vec![],
        ),
        (
            "Nazwisko, imię | Dział\nKłos, Ewa | Serwis",
            vec!["Kłos", "Ewa"],
            vec![],
        ),
        (
            "name=Kłos, Ewa&adres=Leśna 2",
            vec!["Kłos", "Ewa"],
            vec!["Leśna 2"],
        ),
        (
            "contact_name=Ewa Kłos&contact_phone=+351 912 345 670&type=B2C",
            vec!["Ewa Kłos"],
            vec!["+351 912 345 670"],
        ),
        (
            "imie: Ewa | kod: 62-510 | miasto: Konin | wersja: 3",
            vec!["Ewa"],
            vec!["62-510", "Konin"],
        ),
        ("miasto=Konin&towar=Cegła", vec![], vec![]),
    ] {
        let layout = Layout::of(text);
        let found = announced_people(text, &layout.cells);
        let names: Vec<_> = found.iter().map(|&(a, b, _)| &text[a..b]).collect();
        assert_eq!(names, people, "{text}");
        let mut scan = Scan::default();
        scan.spans = found.iter().map(|&(a, b, _)| Span::person(a, b)).collect();
        combine(text, &layout, &mut scan).unwrap();
        let covered: Vec<_> = scan.spans.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(covered, [people, home].concat(), "{text}");
    }
    // The model reads over the end of a value, but a rule knows less than it about the name.
    for (text, read, kind, expected) in [
        (
            "nazwisko=Kłos; stan=Nowy",
            "Kłos; stan",
            "PERSON_NAME",
            vec!["Kłos"],
        ),
        (
            "status: nowe | osoba: Yara al-Khoury",
            "Yara al-Khoury",
            "PERSON_NAME",
            vec!["Yara al-Khoury"],
        ),
        (
            "Ewa Kłos = 5 dni; urlop = nie",
            "Ewa Kłos",
            "PERSON_NAME",
            vec!["Ewa Kłos"],
        ),
        (
            "adres: Leśna 2; Konin | tel: brak",
            "Leśna 2; Konin",
            "POSTAL_ADDRESS",
            vec!["Leśna 2; Konin"],
        ),
    ] {
        let start = text.find(read).unwrap();
        let mut scan = Scan::default();
        scan.spans.push(Span {
            start,
            end: start + read.len(),
            category: kind.to_owned(),
        });
        combine(text, &Layout::of(text), &mut scan).unwrap();
        let covered: Vec<_> = scan.spans.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(covered, expected, "{text}");
    }
}

#[test]
fn a_public_unit_is_released_only_without_a_person() {
    for (text, value, kind, masked) in [
        (
            "Faks wydziału komunikacji: 41 367 13 05",
            "41 367 13 05",
            "PHONE_NUMBER",
            false,
        ),
        (
            "Faks wydziału komunikacji: 602 771 340",
            "602 771 340",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Faks pani Kłos z wydziału komunikacji: 41 367 13 05",
            "41 367 13 05",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Numer rejestracji: 41 367 13 05",
            "41 367 13 05",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Poczta wydziału budżetu: budzet@miasto.example",
            "budzet@miasto.example",
            "EMAIL_ADDRESS",
            false,
        ),
        (
            "Poczta wydziału budżetu: e.klos@miasto.example",
            "e.klos@miasto.example",
            "EMAIL_ADDRESS",
            true,
        ),
        (
            "Urząd Miejski, ul. Polna 3, czynny do 15.",
            "ul. Polna 3",
            "POSTAL_ADDRESS",
            false,
        ),
        // That nobody is named proves nothing: a unit has to own the value.
        (
            "W sprawie remontu: 41 367 13 05",
            "41 367 13 05",
            "PHONE_NUMBER",
            true,
        ),
        (
            "Faktury: faktury@miasto.example",
            "faktury@miasto.example",
            "EMAIL_ADDRESS",
            true,
        ),
        (
            "Przy szkole, ul. Polna 3, mieszka świadek.",
            "ul. Polna 3",
            "POSTAL_ADDRESS",
            true,
        ),
    ] {
        let start = text.find(value).unwrap();
        let mut spans = vec![Span {
            start,
            end: start + value.len(),
            category: kind.to_owned(),
        }];
        if let Some(at) = text.find("Kłos") {
            spans.push(Span::person(at, at + "Kłos".len()));
        }
        public_units(text, &mut spans);
        assert_eq!(spans.iter().any(|s| s.start == start), masked, "{text}");
    }
}

#[test]
fn telephone_numbers_are_whole_with_their_extension() {
    for (text, expected) in [
        (
            "Tel. służbowy: (22) 555 70 11 wew. 204",
            vec!["(22) 555 70 11", "204"],
        ),
        ("(tel. 22 555 70 11)", vec!["22 555 70 11"]),
        ("Tel. 22 555 70 11, wew. 31 mm", vec!["22 555 70 11"]),
        ("Tuleja, średnica wew. 204", vec![]),
        ("Numer wewnętrzny: 119", vec!["119"]),
        ("Numer wewnętrzny rejestru: 119", vec![]),
        ("Infolinia, tel. 22 555 70 11", vec![]),
        ("Centrala 41 367 13 00", vec![]),
        (
            "Infolinia, tel. 22 555 70 11. Tel. prywatny: 22 555 70 11",
            vec!["22 555 70 11", "22 555 70 11"],
        ),
    ] {
        let mut scan = Scan::default();
        combine(text, &Layout::of(text), &mut scan).unwrap();
        let found: Vec<_> = scan.spans.iter().map(|s| &text[s.start..s.end]).collect();
        assert_eq!(found, expected, "{text}");
    }
}

#[test]
fn a_shared_extension_is_kept_only_when_nobody_may_own_it() {
    let masked = |text: &str| {
        let mut scan = Scan::default();
        for name in ["Renata Bukowska", "Igor Pawlik"] {
            scan.spans
                .extend(text.find(name).map(|at| Span::person(at, at + name.len())));
        }
        scan.spans
            .extend(PHONE_GROUPS.find_iter(text).map(|number| Span {
                start: number.start(),
                end: number.end(),
                category: "PHONE_NUMBER".to_owned(),
            }));
        combine(text, &Layout::of(text), &mut scan).unwrap();
        let values = scan.spans.iter().map(|s| text[s.start..s.end].to_owned());
        values.collect::<Vec<_>>()
    };
    for text in [
        "Automatyczna centrala 58 312 40 00 wew. 5",
        "Sekretariat szkoły, tel. 58 312 40 10, wew. 11",
        "Infolinia: 801 440 220\nwew. 1 - zamówienia\nwew. 2 - reklamacje",
        "Po połączeniu z centralą wybierz wew. 4.",
        "Rejestr dokumentów wew. 340, wersja: wew. 7",
        "Telefon wewnętrzny recepcji: 100",
    ] {
        assert_eq!(masked(text), Vec::<String>::new(), "{text}");
    }
    let signature =
        "Renata Bukowska\nDział rozliczeń\n\nZakłady Orion\nCentrala 58 312 40 00\nwew. 236";
    assert_eq!(masked(signature), ["Renata Bukowska", "236"]);
    for (text, last) in [
        ("Kruk\nDział zakupów\nCentrala 58 312 40 00 wew. 236", "236"),
        ("Kruk, sekretariat, wew. 4", "4"),
        ("Główna księgowa: centrala 58 312 40 00, wew. 415", "415"),
        ("Księgowa, centrala 58 312 40 00, wew. 415", "415"),
        ("Wybierz na centrali wew. 318, to mój numer.", "318"),
        ("Sekretariat 602 771 340", "602 771 340"),
        ("Raport księgowej, wew. 15", "15"),
        ("Telefon wewnętrzny kierownika magazynu: 62", "62"),
        ("Igor Pawlik ma wew. 540, a Renata Bukowska 541.", "541"),
        ("Igor Pawlik ma wew. 15.\n\n\n\nCentrala: wew. 15", "15"),
    ] {
        assert_eq!(
            masked(text).last().map(String::as_str),
            Some(last),
            "{text}"
        );
    }
    for (number, shared) in [
        ("+48 58 312 40 10", true),
        ("0048 602 771 340", false),
        ("+44 7911 123 456", false),
    ] {
        assert_eq!(fixed_line(number), shared, "{number}");
    }
}

#[test]
fn a_known_full_name_resolves_its_surname_alone() {
    let masked = |text: &str| {
        let mut scan = Scan::default();
        let at = text.find("Kamil Sokół").unwrap();
        scan.spans.push(Span::person(at, at + "Kamil Sokół".len()));
        combine(text, &Layout::of(text), &mut scan).unwrap();
        scan.spans.len() - 1
    };
    assert_eq!(masked("Wydał: Sokół\nMagazynier: Kamil Sokół"), 1);
    assert_eq!(masked("Kamil Sokół był wczoraj. Klucze ma Sokół."), 1);
    for text in [
        "Kamil Sokół robi zdjęcia. Sokół jest pod ochroną.",
        "Kamil Sokół zapłacił. Restauracja Sokół wystawiła rachunek.",
        "Kamil Sokół trenuje, a Sokół Gdynia wygrał.",
    ] {
        assert_eq!(masked(text), 0, "{text}");
    }
}

#[test]
fn labelled_name_ends_with_its_sentence_and_unknown_values_stay_uncertain() {
    assert_eq!(
        labelled("Nazwisko: Nguyen-Wójcik. Data urodzenia"),
        ["Nguyen-Wójcik"]
    );
    assert_eq!(
        labelled("Imię i nazwisko: dr hab. Li Wójcik"),
        ["dr hab. Li Wójcik"]
    );
    let text = "Klient: Li Wójcik";
    assert_eq!(
        fields(text, &Layout::of(text), &mut Scan::default()),
        [(8, text.len())]
    );
}

#[test]
fn a_town_belongs_to_a_person_by_its_own_field_and_is_doubtful_in_a_personal_record() {
    for (text, towns, doubtful) in [
        (
            "Nazwisko | Miejsce zamieszkania | Kurs\nKłos | Konin | Excel",
            vec!["Konin"],
            false,
        ),
        (
            "Miasto urodzenia: Busan\nNazwisko: Kłos",
            vec!["Busan"],
            false,
        ),
        (
            "Nazwisko: Kłos Miejsce urodzenia: Konin Kurs: Excel",
            vec!["Konin"],
            false,
        ),
        ("Zameldowana Klientka czeka, Kłos też", vec![], false),
        (
            "Miejsce zamieszkania Kandydata nie ma znaczenia",
            vec![],
            false,
        ),
        // The town is that of the course or of the shop.
        (
            "Nazwisko | Kurs | Miasto\nKłos | Excel | Konin",
            vec![],
            false,
        ),
        ("Nazwisko | Miasto kursu\nKłos | Konin", vec![], false),
        ("Sklep: nr 4\nMiasto: Konin\nNazwisko: Kłos", vec![], false),
        // The record tells nothing but the data of a person.
        ("Nazwisko | Miasto\nKłos | Konin", vec![], true),
        ("Nazwisko: Kłos\nMiasto: Konin", vec![], true),
        ("Nazwisko | Miasto\nKłos | brak", vec![], false),
    ] {
        let at = text.find("Kłos");
        let mut scan = Scan::default();
        scan.spans
            .extend(at.map(|at| Span::person(at, at + "Kłos".len())));
        combine(text, &Layout::of(text), &mut scan).unwrap();
        let mut covered: Vec<_> = scan.spans.iter().map(|s| &text[s.start..s.end]).collect();
        covered.retain(|value| *value != "Kłos");
        assert_eq!(covered, towns, "{text}");
        assert_eq!(scan.review.is_some(), doubtful, "{text}");
    }
}

#[test]
fn declined_names_return_to_their_basic_form() {
    for (value, endings, expected) in [
        ("Wojciechowi Gąsiorowi", &MASCULINE[..], "Wojciech Gąsior"),
        ("Hannie Jankowskiej", &FEMININE[..], "Hanna Jankowska"),
        ("Louisem de Rohanem", &MASCULINE[..], "Louis de Rohan"),
        ("Okaforowie", &MASCULINE[..], "Okafor"),
        ("Haddadami", &MASCULINE[..], "Haddad"),
    ] {
        assert_eq!(base_form(value, endings).unwrap().as_str(), expected);
    }
}

#[test]
fn split_evidence_finds_whole_names_only() {
    let weak = (0.17, 0.07, 0.21);
    assert_eq!(
        runs(
            "Skarga Olega Bondara wpłynęła",
            &[(0.06, 0.1, 0.5), weak, weak, (0., 0., 1.)]
        ),
        [("Olega Bondara".to_owned(), true)]
    );
    // The weaker half of a name stays with it inside a sentence.
    assert_eq!(
        runs(
            "przez Olgę Bondar",
            &[(0., 0., 1.), (0.2, 0.06, 0.25), (0.6, 0.03, 0.1)]
        ),
        [("Olgę Bondar".to_owned(), true)]
    );
    // A form without line breaks: the headings go, but never a word that may be a surname.
    let (heading, name) = ((0.06, 0.04, 0.35), (0.6, 0.02, 0.05));
    let whole = |name: &str| (name.to_owned(), true);
    assert_eq!(
        runs(
            "Przekazujący Ama Mensah Przyjmujący Hồ Ngân",
            &[heading, name, name, heading, name, name]
        ),
        [whole("Ama Mensah"), whole("Hồ Ngân")]
    );
    assert_eq!(
        runs(
            "przez Pawła Pytanie",
            &[(0., 0., 1.), name, (0.1, 0.04, 0.35)]
        ),
        [whole("Pawła Pytanie")]
    );
    let faint = (0.12, 0.13, 0.17);
    assert_eq!(
        runs(
            "Przekazujący Kim Do Przyjmujący Ama Mensah",
            &[(0.09, 0.04, 0.3), faint, faint, heading, name, name]
        )[0]
        .0,
        "Kim Do Przyjmujący Ama Mensah"
    );
    assert_eq!(
        runs(
            "dla Nowej Dęby",
            &[(0., 0., 1.), (0.05, 0.4, 0.1), (0.05, 0.4, 0.1)]
        ),
        []
    );
    assert!(
        !runs(
            "filtr Alfa Beta",
            &[(0., 0., 1.), (0.08, 0.1, 0.3), (0.08, 0.1, 0.3)]
        )[0]
        .1
    );
}

#[test]
fn markers_never_leave_the_rest_of_a_name() {
    let text = "Spór O’Haranem-Dudą trwa";
    let start = text.find("Hara").unwrap();
    let (a, b) = whole_word(text, start, start + 4);
    assert_eq!(&text[a..b], "O’Haranem-Dudą");
}
