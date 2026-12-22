// ============ File: scan/things.rs - What stands around a value and shows that it belongs to a thing, not to a person. ============

use super::{
    address::push_address,
    contacts::{is_extension, PERSONAL_SUBJECT},
    expression,
    fields::{
        card_checksum, country_form, form_label, is_country, long_number, national_number,
        sensitive, DATE, LABEL_WORD, LIVING, ORDER_REFERENCE, PARTY, PRODUCT, STAFF,
    },
    layout::{heading, CITIES, JOB, NOT_NAME},
    names::{opens_sentence, organization, ARTIFACT, BRAND_NOUN, PREFIX},
    text::{person, previous_line, push_parts, sentence_end},
    Scan, Span,
};
use regex::Regex;
use std::sync::LazyLock;

pub(super) static POSTAL: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^[,\t \n\r]*(\d{2}-\d{3}) +([\p{Lu}\p{Lo}][\pL\pM-]*(?: [\p{Lu}\p{Lo}][\pL\pM-]*){0,3})",
    )
});
static STREET_BEFORE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:ul\.|al\.|os\.|pl\.|ulica|aleja|plac) [^,;:|]{1,60} \d+[a-z]?(?:[-–/]\d+[a-z]?)*(?:,? *(?:m|lok|mieszk|pok)\pL{0,5}\.? *\d+[a-z]?)?, $",
    )
});
static STREET_AFTER: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)^, (?:ul\.|al\.|os\.|pl\.|ulica|aleja|plac) [^,;:|\r\n]{1,60} \d")
});
static LOCALITY_LABEL: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)(?:^|[ \t])(?:miasto|miejscowość|poczta) *:?[ \t]*$"));
static ADDRESS_FIELD: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b\d{2}-\d{3}\b|\b(?:ul\.|al\.|os\.|pl\.|ulica\b)"));
static PLATE_REGION: LazyLock<Regex> = LazyLock::new(|| expression(r"\b[A-Z]{1,3}[ -]$"));
// "WGM 5521C": four digits and a letter are no house number.
static PLATE_NUMBER: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^(?:\d{4}[A-Z]|\d{3}[A-Z]{2}|\d{2}[A-Z]{3})$"));
// The words that announce the reference of a case; the reference itself may follow a few words later.
static CASE_FILE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:znak\pL{0,3}|sygn\pL*|akt(?:a|ach|ami|om)?|teczk\pL{1,2}|spraw(?:a|y|ie|ę|ą)|pism(?:o|a|u|em|ie)|postępowani\pL{1,3}|decyzj\pL{1,3}|uchwał\pL{0,3}|zarządzeni\pL{1,3}|rejestr\pL{0,3}|pozycj\pL{1,2}|oznaczon\pL{1,2}|powołuj\pL{1,3} się na)\b([^.;\r\n\d]{0,60})$",
    )
});
static CASE_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^(?:[\pL\d]+(?:[-._][\pL\d]+){2,}|[\pL\d.-]+(?:/[\pL\d.-]+)+|\p{Lu}{1,4}-\d{2,5}|\d{1,5}-\d{2,4})$",
    )
});
// The files kept about a person carry the number of that person.
static PERSONAL_FILE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:pracowni|klient|pacjent|ubezpieczon|student|ucze[nń]|uczni|uczennic|kierowc|osob)\pL*\b[^.;]*\b(?:akt(?:a|ach|ami|om)?|teczk\pL{1,2})\b",
    )
});
// "Dokument WZ 1184/26" goes with the goods; a plate from the region "WZ" has no slash.
static STOCK_DOCUMENT: LazyLock<Regex> =
    LazyLock::new(|| expression(r"\b(?:WZ|PZ|MM|RW|FV|CMR) +(?:(?:nr\.?|numer) +)?$"));
static CASE_MARK: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)\b(?:znak\pL{0,3}|sygn(?:\.|atur\pL{1,2}))[ :]+(?-i:\p{Lu}{2,5}) $")
});
// "W sprawie domu przy Morelowej 14/6", "pismo o szkodzie, auto KR-12345": not a reference.
static OWN_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:pojazd|samoch|aut[aoue]|rej\b|rejestrac|tablic|ciągnik|naczep|przyczep|motocykl|ulic|dom|mieszka|lokal|adres|polis|album|recept|kart)|\b(?:ul|al|os|pl)\.|(?-i:\p{Lu}\p{Ll}+) $",
    )
});
static TECHNICAL_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:sygn(?:\.|atur[aąęy])(?:\s+akt)?(?:\s+(?-i:[IVXLC]+|\p{Lu}\pL{0,3})){0,3}|(?:nr|numer|id|identyfikator|kod|sygnatura)\.?\s+(?:paczki|sprawy|listu|przesyłki|pisma|wniosku|zgłoszenia|faktury|umowy|akt|zlecenia|pliku|raportu|transakcji|referencyjny)|(?:plik|paczka|faktura|przesyłka|zamówienie)\b[^\r\n:;|]{0,40}\b(?:ma|o)\s+(?:numer|numerze|kodzie))[ \t:#-]*$",
    )
});
static PUBLIC_PLACE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:oddział|filia|trasa|przystanek|miejsce (?:spotkania|pracy|szkolenia|wydarzenia|złożenia wniosku|konferencji|podpisania umowy)|siedziba (?:przedsiębiorstwa|urzędu|firmy))[ \t]*:[ \t]*(?:\p{Lu}[\pL -]{1,40}? *[-–,] *)*$",
    )
});
static RATIO: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:proporcj[aeęi]|stosun(?:ek|ku)|skala|skali|podział(?:u)? kosztów)\s*:?\s*$",
    )
});
static DIMENSIONS: LazyLock<Regex> = LazyLock::new(|| expression(r"^\d{1,5}\s*:\s*\d{1,5}$"));
static FACILITY_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:^|[.!?])[ \t]*(?:brama|rampa|stanowisko|sektor|hala|wejście|okienko|peron|tor|terminal)[ \t]*:?[ \t]+(?:(?:nr\.?|numer)[ \t]+)?[0-9]{1,4}[a-z]?[.!]?[ \t]*$",
    )
});
static COMPUTER_UNIT: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)^ *(?:[kmgt]i?b|[kmgt]hz|bajt(?:y|ów)?|piksel(?:e|i)|px|dpi)\b")
});
pub(super) const COURTESY: &str =
    r"pan(?:a|u|i|ie|em|ią|owie|ów|om|ami)?|pann(?:a|y|ie|ę|ą|o)|państw(?:o|a|u|em)";
pub(super) const RANK: &str = r"(?:dyrektor|prezes|profesor|doktor|mecenas|kierowni[kc]|inżynier|redaktor)(?:a|owi|i?em|u|ze|ie|zy|y|e|i|ów|om|k[aięąo]|ce|zk[aięąo])?";
// "Pani Prezes": the rank itself, with no name after it.
static RANK_ALONE: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!(r"(?i)\b(?:{COURTESY}) +(?:{RANK})$")));
static PARTY_ALONE: LazyLock<Regex> = LazyLock::new(|| expression(&format!(r"(?i)^(?:{PARTY})$")));
// The name of a town after such a noun belongs to the town, although many surnames sound alike.
static TOWN_NOUN: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)\b(?:gmin\pL{1,3}|miast\pL{1,3}|powia[tc]\pL{0,3}|miejscowoś\pL{1,3}) +$")
});
// The towns in a sentence about where somebody lives.
pub(super) static LIVES: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)\b(?:{LIVING}|przeprowadz\pL{{1,6}} się|wynajmuj\pL{{1,3}} (?:pokój|mieszkanie|dom))\b(?:[^;.!?]|\b(?:ul|al|os|pl|m|lok|woj)\.)*$",
    ))
});
static TECHNICAL: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:kod|seria|specyfikacja|wersja|katalog|parametr|dane techniczne) (?:produktu|materiału|urządzenia|towaru|modułu|części|partii)\b[^;\r\n]{0,140}\b(?:identyfikator|wpis|seria|nr|kod|zakres)[ :#-]*$",
    )
});
static NON_BIRTH: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:\b(?:spotkanie|szkolenie|zebranie|zawody|prezentacja|webinar|wydarzenie|wydanie|konferencja|aktualizacja)\b[^;\r\n]{0,40}|\bdata (?:wydania|podpisania|umowy|spotkania|wystawienia|zamówienia|sprzedaży|płatności|dostawy|publikacji))[ :]*$",
    )
});
static YEAR_MARK: LazyLock<Regex> = LazyLock::new(|| expression(r" *r\.?$"));
static DOCUMENT_DATE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:z dnia|(?:umow|pism|faktur|aneks|protok|decyzj|wniosk[^o]|wniosek|zaświadcze|notat|uchwał|zarządze|postanowie|wyrok)\pL*(?: z)?|(?:zawart|podpisan|wystawion|sporządzon|wydan|złożon|przyjęt|otrzyman|doręczon|odebran)\pL{1,2}(?: (?:w dniu|dnia|dn\.))?) *$",
    )
});
// "W pokojach 214, 215 i 216": the noun speaks for every number of the list.
static LISTED_NUMBERS: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?:\p{Lu}{0,2}-?\d{1,5}(?:\.\d{1,3})?\pL?(?:,? (?:i|oraz|lub|albo|do|a|na) |, | ?[-–/] ?))+$",
    )
});
static OBJECT_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:pojazd|samochód|auto|maszyna|urządzenie|towar|produkt|materiał|marka|model|kolor) *: *$",
    )
});
// The birth clause may hold only dates, prepositions and punctuation before the value.
static BIRTH: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)\b(?:ur\.|urodz(?:on[yae]|eni|ił[aeo]?m?)|miejsce ur(?:\.|odzenia)|(?:data i miejsce|miejsce i data) ur(?:\.|odzenia))(?:[\s,:(]|{DATE}|\d{{4}}|się\b|dnia\b|w dniu\b|roku\b|r\.|we?\b)*$"
    ))
});
static DATELINE: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!(r"(?i)^,? (?:(?:dnia|dn\.) )?{DATE}\b")));
// Whole nouns only: "dostawca", "magazynier" and "przesyłam" begin like things but speak of people.
const OBJECT: &str = r"(?:(?:przesyłk|paczk|dostaw|faktur|ofert|umow|parti|seri|produkt|towar|materiał|surowc|sprzę[tc]|maszyn|licznik|wniosk|pism|spraw|raport|kontener|palet|magazyn)(?:a|ą|e|ę|i|o|u|y|cie|em|ie|iem|ów|om|owi|ach|ami)?|(?:zamówie|zlece|zgłosze|polece|urządze|opakowa)[nń](?:i[aeu]|iem|iom|iach|iami)?|przesyłek|paczek|paczkoma[tc]\pL{0,3}|wniosek|surowiec|częś(?:ć|ci|cią|ciom|ciach|ciami)|protok[oó]ł\pL{0,3}|(?:awiz|przetarg|aneks|reklamacj|transakcj|operacj|ticket|seryjn|katalogow|przewozow|kreskow)\pL*|(?:serwis|magazyn)ow(?:[aey]|ego|emu|ej|ą|ych|ymi?)|akt|ean|sku)\b";
static OBJECT_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)(?:\b(?:nr|numer|id|identyfikator|kod|indeks|symbol|sygnatura)\.?\s+(?:\pL+\s+){{0,2}}?{OBJECT}(?:\s+\pL+){{0,3}}|\b{OBJECT}(?:\s+[\pL-]+){{0,4}}\s*\(?\b(?:nr|numer(?:ze|em)?|id)\.?|\b{OBJECT}(?:\s+(?-i:\p{{Lu}}{{2,5}}))?\s+|\b{OBJECT}(?:\s+\pL+(?:[yaei]|ego|ych|ym|ą))?\s*:|\b(?:indeks|symbol|kod) {OBJECT})[ \t:#]*(?:(?-i:\p{{Lu}}{{2,4}})[ -])?$"
    ))
});
static PERSONAL_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:(?:do|od|kont[aou]|kart[aęyą]?)\b|pracowni|klient|pacjent|ubezpieczon|student|ucznia|uczennic|kierowc|kurier|osob|odbiorc|nadawc|właściciel|pesel|dow[oó]d|paszport|legitymacj|tel(?:\.|efon|\b)|kom\b|gsm|mob|komórk|kontakt|rachun)",
    )
});
// "W sprawie paczki dzwonić na numer": the number belongs to a person in spite of the parcel.
static CONTACT: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)dzwo[nń]|\b(?:sms|whatsapp|signal|umówi?)|\b(?:pod|na) (?:nr|numer)|\bmagazyn(?:u|em|ie)?\b",
    )
});
// The singular only: "umowy wew. 12" may be a department with its extension.
const RECORD: &str = r"rejestr(?:u|ze|em)?|dziennik(?:u|iem)?|dokument(?:u|em)?|regulamin(?:u|em)?|protok[oó]ł(?:u|em)?|załącznik(?:u|iem)?|formularz(?:a|em)?|raport(?:u|em)?|projekt(?:u|em)?|aneks(?:u|em)?|audyt(?:u|em)?|standard(?:u|em)?|(?:instrukcj|ewidencj|decyzj|dokumentacj)[aięą]|księ(?:ga|gi|gę|dze)|kart[aęą]|(?:procedur|uchwał|umow|notatk|teczk|norm)[aęą]|(?:zarządze|polece|zlece|rozporządze)ni(?:e|a|em)|pism(?:o|a|em)";
static NUMBERED_RECORD: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)^(?:{RECORD}|{OBJECT}) +(?:nr\.? *)?\d[\d/.-]*$"
    ))
});
// "Numer wewnętrzny" of a register, a document or a part names a thing, not a telephone.
static INTERNAL_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    let thing = format!(
        r"(?:{OBJECT}|(?:rejestr|dokument|procedur|instrukcj|regulamin|formularz|załącznik|aneks|raport|wpis|pozycj|ewidencj|decyzj|skarg|postępowani|zarządzeni|uchwał|teczk|budynk)\pL{{0,4}}\b)"
    );
    let number = r"(?:(?:nr\b\.?|numer(?:em|u)?) +wew(?:n\b\.?|\b\.?|nętrzn\pL{1,3})|wewn?\b\.? +(?:nr\b\.?|numer))";
    let verb = r"(?:ma|nosi|posiada|figuruje|(?:miał|nosił|otrzymał|dostał)[aoy]?|(?:nadan|zarejestrowan|wpisan|oznaczon|ujęt|opatrzon)[aoey])";
    expression(&format!(
        r"(?i)(?:\b{number} +(?:(?:w|do|dla) +)?{thing}(?: \pL+){{0,3}}|\b(?:{thing}[^.,;\d]{{0,60}}\b{verb}(?: \p{{Ll}}+)?,?|{verb}[^.,;\d]{{0,60}}\b{thing}(?: \pL+)? +(?:pod|jako)) +{number})(?:[ :]|\b(?:to|jest|nr)\b\.?)*$"
    ))
});
// "Rejestr umów, wew. 58", "sygnatura akt wew. 88", "oznaczenie wewnętrzne: 7": the adjective
// describes the document.
static INTERNAL_RECORD: LazyLock<Regex> = LazyLock::new(|| {
    // What a document is marked with may also be a value of its own.
    let mark = r"(?:wersj[aięą]|sygnatur[aęą]|sygn\.|symbol(?:u|em)?|kod(?:u|em)?|znak(?:u|iem)?|oznaczeni(?:e|a|em))";
    // An adjective or a genitive may follow the noun, "rejestr korespondencji", but not a verb:
    // "raport odbiera wew. 15" speaks of a person, "karta Nowacka" names one, and "raport księgowej"
    // belongs to one.
    let detail = r" (?-i:akt|dokumentu|pism|pisma|umowy|spraw|sprawy|uchwał|regulaminu|procedury|protokołu|skarg|projektu|\p{Ll}+(?:cji|ów|[eę]ń|ości)|\p{Ll}+(?:n|w|sk|ck|cz)(?:y|a|e|ą|ę|ym))";
    let entered = r"(?:oznacz|zarejestrow|wpis|opatrz|ujęt)\pL{1,4} (?:jako|pod)";
    expression(&format!(
        r"(?i)\b(?:(?:{RECORD})(?:{detail},?)?|{mark}(?:{detail})?:?|{entered}) *\bwew(?:n?\b\.?|nętrzn\pL{{1,3}}\b)(?:{detail})?(?:[ :]|\b(?:nr|numer)\b\.?)*$"
    ))
});
pub(super) static WORKER: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!(r"(?i)\b(?:{COURTESY}|{RANK}|{STAFF}|{JOB})\b")));
pub(super) static EXTENSION_LABEL: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)\bwew(?:n\b|\b|nętrzn(?:y|ego|ym)\b)\.?[ :]{0,3}(?:(?:nr|numer)\.? ?)?$")
});
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b\d{1,3}(?:[ .]\d{3})+(?:,\d{1,2})? *(?:(?:zł|złotych|złote|pln|eur|euro|usd|gbp|chf|czk|tys|mln|mld)\b|[€$£])",
    )
});
// A patron after "im." and a single word after "marki" never stand for a private person.
// The word after "firmy" may still be its owner.
static NAMESAKE: LazyLock<Regex> = LazyLock::new(|| expression(r"\bim\. *$"));
pub(super) static DIMENSION: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)^(?: *(?:[cdm]?m *)?[x×] *\d| (?:na|/) \d+(?:[.,]\d+)? *[cdm]?m\b)")
});
static DIMENSION_TAIL: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)(?:^|[\s(])\d+(?:[.,]\d+)? *(?:[cdm]?m *)?[x×] *$"));
// A counted noun agrees with its number: 2-4 take the nominative plural, the rest the genitive.
// Only endings that verbs, adjectives and adverbs hardly ever share are listed.
static COUNTED_FEW: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^ \p{Ll}*(?:[csz]je|[^aeiouyąęó\W]ki|[ae]nia|sy|py|try|\pLdy|[aeio]ty)(?:$|[\s.,;:!?)])",
    )
});
static COUNTED_MANY: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"^ \p{Ll}*(?:\p{Ll}{2}ów|[csz]ji|[^aeiouyąęó\W]ek|[aeo]ń)(?:$|[\s.,;:!?)])")
});
static NOT_COUNTED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^ (?:kiedy|nigdy|wtedy|gdy|wtorek|czwartek|piątek|poniedziałek|dzień|tydzień|styczeń|kwiecień|sierpień|wrzesień|grudzień)\b",
    )
});
// A past verb right before a long number counts; a noun there may introduce a telephone number.
// "Michał" ends like a verb, hence the small first letter.
static COUNTING: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?:(?:^|\s)\p{Ll}+(?:ł[aoy]?|li)|\pL{2,}(?:[ao]no|[ęyi]to)) +$"));
// A labelled, dialled or addressed number is an identifier whatever noun follows it.
static IDENTIFIED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:\b(?:nr|numer\pL*|id|identyfikator\pL*|kod\pL*|login\pL*|symbol\pL*|sms\pL*|\pL*dzwo[nń]\pL*)\b[^.;,]*|\b(?:na|pod|z|ze|do|od|u) +)$",
    )
});
// "120 mmHg" is a blood pressure, which stays personal.
pub(super) static MEASURED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^ *(?:mm(?:[²³23]|\b)(?:$|[^\pL]*$|[^\pL]+(?:[^h]|h[^g]))|m[²³]|m?l\b|[kmgt]?hz\b|[km]wh?\b|wh\b|(?-i:W)\b|szt\b|sztuk|zł\b|bar\b|%|°)",
    )
});
// "For 5 years" is a period; "a man of 45 years" is an age.
static PERIOD: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:przez|za|co|od|do|powyżej|poniżej|wynosi) +$"));
static AGED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:ma|miał[aoy]?|mają|wiek\pL*|skończy\pL*|mężczyzn\pL*|kobiet\pL*|pacjent\pL*|chłop\pL*|dziewczyn\pL*|dzieck\pL*|syn\pL*|córk\pL*|osob\pL*)\b",
    )
});
static YEARS: LazyLock<Regex> = LazyLock::new(|| expression(r"(?i)^ lat(?:a|ach)?\b"));
// Only a capital "W" is a watt; the small one is a preposition, as in "512 884 905 w godz. 9-17".
pub(super) static QUANTITY: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^ *(?:(?:[kmgtp]i?b(?:/s)?|[kmgt]?hz|[kmg]wh?|wh|(?-i:W)|[kmc]?m[²³23]?|m?g|kg|m?l|ton[ya]?|szt|sztuk[ai]?|zł|złotych|pln|eur|usd|euro|bar|ms|obr|bajt(?:y|ów)?|piksel[ei]|px|dpi|os[oó]b|dni|lat|godzin[ya]?|minut[ya]?|sekund[ya]?|stron[ya]?|lini[iea]|pozycji|transakcji|operacji|wiadomości|butelek|paczek|palet|kart|odsłon|kliknięć|wyświetleń|zapytań|żądań|zgłoszeń|zamówień|zdarzeń|połączeń|urządzeń)\b|(?-i:\p{Ll}{3,}ów)\b|[%‰°″])",
    )
});
// "5 m 3" is a house and a flat, "m.in." an abbreviation; neither is a length.
static NOT_METRES: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)^ *m(?:(?:\. *| +)\d|\. ?in\b)"));
static RANGE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^ ?(?:do|-|–) ?\d{1,3}(?: ?\d{3})*(?:,\d+)?"));
// Only noun endings: "Portowa 12" and "Halna 4" are streets.
const PART_OF_BUILDING: &str = r"(?:bram|ramp|dok|stanowisk|sektor|hal|wejści|okienk|peron|tor|terminal|parking|magazyn|regał|półk|palet|pięt|sal|poziom|lini|stref|zmian|brygad|etap|miejsc|port|gabinet|pokoj)(?:[aąeęiouy]|ie|em|iem|om|ów|owi|ach|ami|ze)?|okienek|gabinecie|porcie|pokój|pok\.|pomieszcze[nń]\pL{0,3}";
// "Ad 3" and "pkt 4" number a text.
static FACILITY: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)\b(?:{PART_OF_BUILDING}|klucz\pL{{0,3}}(?: (?:do|od|o|z|numer\pL{{0,2}}))+|(?:ad|art|ust|pkt|lp|poz|str|rys|tab)\.?)(?: \pL{{3,}}(?:n|w|sk|ck)(?:[aey]|ej|ego|ym|ych))?(?: *:)? +(?:(?:nr\.?|numer) +)?$"
    ))
});
// "Pokój zmieniono z 214 na 305", "zmiana sali z 2 na 7": the verb parts the noun from its number.
static MOVED: LazyLock<Regex> = LazyLock::new(|| {
    let change = r"(?:(?:z|za)mieni(?:ono|on[aey]|amy|ają|a|ł[aoy]?)|zmian[aęąyie]{1,2}|przen(?:iesiono|iesion[aey]|iesieni[aeu]|osimy)|przesunięt[aoey]|przesunięci[aeu]|przydzielon[aoey])";
    expression(&format!(
        r"(?i)\b(?:{change}(?: \pL+)? (?:{PART_OF_BUILDING})|(?:{PART_OF_BUILDING})(?: \pL+){{0,3}}? {change})(?: \pL+){{0,2}}?:? (?:ze?|na|do|w) (?:(?:nr\.?|numer\pL{{0,2}}) )?$"
    ))
});
static INSTITUTION_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:szk[oó]ł|przedszkol|żłob|lice|technik|przychodni|szpital|oddział|fili|urz[ąę]d|komisaria|aptek|sklep)\pL*(?: \pL+){0,3} (?:nr\.?|numer) $",
    )
});
// A short number alone is a part of an address only after a street or one of these words.
static NUMBERED_THING: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?:^| )(\pL{3,}) (?:nr\.?|numer) $"));
pub(super) static ADDRESS_WORD: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)^(?:dom|blok|budyn|klatk|lokal|mieszk|posesj|działk|ulic|ale[ij]|osiedl|plac)")
});
static FACILITY_CODE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^\p{Lu}{0,2}-?\d{1,5}(?:\.\d{1,3})?\pL?$"));
static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:awizo|dostawa|zamówienie|zlecenie|zgłoszenie|przesyłka|faktura|reklamacja|protokół|kontener)$",
    )
});
static HOUR: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)\b(?:o|od|do|po|przed|około|ok\.|godz\.|godzin[aęyi]e?) +$"));
static CALENDAR: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^ (?:stycznia|lutego|marca|kwietnia|maja|czerwca|lipca|sierpnia|września|października|listopada|grudnia|stopnie?|godzin[ay]?|minut[ay]?|sekund[ay]?|dni|tygodni[ae]?)\b",
    )
});
static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"^(?:[01]?\d|2[0-4])(?:[:.][0-5]\d)?(?:$|[.,;!?)\n\r]| (?:do|w|na|i|oraz|przy|przed)\b)",
    )
});
// The hall and the given name are spelled alike; a code or a purpose after the word tells them apart.
static HALL: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^hala +(?:(?:nr|numer)\b|\pL{0,2}-?\d|(?:targow|sportow|magazynow|produkcyjn|główn|widowiskow|przemysłow|montażow|przeładunkow|wystawow|dworcow|ludow|stulecia|odlotów|przylotów)\pL*)",
    )
});
// "Hala Nowa" may be a person, unless a part of the building follows.
static HALL_NAME: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)^hal(?:a \pL+(?:n|sk|ck|w)a|i \pL+(?:n|sk|ck|w)i?ej|ę \pL+(?:n|sk|ck|w)ą)$")
});
static BUILDING_PART: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^[,;]? (?:sektor|stoisk|stanowisk|bram|ramp|wejści|alejk|peron|poziom|pięt|rząd|boks)\pL{0,3} (?:nr )?\pL?-?\d",
    )
});
// "Sala" is no given name, so an adjective that agrees with it names a room.
static ROOM: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)^sal(?:a \pL+(?:n|sk|ck|w)a|i \pL+(?:n|sk|ck|w)i?ej|ę \pL+(?:n|sk|ck|w)ą)$")
});

fn within_amount(text: &str, hit: &Span) -> bool {
    let from = text.floor_char_boundary(hit.start.saturating_sub(24));
    let to = text.floor_char_boundary(text.len().min(hit.end + 24));
    AMOUNT
        .find_iter(&text[from..to])
        .any(|m| from + m.start() <= hit.start && hit.end <= from + m.end())
}

fn measures(value: &str, before: &str, after: &str) -> bool {
    // The unit of a range follows its second number.
    let after = RANGE.find(after).map_or(after, |m| &after[m.end()..]);
    QUANTITY.is_match(after)
        && !NOT_METRES.is_match(after)
        // "512 884 905 godziny 9-17" are opening hours; a long amount follows a verb or a noun.
        && !(long_number(value, before)
            && (CALENDAR.is_match(after)
                || IDENTIFIED.is_match(before)
                || PERSONAL_REFERENCE.is_match(before)))
}

fn counts(value: &str, before: &str, after: &str) -> bool {
    let digits: Vec<_> = value.bytes().filter(u8::is_ascii_digit).collect();
    let few = match digits[..] {
        [.., b'1', _] => false,
        [.., last] => matches!(last, b'2'..=b'4'),
        [] => return false,
    };
    let clause = before
        .rsplit([',', ';', '(', '–', '\u{2014}'])
        .next()
        .unwrap_or(before);
    (!long_number(value, before) || COUNTING.is_match(clause))
        && !IDENTIFIED.is_match(clause)
        && !PERSONAL_REFERENCE.is_match(clause)
        && !NOT_COUNTED.is_match(after)
        && if few { &COUNTED_FEW } else { &COUNTED_MANY }.is_match(after)
}

// "Brama 2" or "Zmiana B" as a whole. "Hala" may be a given name before the initial of a surname.
fn numbered_facility(value: &str) -> bool {
    value.rsplit_once(' ').is_some_and(|(noun, code)| {
        // "Kawnice 27, pokój 6": a number before the room belongs to an address.
        let place = FACILITY.find(&format!("{noun} ")).is_some_and(|m| {
            let rest = noun[..m.start()].trim_end_matches([' ', ',']);
            !rest.contains(|c: char| c.is_ascii_digit()) || numbered_facility(rest)
        });
        !noun.eq_ignore_ascii_case("hala")
            && place
            && (FACILITY_CODE.is_match(code)
                || (code.chars().count() == 1 && code.starts_with(char::is_uppercase)))
    })
}

fn names_a_thing(kind: &str, value: &str, before: &str, after: &str) -> bool {
    if person(kind) {
        let tail = &after[..after.floor_char_boundary(after.len().min(32))];
        return NOTICE.is_match(value)
            || form_label(value)
            || value.split(' ').all(heading)
            || (LABEL_WORD.is_match(value) && tail.trim_start_matches(' ').starts_with(':'))
            || numbered_facility(value)
            || ROOM.is_match(value)
            || (HALL_NAME.is_match(value) && BUILDING_PART.is_match(tail))
            || NAMESAKE.is_match(before)
            || RANK_ALONE.is_match(&format!("{before}{value}"))
            || (CITIES.contains(value) && TOWN_NOUN.is_match(before))
            || (PARTY_ALONE.is_match(value)
                && tail
                    .trim_start_matches(' ')
                    .starts_with(|c: char| c == ':' || (c.is_uppercase() && tail.len() > 1)))
            || (BRAND_NOUN.is_match(before) && !value.contains(' '))
            || HALL.is_match(&format!(
                "{value}{}",
                tail.lines().next().unwrap_or_default()
            ));
    }
    let numeric = value
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '.' | ',' | '-' | '/'));
    let listed = &before[..LISTED_NUMBERS
        .find(before)
        .map_or(before.len(), |list| list.start())];
    // "Telephone of the parcel's receiver" is about the receiver, whatever stands next to the value.
    let mut clause = listed
        .rsplit(|c: char| matches!(c, ',' | ';' | '(') || c.is_ascii_digit())
        .next()
        .unwrap_or(listed);
    while let Some(end) = sentence_end(clause) {
        clause = &clause[end + 2..];
    }
    let street = kind == "POSTAL_ADDRESS" && value.contains(' ')
        || POSTAL.is_match(&format!(
            "{value}{}",
            &after[..after.floor_char_boundary(after.len().min(32))]
        ));
    let short =
        matches!(kind, "POSTAL_ADDRESS" | "PERSON_ATTRIBUTE") && FACILITY_CODE.is_match(value);
    let line = after.lines().next().unwrap_or_default();
    if kind == "POSTAL_ADDRESS" && (numbered_facility(value) || NUMBERED_RECORD.is_match(value)) {
        return true;
    }
    let reference = || {
        if value.contains('/') && STOCK_DOCUMENT.is_match(before) {
            return true;
        }
        (kind != "VEHICLE_IDENTIFIER"
            && CASE_MARK.is_match(before)
            && value.bytes().all(|c| c.is_ascii_digit()))
            || CASE_NUMBER.is_match(value)
                && !PERSONAL_FILE.is_match(before)
                && CASE_FILE
                    .captures(before)
                    .and_then(|c| c.get(1))
                    .is_some_and(|gap| {
                        !PERSONAL_REFERENCE.is_match(gap.as_str())
                            && !OWN_NUMBER.is_match(gap.as_str())
                    })
    };
    // "Klucz do pokoju 214": this preposition speaks of the room, not of a person.
    let place = || {
        FACILITY.find(clause).is_some_and(|m| {
            let rest = clause[..m.start()].trim_end();
            let rest = rest
                .strip_suffix(" do")
                .or(rest.strip_suffix(" od"))
                .unwrap_or(rest);
            !PERSONAL_REFERENCE.is_match(rest)
        })
    };
    let numbered = matches!(
        kind,
        "PERSON_IDENTIFIER"
            | "DOCUMENT_IDENTIFIER"
            | "ACCOUNT_IDENTIFIER"
            | "DEVICE_IDENTIFIER"
            | "VEHICLE_IDENTIFIER"
    );
    if ((numbered || (kind == "POSTAL_ADDRESS" && !street)) && reference())
        || (numbered && FACILITY_CODE.is_match(value) && place())
    {
        return true;
    }
    if numeric
        && (DIMENSION.is_match(line)
            || DIMENSION_TAIL.is_match(before)
            || counts(value, before, line))
    {
        return true;
    }
    if kind == "PERSON_ATTRIBUTE" && numeric {
        return MEASURED.is_match(line)
            || (short && FACILITY.is_match(listed))
            || (YEARS.is_match(line) && PERIOD.is_match(before) && !AGED.is_match(before));
    }
    // A number of years is an age, never a quantity.
    if short
        && (FACILITY.is_match(listed)
            || MOVED.is_match(listed)
            || INSTITUTION_NUMBER.is_match(listed)
            || (kind == "POSTAL_ADDRESS"
                && NUMBERED_THING
                    .captures(before)
                    .and_then(|c| c.get(1))
                    .is_some_and(|noun| {
                        let street = noun.as_str().starts_with(char::is_uppercase)
                            && !opens_sentence(before, noun.start());
                        !street && !ADDRESS_WORD.is_match(noun.as_str())
                    }))
            || (kind == "POSTAL_ADDRESS" && measures(value, before, after)))
    {
        return true;
    }
    matches!(
        kind,
        "PERSON_IDENTIFIER"
            | "DOCUMENT_IDENTIFIER"
            | "ACCOUNT_IDENTIFIER"
            | "ORGANIZATION_IDENTIFIER"
            | "DEVICE_IDENTIFIER"
            | "PHONE_NUMBER"
            | "PAYMENT_CARD"
            | "POSTAL_ADDRESS"
    ) && (kind != "PAYMENT_CARD" || !card_checksum(value))
        && ((numeric && measures(value, before, after))
            || (!street
                && value.contains(|c: char| c.is_ascii_digit())
                && ((kind != "PHONE_NUMBER" && ORDER_REFERENCE.is_match(before))
                    || (OBJECT_REFERENCE.is_match(before)
                        && !PERSONAL_REFERENCE.is_match(clause)
                        && !(kind == "PHONE_NUMBER" && CONTACT.is_match(clause))))))
}

pub(super) fn contextual(text: &str, hit: &Span, scan: &mut Scan) {
    let kind = hit.category.as_str();
    let value = &text[hit.start..hit.end];
    if matches!(kind, "AUTH_SECRET" | "PAYMENT_CARD_SECURITY") {
        scan.review = Some("secret");
        return;
    }
    // "Brak" or "wakat" states that there is no value, whatever kind was expected there.
    if NOT_NAME.is_match(value) {
        return;
    }
    let before = previous_line(text, hit.start);
    let after = &text[hit.end..];
    if national_number(value) {
        push_parts(
            text,
            hit.start,
            hit.end,
            "PERSON_IDENTIFIER",
            &mut scan.spans,
        );
        return;
    }
    // The model takes some ages for amounts.
    let kind = if kind == "FINANCIAL_AMOUNT" && YEARS.is_match(after) && AGED.is_match(before) {
        "PERSON_ATTRIBUTE"
    } else {
        kind
    };
    if (person(kind) && CITIES.contains(value) && PUBLIC_PLACE.is_match(before))
        || (kind == "PERSON_ATTRIBUTE" && RATIO.is_match(before) && DIMENSIONS.is_match(value))
    {
        return;
    }
    // Loopback, unspecified and mask addresses are the same on every machine.
    if value
        .parse::<std::net::Ipv4Addr>()
        .is_ok_and(|ip| ip.is_loopback() || ip.is_unspecified() || ip.octets()[0] == 255)
    {
        return;
    }
    if kind == "PERSON_ATTRIBUTE"
        && ((value.bytes().all(|c| c.is_ascii_digit()) && CALENDAR.is_match(after))
            || (HOUR.is_match(before)
                && CLOCK.is_match(&format!(
                    "{value}{}",
                    &after[..text.floor_char_boundary(text.len().min(hit.end + 16)) - hit.end]
                )))
            || (value
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b',' | b'.'))
                && COMPUTER_UNIT.is_match(after)))
    {
        return;
    }
    if person(kind)
        && before.trim().is_empty()
        && CITIES.contains(value)
        && DATELINE.is_match(&after[..after.floor_char_boundary(after.len().min(48))])
    {
        return;
    }
    if person(kind)
        && hit.start < 32
        && text[..hit.start].trim().is_empty()
        && CITIES.contains(value)
        && (after.trim().is_empty()
            || ["– ", "\u{2014} ", "- "]
                .iter()
                .any(|prefix| after.trim_start().starts_with(prefix)))
    {
        return;
    }
    if kind == "POSTAL_ADDRESS" {
        if POSTAL.find(value).is_some_and(|m| m.len() == value.len()) {
            push_address(text, hit.start, hit.end, kind, &mut scan.spans);
            return;
        }
    }
    let part_of_address = || {
        let from = text.floor_char_boundary(hit.start.saturating_sub(160));
        let to = text.floor_char_boundary(text.len().min(hit.end + 160));
        STREET_BEFORE.is_match(before)
            || STREET_AFTER.is_match(&text[hit.end..to])
            || (LOCALITY_LABEL.is_match(before) && ADDRESS_FIELD.is_match(&text[from..to]))
    };
    let home = || LIVES.is_match(before) && !is_country(value) && !country_form(value);
    if kind == "LOCATION" && (BIRTH.is_match(before) || part_of_address() || home()) {
        push_parts(text, hit.start, hit.end, "GEO_LOCATION", &mut scan.spans);
        return;
    }
    if names_a_thing(kind, value, before, after)
        || (matches!(
            kind,
            "PERSON_IDENTIFIER" | "PHONE_NUMBER" | "POSTAL_ADDRESS" | "PERSON_ATTRIBUTE"
        ) && within_amount(text, hit))
    {
        return;
    }
    if value.len() <= 64 {
        // A numbered workstation or gate by itself does not identify a postal address.
        let end = text.floor_char_boundary(text.len().min(hit.end.saturating_add(32)));
        let tail = text[hit.end..end]
            .split(['\r', '\n', '|', ';'])
            .next()
            .unwrap_or_default();
        if tail.len() < 32 && FACILITY_REFERENCE.is_match(&format!("{before}{value}{tail}")) {
            return;
        }
    }
    if !person(kind) && value.len() <= 6 && value.bytes().all(|c| c.is_ascii_digit()) {
        // The model may take an extension for an age or for a house number.
        if EXTENSION_LABEL.is_match(before) {
            if is_extension(text, hit.start, hit.end) {
                push_parts(text, hit.start, hit.end, "PHONE_NUMBER", &mut scan.spans);
            }
            return;
        }
    }
    if (!person(kind) && value.contains(|c: char| c.is_ascii_digit()) && internal_reference(before))
        || (kind == "PERSON_ATTRIBUTE"
            && !value.contains(|c: char| c.is_ascii_digit())
            && OBJECT_LABEL.is_match(before))
    {
        return;
    }
    let public_id = (!person(kind) && PRODUCT.is_match(before))
        || (TECHNICAL_REFERENCE.is_match(before)
            && value.chars().any(|c| c.is_ascii_digit())
            && value
                .chars()
                .all(|c| c.is_alphanumeric() || "-_./".contains(c)))
        || ARTIFACT.is_match(value)
        || (TECHNICAL.is_match(before) && value.chars().all(|c| c.is_ascii_digit() || c == '-'));
    if kind == "DATE_OF_BIRTH" && DOCUMENT_DATE.is_match(before) && !BIRTH.is_match(before) {
        return;
    }
    if value.eq_ignore_ascii_case("ur")
        || (value.chars().any(|c| c.is_ascii_digit())
            && NON_BIRTH.is_match(before)
            && !before.to_lowercase().contains("urodz"))
    {
        return;
    }
    if value.to_lowercase().starts_with("ur. ")
        && value.as_bytes().get(4).is_some_and(u8::is_ascii_digit)
    {
        push_parts(
            text,
            hit.start + 4,
            hit.end - YEAR_MARK.find(value).map_or(0, |mark| mark.len()),
            "DATE_OF_BIRTH",
            &mut scan.spans,
        );
        return;
    }
    if matches!(
        kind,
        "FINANCIAL_AMOUNT"
            | "ORGANIZATION_NAME"
            | "ORGANIZATION_IDENTIFIER"
            | "PROPER_NAME"
            | "PERSON_ROLE_OR_TITLE"
            | "DOCUMENT_REFERENCE"
            | "LOCATION"
    ) {
        return;
    }
    if public_id
        && !matches!(kind,"EMAIL_ADDRESS"|"PHONE_NUMBER" if value.contains('@') || value.starts_with('+'))
        && !(kind == "PHONE_NUMBER" && CONTACT.is_match(before))
    {
        return;
    }
    if person(kind) {
        let value = value.trim_start_matches('@');
        let trimmed = PREFIX.replace(value, "");
        let name = trimmed.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if organization(name)
            || NOT_NAME.is_match(name)
            || !name.chars().any(char::is_alphabetic)
            || matches!(
                name.to_lowercase().as_str(),
                "tu" | "dla" | "od" | "pozdrawiam" | "osoba" | "pan" | "pani" | "podpis"
            )
        {
            return;
        }
        let mut start = hit.end - trimmed.len();
        // "Nowak, Anna" is one person, but in a longer list every comma parts two of them.
        let list = name.contains(',') && name.split(',').all(|part| part.trim().contains(' '))
            || before.trim_end().ends_with(',')
            || after
                .strip_prefix(", ")
                .is_some_and(|next| next.starts_with(char::is_uppercase));
        for part in name.split(|c| matches!(c, '/' | '(' | ')') || (c == ',' && list)) {
            push_parts(text, start, start + part.len(), kind, &mut scan.spans);
            start += part.len() + 1;
        }
        return;
    }
    if kind == "POSTAL_ADDRESS" && !value.chars().any(|v| v.is_ascii_digit()) {
        return;
    }
    if kind == "EMAIL_ADDRESS" && !value.contains('@') {
        return;
    }
    if sensitive(kind) {
        scan.review.get_or_insert("sensitive_context");
    }
    // The model may see only the second half of a plate.
    let plate =
        kind == "VEHICLE_IDENTIFIER" || (kind == "POSTAL_ADDRESS" && PLATE_NUMBER.is_match(value));
    let start = if plate {
        PLATE_REGION
            .find(before)
            .map_or(hit.start, |m| hit.start - m.len())
    } else if kind == "PHONE_NUMBER" {
        // "Kom. 601 334 220": the label is not a part of the number.
        hit.start
            + value
                .find(|c: char| c.is_ascii_digit() || matches!(c, '+' | '('))
                .unwrap_or(0)
    } else {
        hit.start
    };
    if kind == "POSTAL_ADDRESS" {
        push_address(text, start, hit.end, kind, &mut scan.spans);
        return;
    }
    let mark = YEAR_MARK
        .find(value)
        .filter(|_| kind == "DATE_OF_BIRTH")
        .map_or(0, |mark| mark.len());
    push_parts(text, start, hit.end - mark, kind, &mut scan.spans);
}

pub(super) fn internal_reference(before: &str) -> bool {
    // Every number passes here, and few of them follow this word.
    let inner = |word: &[u8]| word.eq_ignore_ascii_case(b"wew");
    before.as_bytes().windows(3).any(inner)
        && [&*INTERNAL_RECORD, &*INTERNAL_REFERENCE]
            .into_iter()
            .any(|rule| {
                rule.find(before).is_some_and(|m| {
                    !PERSONAL_SUBJECT.is_match(m.as_str()) && !WORKER.is_match(m.as_str())
                })
            })
}
