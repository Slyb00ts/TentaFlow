// ============ File: scan/fields.rs - Values that their own label or shape proves, and the people a label announces. ============

use super::{
    expression,
    layout::{
        columns, heading, Cell, Layout, CITIES, GAP, NAME_COLUMN, NOT_NAME, PERSON_COLUMN,
        ROLE_COLUMN, TABLE_COLUMN,
    },
    names::{may_be_name, name_shaped, organization, surname_shaped, ORGANIZATION, PERSON},
    text::{particle, person, previous_line, push_parts, sentence_end, Coverage, FUNCTION_WORD},
    things::{COURTESY, POSTAL, RANK},
    Scan,
};
use regex::Regex;
use std::sync::LazyLock;

static FIELDS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
    [
    ("EMAIL_ADDRESS",r"([\pL\pM\d_.%+-]+@(?:[\pL\pM\d-]+\.)+[\pL]{2,})\b"),
    ("PERSON_IDENTIFIER",r"\bpesel[ \t]*[:=]?[ \t]*(\d(?:[ -]?\d){10})\b"),
    ("PERSON_IDENTIFIER",r"\b(?:nr\.?|numer|identyfikator|id|kod)(?: \pL+)? (?:pracowni(?:ka|cy|czy)|pacjent(?:a|ki)|ubezpieczon(?:ego|ej)|klient(?:a|ki)|student(?:a|ki)|ucznia|uczennicy|kierowcy|osobowy|kadrowy|personalny|służbowy|albumu|akt osobowych(?: pracowni(?:ka|cy))?)\b[ \t]*(?:nr\.?|numer)?[ \t]*[:=]?[ \t]*([\pL\d]+(?:[-‐‑–/._][\pL\d]+)*)"),
    ("DOCUMENT_IDENTIFIER",r"\b(?:(?:nr\.?|numer) (?:legitymacji|prawa jazdy|karty pobytu)(?: \pL+)?|(?:legitymacja(?: \pL+)?|prawo jazdy|karta (?:pobytu|pracownika|pacjenta|studenta)) (?:nr\.?|numer))[ \t]*[:=]?[ \t]*((?-i:[A-Z]{1,3} )?[\pL\d]+(?:[-‐‑–/._][\pL\d]+)*)"),
    ("ORGANIZATION_IDENTIFIER",r"\b(?:nip(?: ue)?|krs)[ \t]*[:=]?[ \t]*((?:pl)?\d(?:[ -]?\d){9})\b"),
    ("ORGANIZATION_IDENTIFIER",r"\bregon[ \t]*[:=]?[ \t]*(\d{9}(?:\d{5})?)\b"),
    ("DOCUMENT_IDENTIFIER",r"\b(?:dow(?:ód|od)\pL{0,3}|dow\.(?: ?os\.)?|tożsamości|paszport\pL{0,3})(?: (?:osobist\pL+|tożsamości|seri\pL+|nr\b\.?|numer\pL*|i\b|o\b|to\b|jest|ma\b|polski\pL*)){0,5}[ \t]*[:=]?[ \t]*(?:\r?\n)?([a-z]{2,3}[ -]?\d{6,7})\b"),
    ("DOCUMENT_IDENTIFIER",r"\bpaszport\pL{0,3}(?: seri\pL+(?: i)?)? (?:nr\.?|numer\pL*)[ \t]*[:=]?[ \t]*(?:\r?\n)?([a-z]{0,2}[ -]?\d{5,9}[a-z]?)\b"),
    // The owner may stand between the document and its number.
    ("DOCUMENT_IDENTIFIER",r"\b(?:dow(?:ód|od)\pL{0,3} osobist\pL+|paszport\pL{0,3}|kart\pL{1,2} pobytu|legitymac\pL+)\b[^.;\r\n\d]{1,60}?\b((?-i:[A-Z]{2,3})[ -]?\d{6,7})\b"),
    ("PERSON_IDENTIFIER",r"\b(?:pracowni|pacjent|klient|ubezpieczon|student|ucze[nń]|uczni|uczennic|kierowc)\pL{0,4} (?:o )?(?:nr\b\.?|numer(?:ze)?|id|identyfikator(?:ze)?)[ \t]*[:=]?[ \t]*((?:[\pL\d]{1,6}[-/.])?\d{3,}(?:[-/.][\pL\d]+)*)\b"),
    ("BANK_ACCOUNT_IDENTIFIER",r"\b(?:iban|rachunek|numer konta)[ \t]*[:=]?[ \t]*((?:pl)?\d{2}(?:[ -]?\d{4}){6})\b"),
    ("BANK_ACCOUNT_IDENTIFIER",r"\b(pl\d{2}(?:[ -]?\d{4}){6})\b"),
    ("BANK_ACCOUNT_IDENTIFIER",r"\b(?:rachunek|rachunku|konto|konta)(?: \pL+){0,4}[ \t]*[:=]?[ \t]*((?:pl)?\d{2}(?:[ -]?\d{4}){6})\b"),
    ("BANK_ACCOUNT_IDENTIFIER",r"\b(\d{2}(?: \d{4}){6})\b"),
    ("PAYMENT_CARD",r"\bkart[aąęy](?: \pL+){0,3}[ \t]*[:=]?[ \t]*(\d{4}(?:[ -]?\d{4}){3})\b"),
    ("VEHICLE_IDENTIFIER",r"\b(?:tablic\pL{1,3} rejestracyjn\pL{1,3}|(?:nr\.?|numer\pL*) rej(?:estracyjn\pL{1,3}|\.)|rej\.)[ \t]*[:=]?[ \t]*([a-z]{2,3} ?[a-z0-9]{3,5})\b"),
    ("VEHICLE_IDENTIFIER",r"\b(?:pojazd|samoch[oó]d|aut[oaeu]|ciągnik|naczep|przyczep|motocykl)\pL{0,3} +(?:(?:o|nr\.?|numer\pL*) +){0,2}((?-i:[BCDEFGKLNOPRSTWZ][A-Z](?: ?\d(?:\d{2}[\dA-Z]{2}|[A-Z]\d{3}|[A-Z]{2}\d{2})|[A-Z] ?(?:\d{2}[\dA-Z]{2,3}|\d[A-Z](?:\d{2}|[A-Z]\d)|[A-Z]\d{2}[\dA-Z]|[A-Z]{2}\d{2}))))\b"),
    ("PHONE_NUMBER",r"((?:\+|00)48[ .-]?(?:\d{3}[ .-]?\d{3}[ .-]?\d{3}|\(?\d{2}\)?[ .-]?\d{3}[ .-]?\d{2}[ .-]?\d{2}))\b"),
    ("PHONE_NUMBER",r"\b(?:tel(?:efon)?\.?(?: (?:kom|służb|pryw|dom|stacj|kontakt)\pL*\.?)?|numer kontaktowy|phone|mobile|faks|fax|kom\.|(?:nr\.?|numer) (?:służbowy|bezpośredni|prywatny|stacjonarny|domowy|komórkowy))[ \t]*[:=]?[ \t]*(\(?\+?\d(?:(?:[- .]|\)[ -]?| ?\()?\d){6,14})\b"),
    ("POSTAL_ADDRESS",r"\b((?:ul\.|al\.|os\.|pl\.|ulica|aleja|plac) +[^,\n\r\t|;:]{1,90}? +\d+[a-z]?(?:[-–/]\d+[a-z]?)*(?:,? *\b(?:m|lok|mieszk)(?:\.|ani[ea]|al)? *\d+[a-z]?)?)\b"),
    ("POSTAL_ADDRESS",r"\bulica *:[ \t]*((?-i:\p{Lu})[^,;|:\t\r\n]{1,60}?)(?: *[,;|\t\r\n]| {2}| *$| (?:nr|numer|kod)\b)"),
    ("AUTH_SECRET",r#"\b(?:hasło|password|api[-_ ]?key|secret|access[-_ ]?token|authorization)[ \t]*["']?[ \t]*[:=][ \t]*["']?((?:bearer )?[^ \t\r\n,"'<>]{3,})"#),
    ("AUTH_SECRET",r"\b((?:sk-|ghp_|github_pat_)[a-zA-Z0-9_-]{18,})\b"),
].into_iter().map(|(name,pattern)|(name,expression(&format!("(?i){pattern}")))).collect()
});
pub(super) static POSTCODES: LazyLock<Regex> = LazyLock::new(|| expression(r"\b\d{2}-\d{3}\b"));
// The columns of a form may stand between the code and its town.
static TOWN_AFTER_CODE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^ *[|;,\t]? *(\p{Lu}[\pL-]+(?: \p{Lu}[\pL-]+){0,3})"));
static COMPANY: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"(?i)\b(?:z firmy|ze spółki|w firmie)\s+([^,\n\r|;()]{2,128}?)\s+\(krs\b")
});
static NAME_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r#"(?im)\b(imię(?: i nazwisko)?|nazwisko(?: i imię)?|first name|last name|full name|imię ojca|imię matki|nazwisko rodowe|wnioskodawca|pacjent(?:ka)?|osoba upoważniona|podpis(?: pod protokołem)?|odbiorca|adresat(?:ka)?|właściciel(?:ka)?|klient(?:ka)?|danych klienta|osoba zgłaszająca|operator|do|od|z|kontakt)(?: (?:pracownika|pracownicy|ucznia|uczennicy|pacjenta|pacjentki|zleceniobiorcy|wnioskodawcy|osoby (?:zgłaszającej|uprawnionej|upoważnionej|kontaktowej)|klienta|klientki|uczestnika|uczestniczki|rodzica|opiekuna|opiekunki|ubezpieczonego|ubezpieczonej|kierowcy|pełnomocnika|podatnika|podatniczki|odbiorcy|nadawcy|dłużnika|podpisującego|podpisującej))?(?: *:[ \t]*|\t+)([^\r\n,|;<>:"“”()]{1,160})"#,
    )
});
// Bodies that never carry the name of a private owner, unlike a shop or a warehouse.
pub(super) static PUBLIC_BODY: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:gmin[aęąy]|miast[oa]|powiat(?:u|owi|em)?|województw[oa]|skarb(?:u|owi|em)? państwa|szkoł[aęąy]|przedszkol[ea]|prokuratur[aęąy]|sąd(?:u|owi|em)?|ministerstw[oa]|parafi[aęąi]|rad[aęąy] (?:nadzorcz|gmin|miast|miejsk|powiat|rodziców|pedagogiczn)\pL{0,3}|komend[aęąy]|izb[aęąy]|inspektorat(?:u|em)?)\b",
    )
});
pub(super) static PRODUCT: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:\b(?:numer|nr|identyfikator|kod|model|nazwa|wersja|indeks|masa|suma kontrolna)\b[^\r\n;|]{0,40}\b(?:produktu|urządzenia|zamówienia|towaru|części|partii|formularza|koloru|magazynu)|\b(?:części|produkt|kod magazynu|suma kontrolna|wersja|rozdział|model|opcji|modułu|trybie|instrukcja|instrukcji|opcja|systemu|magazyn|seria|opisu|wersji))[\s:\d.#-]{0,36}$",
    )
});
// A table of people may also list equipment numbers, so only these headings speak for the person.
// The kind of the values and how many digits they have at least.
static PERSONAL_COLUMN: LazyLock<Vec<(&str, usize, Regex)>> = LazyLock::new(|| {
    [
        ("PERSON_IDENTIFIER", 2, r"pesel|(?:nr\.?|numer|id|identyfikator|kod) (?:ewidencyjny|kadrowy|osobowy|personalny|służbowy|albumu|(?:pracowni|pacjent|klient|student|uczni|uczennic|ubezpieczon|kierowc)\pL{1,3})"),
        ("DOCUMENT_IDENTIFIER", 2, r"(?:seria i )?(?:nr\.?|numer) (?:dowodu(?: osobistego)?|paszportu|legitymacji|prawa jazdy|karty pobytu)|dowód(?: osobisty)?|paszport"),
        ("PHONE_NUMBER", 1, r"(?:(?:nr\.?|numer|tel\.?|telefon) )?wew(?:n?\.?|nętrzny)"),
        ("PHONE_NUMBER", 7, r"(?:(?:nr\.?|numer) )?(?:tel\.?|telefon(?:u)?(?: kontaktowy| służbowy| prywatny| komórkowy)?|kom\.|kom[óo]rka)|(?:\pL+ )?(?:telefon|phone|mobile)(?: number)?"),
        ("DATE_OF_BIRTH", 2, r"data ur(?:\.|odzenia)|birth ?date|date of birth"),
        ("BANK_ACCOUNT_IDENTIFIER", 2, r"(?:(?:nr\.?|numer) )?(?:konta|rachunku|konto|rachunek)(?: bankowego)?"),
    ]
    .into_iter()
    .map(|(kind, digits, heading)| (kind, digits, expression(&format!("(?i)^(?:{heading})$"))))
    .collect()
});
// Such a field speaks of a person whatever stands around it.
pub(super) const HOME: &str = r"(?:(?:miasto|miejscowo(?:ść|sc)|miejsce|adres) (?:i data )?(?:(?:stałego|czasowego) )?(?:zamieszkania|zameldowania|pobytu|ur(?:odzenia|\.))|zam(?:ieszkał|eldowan)[yae]|(?:place|city|town) of (?:birth|residence)|birth ?place)";
static HOME_BEFORE: LazyLock<Regex> = LazyLock::new(|| expression(&format!(r"(?i)\b{HOME} +$")));
static COLUMN_VALUE: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^[+(]?[\pL\d]+(?:[ ./()–-]{1,2}[\pL\d]+)*$"));
// The sides of a case or a contract and the people who conduct it.
pub(super) const PARTY: &str = r"powod(?:a|owi|em|zie|owie|ów|om|ami)|powód(?:k[aięąo]|ce|ek)?|pozwan\pL{1,3}|wnioskodawc\pL{1,4}|uczestni[kc]\pL{0,4}|skarżąc\pL{1,4}|oskarżon\pL{1,3}|obwinion\pL{1,3}|podejrzan\pL{1,3}|pokrzywdzon\pL{1,3}|poszkodowan\pL{1,3}|sprawc\pL{1,4}|świad(?:ek|k\pL{1,4})|bieg(?:ł\pL{1,3}|li)|dłużni[kc]\pL{0,4}|stron(?:a|y|ie|ę|ą|om)|pełnomocni[kc]\pL{0,4}|obroń?c\pL{1,4}|spadko(?:dawc|bierc)\pL{1,4}|zlecenio(?:dawc|biorc)\pL{1,4}|przeciwni[kc]\pL{0,4}|(?:wy)?najemc\pL{1,4}|(?:wynajmując|kupując|sprzedając)\pL{1,4}|sędzi(?:a|ego|emu|ą|owie|ów|om|ami|na)|ławni[kc]\pL{0,4}|(?:wierzyciel|kurator|prokurator|interwenient|notariusz|protokolant|komornik|referent)(?:a|owi|i?em|u|ze|cie|y|zy|ci|e|i|ów|om|ami|k[aięąo]|ce|ek)?";
pub(super) const STAFF: &str = r"pracowni(?:k|ca)|kierowca|brygadzist(?:a|ka)|kierowni(?:k|czka)|opiekun(?:ka)?|lekar(?:z|ka)|nauczyciel(?:ka)?|uczeń|uczennica|pacjent(?:ka)?|student(?:ka)?|przełożon[ya]|zastęp(?:ca|czyni)|prowadząc[ya]|dyżurn[ya]|autor(?:ka)?|recenzent(?:ka)?|lokator(?:ka)?";
const ATTENDING: &str = r"dyżur(?:y|uje|ują)?|zastępuj(?:e|ą)|zastępstw[oa]|(?:nie)?obecn[aeiy]|zaproszen[iy]|prelegen(?:t|tka|ci)|członkowie";
// "Lista obecnych na zebraniu", "Skład komisji": every line below is a person.
const PEOPLE_LIST: &str = r"(?:imienn[ay][ \t]+)?(?:lista|wykaz|spis|podpisy)(?:[ \t]+imienn[ay])?[ \t]+(?:osób|(?:nie)?obecn(?:ych|ości)|gości|uczestni(?:ków|czek)|zaproszonych|członków|pracowników|pasażerów|uczniów|studentów|pacjentów|zawodników|kandydatów|lokatorów|mieszkańców|oczekujących|zapisanych)|skład[ \t]+(?:komisji|zespołu|zarządu|delegacji|obsady)|dyżury[ \t]+(?:w|na|od|do|dnia)|osoby[ \t]+(?:nie)?obecne|(?:nie)?obecni|zaproszeni|członkowie|goście|pasażerowie|zawodnicy|kandydaci";
pub(super) const ABBREVIATED: &str =
    r"(?:prof|dr|mgr|inż|hab|lek|mec|adw|ks|gen|płk|mjr|kpt|sierż|bp|abp)\.";
// The parties of a contract may be companies; these roles belong to people only.
static HUMAN_ROLE: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)^(?:{STAFF}|{ATTENDING}|(?:świad|bieg[łl]|oskarżon|obwinion|podejrzan|sprawc|spadko|sędzi|protokolant|obroń?c|ławni|kurator|komornik|notariusz|referent|prokurator)\pL*)\b"
    ))
});
// "Świadek nr 2: Mróz", "Biegli: Stern, Bąk": a surname alone, often a common noun as well.
static ROLE_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?m)(?:^|[;|\t,(]|\. | {{2}})[ \t]*((?i:{PARTY}|{STAFF})(?:[ \t]+[\p{{Ll}}\d]+\.?){{0,3}}|(?i:{ATTENDING})|(?i:{PEOPLE_LIST})(?:[ \t]+[\pL\d.-]+){{0,6}})[ \t]*(?::[ \t]*(?:\r?\n[ \t]*)?|[–-][ \t]+|\r?\n[ \t]*(?:\r?\n[ \t]*)?)(?:(?:\d{{1,2}}[.)]|[–•*-])[ \t]*)?(\p{{Lu}}[^\r\n;|\t(:]{{1,120}})"
    ))
});
// "Powód Kłos wniósł": the same roles inside a sentence.
static PARTY_NAME: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"\b((?i:{PARTY}))(?: postępowania)? (\p{{Lu}}[\pL\pM'’ʼ‐‑-]+(?: \p{{Lu}}[\pL\pM'’ʼ‐‑-]+){{0,2}})"
    ))
});
// "Powód" is also a reason and "strona" a page, unless the text speaks of a case.
static DOUBLE_MEANING: LazyLock<Regex> =
    LazyLock::new(|| expression(r"(?i)^(?:powód|powody|strona|strony)\b"));
static REASON: LazyLock<Regex> = LazyLock::new(|| expression(r"(?i)^pow[oó]d"));
static PROCEEDINGS: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:poz(?:ew|wu|wem|wie|wy|wan\pL{1,3})\b|sąd(?:u|em|zie|owi|ow\pL{1,3})?\b|sygn|wyrok|rozpraw|orzecz|apelac|postępowani|powództw|wnioskodawc|uczestni[kc]|pełnomocni[kc]|komorni[kc]|mediac|(?:wydział\pL{0,3}|kodeks\pL{0,3}) (?:cywiln|karn))",
    )
});
static NEXT_LABEL: LazyLock<Regex> = LazyLock::new(|| expression(r"^(?: [\p{Ll}\d.-]+){0,3} *:"));
static SEVERAL: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:\pL+(?:owie|cy|ci|[^y]ni|li)|strony|dyżur|zastępstw|goście|osoby|lista|wykaz|spis|skład|podpisy|imienn)",
    )
});
pub(super) static LISTED: LazyLock<Regex> =
    LazyLock::new(|| expression(r", *| +(?:(?:i|oraz|za|/) +|\d{1,2}[.)] +)"));
// One item of a list written below its label.
pub(super) static ITEM: LazyLock<Regex> = LazyLock::new(|| {
    expression(r"^[ \t]*(?:\d{1,2}[.)]|[–•*-])[ \t]*(\p{Lu}[^\r\n;|\t(:]{0,120})[;,.]?\s*$")
});
static VALUE_END: LazyLock<Regex> = LazyLock::new(|| expression(r" {2,}| \d"));
// The rank between the courtesy form and the surname hides the name from the model. Without it,
// "pana" and "państwa" may only say whose thing follows: "Państwa Dane".
static ADDRESSED: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"\b(?:(?i:panu|panem|panią|panom|panami|{ABBREVIATED}) +|(?i:(?:{COURTESY}) +(?:{RANK})) +)(\p{{Lu}}[\pL\pM'’ʼ‐‑-]+(?: \p{{Lu}}[\pL\pM'’ʼ‐‑-]+){{0,2}})"
    ))
});
static ROLE_LINE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?im)^[ \t]*(?:osoba (?:upoważniona|kontaktowa|odpowiedzialna)|imię i nazwisko|nazwisko i imię|pracownik|kontrahent|wnioskodawca|podpisujący|pełnomocnik|dane pacjenta|podpis)[ \t]*:?[ \t]*\r?\n[ \t]*([\pL\pM'’ʼ‐‑–. -]{1,90})\r?\n[ \t]*([\pL\pM'’ʼ‐‑–. -]{1,90})(?:[ \t]*\r?$)",
    )
});
static CAPITAL_SIGNATURE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?m)^[ \t]*([\p{Lu}\pM'’ʼ‐‑– -]{2,72})\r?\n[ \t]*([\p{Lu}\pM'’ʼ‐‑– -]{2,72})\r?\n[ \t]*(?i:podpis|sygnatura)\b",
    )
});
static CLIENT_FIELD: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r#"(?i)(?:^|[;|\n])\s*(?:operator|osoba zgłaszająca|pełnomocnik|wnioskodawca|kierowca|uczestnik|autor|kontakt osobisty|konsultant)[ \t]+([^;|:\r\n]{2,90})(?:$|[;|\r\n])"#,
    )
});
// The plural of a surname after "państwo" or "rodzina"; the endings rule out states and series.
static FAMILY: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"\b(?i:państw(?:o|a|u|em)|rodzin(?:a|y|ie|ę|ą)|małżeństw(?:o|a|u|em)) (\p{Lu}[\pL\pM'’ʼ‐‑-]*(?:owie|scy|ccy|dzcy|[sc]kich|dzkich|[sc]kim|dzkimi?|[sc]kimi|ów|ami|om))\b",
    )
});
static QUOTED_SURNAME: LazyLock<Regex> = LazyLock::new(|| {
    expression(r#"(?i)[«„"]([\pL\pM'’ʼ‐‑– -]{1,70})[»”"][^.!?\r\n]{0,48}\bnazwisk(?:iem|o|u|a)\b"#)
});
static QUOTED_PERSON: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r#"(?i)\b(?:zeznając[ya]|pełnomocni(?:k|czka)|wnioskodawca|osoba (?:zgłaszająca|badana|podpisana|upoważniona)|świadek|przedstawiciel|pracownik|pacjent|kierowca|podpisan[ya]|nazwisko|nazwiskiem|dane osobowe)(?:\s+jako)?[ \t:=]*[„«"“]([\pL\pM'’ʼ‐‑–. -]{1,90})[»”"]"#,
    )
});
static EAST_ASIAN_PERSON: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:申请人|申請人|氏名|姓名|担当者|联系人|收件人|성명|신청인)(?:是|为|為|は)?[：: \t]*([\p{Han}\p{Hangul}\p{Hiragana}\p{Katakana}]{2,12})",
    )
});
static POLISH_FOREIGN_PERSON: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:podpis(?:ał|ała)?|osob[ayę] (?:upoważnion[aeą]|badan[aeą]|zgłaszając[aeą])|dla|w imieniu|z upoważnienia|panią?|pana?|od|do rąk|pełnomocnik|uczestnik|nazwisko|imię|wnioskodawca|odbiorca|adresat|nadawca|kontakt|(?:rozmow\w*|spotkan\w*|kontakt\w*|konsultacj\w*)[^.;\r\n|]{0,90}\bz|(?:w (?:zgłoszeniu|dokumencie|piśmie|aktach|protokole))\s+(?:pojawia się|figuruje|występuje)(?: też| również)?)\b[ :|\t\r\n]+([\p{Han}\p{Hangul}\p{Hiragana}\p{Katakana}]{2,12})",
    )
});
static PERSON_OTHER_SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:\b(?:tu|przedstawiam się|nazywam się|mówi|odbiorca|adresat|pełnomocnik|اسم المستلم|الاسم|المستند إلى|إرسال إلى)\b[: \t]+)([\p{Arabic}\pM]+(?: [\p{Arabic}\pM]+){1,5})",
    )
});
static IN_COUNTRY: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:polsce|niemczech|czechach|ukrainie|litwie|łotwie|węgrzech|włoszech|anglii|szkocji|kanadzie|chinach|indiach|wietnamie|stanach zjednoczonych)$",
    )
});
pub(super) static LABEL_WORD: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:data|drug(?:a|ie)|nr|numer|kraj|klasa|rok|rocznik|rodzaj|typ|status|stan|adres|miejsce|miejscowość|kod|ulica|dział|oddział|stanowisko|funkcja|pokój|lokal|imię|imiona|nazwisko|pesel|nip|regon|tel|telefon|e-?mail|obywatelstwo|narodowość|płeć|wiek|podpis|pieczęć|uwagi|okres|termin|kwota|pojazd|trasa|wymiar|umowa|język|waluta|temat|dotyczy|godzina|dokument)\b\.?(?: [\pL\d./-]+){0,3}$",
    )
});
// Names of countries that nobody bears, unlike "Polska", "Kuba" or "Iran".
const COUNTRIES: &str = r"ukraina|białoruś|rosja|gruzja|azerbejdżan|mołdawia|łotwa|estonia|niemcy|czechy|słowacja|węgry|rumunia|bułgaria|turcja|grecja|włochy|hiszpania|portugalia|francja|belgia|holandia|niderlandy|wielka brytania|anglia|szkocja|irlandia|szwecja|norwegia|finlandia|islandia|szwajcaria|austria|słowenia|chorwacja|serbia|bośnia(?: i hercegowina)?|czarnogóra|(?:północna )?macedonia(?: północna)?|albania|kosowo|stany zjednoczone|usa|kanada|meksyk|brazylia|argentyna|kolumbia|wenezuela|ekwador|boliwia|urugwaj|paragwaj|japonia|chiny|korea południowa|wietnam|tajlandia|indie|pakistan|bangladesz|sri lanka|filipiny|indonezja|malezja|singapur|mongolia|kazachstan|uzbekistan|kirgistan|tadżykistan|turkmenistan|afganistan|irak|syria|jordania|palestyna|arabia saudyjska|jemen|egipt|libia|tunezja|algieria|maroko|nigeria|kamerun|etiopia|somalia|uganda|tanzania|mozambik|zimbabwe|rpa|australia|nowa zelandia";
pub(super) static COUNTRY_TAIL: LazyLock<Regex> =
    LazyLock::new(|| expression(&format!(r"(?i)(?:^| +)(?:{COUNTRIES})$")));
pub(super) static COUNTRY_OR_NAME: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)(?:^| +)(?:polska|litwa|armenia|dania|malta|cypr|kuba|peru|chile|iran|liban|izrael|nepal|ghana|senegal|kenia|sudan|kongo|angola|korea)$",
    )
});
pub(super) static OF_COUNTRY: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)^(?:ukrainy|białorusi|rosji|gruzji|armenii|azerbejdżanu|mołdawii|litwy|łotwy|estonii|niemiec|czech|słowacji|węgier|rumunii|bułgarii|turcji|grecji|włoch|hiszpanii|portugalii|francji|belgii|holandii|niderlandów|wielkiej brytanii|irlandii|danii|szwecji|norwegii|finlandii|islandii|szwajcarii|austrii|słowenii|chorwacji|serbii|czarnogóry|macedonii|albanii|kosowa|stanów zjednoczonych|usa|kanady|meksyku|brazylii|argentyny|kolumbii|wenezueli|ekwadoru|kuby|peru|chile|japonii|chin|korei(?: południowej)?|wietnamu|tajlandii|indii|pakistanu|bangladeszu|nepalu|sri lanki|filipin|indonezji|malezji|mongolii|kazachstanu|uzbekistanu|kirgistanu|tadżykistanu|turkmenistanu|afganistanu|iranu|iraku|syrii|libanu|jordanii|izraela|palestyny|egiptu|libii|tunezji|algierii|maroka|nigerii|ghany|kamerunu|senegalu|kenii|etiopii|somalii|sudanu|ugandy|tanzanii|konga|angoli|australii|polski|rp|rzeczypospolitej(?: polskiej)?|unii europejskiej) +",
    )
});
// "Kłos, ur. ...", "Kłos (tel. ...)": such a detail follows a person or an office, and the second
// reading tells the two apart. A room says less, because every printer has one.
static DETAILED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?m)(?:^|[;|\t]|\. )[ \t]*(\p{Lu}[\pL\pM'’ʼ‐‑-]+)(?:, *| \()(?i:tel(?:efon)?\b|kom\.|wew(?:n|nętrzny)?\b|ur\.|urodz|zam\.|zamieszk|pesel\b|dow\.|(?:lat|wiek)\b|e-?mail\b)",
    )
});
// "Rejestr prowadzi Kłos (wew. 15)", "Dyżurny Kłos: wew. 15". After a comma or a dash the name of a
// department is as likely: "Spis telefonów - Kadry, wew. 15".
static REACHED: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"\pL (\p{Lu}[\pL\pM'’ʼ‐‑-]+)(?:,|:| \(| [–-]) *(?i:tel(?:efon)?|kom|wew(?:n|nętrzny)?)\b[^\pL\r\n]{0,16}\d",
    )
});
pub(super) const DATE: &str = r"(?:\d{1,4}[./-]\d{1,2}[./-]\d{2,4}|\d{1,2} (?:stycznia|lutego|marca|kwietnia|maja|czerwca|lipca|sierpnia|września|października|listopada|grudnia) \d{4})";
pub(super) const PLACE: &str = r"\p{Lu}[\pL\pM'’ʼ‐‑-]+(?: (?:(?:nad|pod|de|del|do|la|el|am|an der) )?\p{Lu}[\pL\pM'’ʼ‐‑-]+){0,3}";
static BIRTH_PLACE: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"\b(?i:ur\.|urodz(?:on[yae]|eni|ił[aeo]?m? się))(?:[\s,]|{DATE}|\d{{4}}|(?i:dnia|w dniu|roku)\b|r\.)*\s(?i:we?) ({PLACE})|\b(?i:{HOME})(?:(?: \(?\pL+\)?)?[ \t]*(?:\t|:(?:[ \t]*\r?\n)?)| )[ \t]*({PLACE})"
    ))
});
static BIRTH_DATE: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"(?i)\b(?:urodz(?:on[yae]|eni|ił[aeo]?m? się)|(?:data )?ur\.|(?:data|data i miejsce|miejsce i data) urodzenia|date of birth|(?:data i miejsce|miejsce i data) ur\.)[ \t]*:?(?:[ \t]*\r?\n)?(?:[^\d\n\r.;:]{{0,60}}[ ,])?[ \t]*({DATE})\b"
    ))
});
pub(super) const LIVING: &str = r"zam\.|(?:za)?mieszka(?:m|my|cie|ją|ł\pL{0,3}|li\pL{0,3})?|zamieszkuj\pL{1,3}|zameldowan\pL{1,3}";
static RESIDENCE: LazyLock<Regex> = LazyLock::new(|| {
    expression(&format!(
        r"\b(?i:{LIVING}):?(?:,? \p{{Ll}}{{3,}}){{0,2}}?,?(?: (?i:przy|na|pod) [^,.;:\n\r]{{2,60}}?| (?i:ul|al|os|pl)\. [^,;:\n\r]{{2,60}}?\d[^ ,;:\n\r]*)? (?i:we?|pod|koło) ({PLACE})"
    ))
});
// A number of a parcel, an order or a device names a thing, also when an adjective or a noun
// stands between the label and the value.
pub(super) static ORDER_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?i)\b(?:nr|numer|id|kod)\.?\s+(?:zamówie[nń]i?\pL{0,3}|zlece[nń](?:i\pL{1,3})?|przesyłe?k\pL{0,3}|pacze?k\pL{0,3}|dostaw(?:y|om|ach)?|faktur\pL{0,3}|palet\pL{0,3}|parti\pL{0,3}|inwentarzow\pL{1,3}|inw)\b\.?(?:\s+(?:klient|odbiorc|nadawc|\pL+(?:ej|ego|ych)\b)\pL*){0,2}[ \t:#]*$",
    )
});
static NOT_STREET: LazyLock<Regex> = LazyLock::new(|| {
    expression(
        r"(?:^(?i:plac) (?:budowy|zabaw|manewrow|składow)| (?:jest|są|będ(?:zie|ą)|był[aoy]?|został[aoy]?|zostan(?:ie|ą)|przez) )",
    )
});
static TIME_STAMP: LazyLock<Regex> =
    LazyLock::new(|| expression(r"^(?:19|20)\d\d(?:0[1-9]|1[0-2])(?:0[1-9]|[12]\d|3[01])"));
static DIGIT_GROUPS: LazyLock<Regex> = LazyLock::new(|| expression(r"\d(?:[ .-]?\d)*[ .-]?$"));

fn polish_account(value: &str) -> bool {
    let digits: Vec<_> = value
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|d| (d - b'0') as u32)
        .collect();
    if digits.len() != 26 {
        return false;
    }
    digits[2..]
        .iter()
        .chain(&[2, 5, 2, 1])
        .chain(&digits[..2])
        .fold(0, |rem, digit| (rem * 10 + digit) % 97)
        == 1
}

// "Kierowca" may stand before a name or open an ordinary sentence. Only the shape of the value
// tells them apart; a value written small is left to the second reading.
pub(super) fn labelled_people(text: &str) -> Vec<(usize, usize)> {
    let mut found = vec![];
    for rule in [
        &*ROLE_LINE,
        &*CAPITAL_SIGNATURE,
        &*CLIENT_FIELD,
        &*FAMILY,
        &*QUOTED_SURNAME,
        &*PERSON_OTHER_SCRIPT,
        &*EAST_ASIAN_PERSON,
        &*POLISH_FOREIGN_PERSON,
        &*QUOTED_PERSON,
    ] {
        for capture in rule.captures_iter(text) {
            let values = capture.iter().skip(1).flatten().map(|m| {
                let name = m.as_str().trim();
                let start = m.start() + m.as_str().find(name).unwrap_or_default();
                (start, start + name.len())
            });
            let values: Vec<_> = values.collect();
            if values
                .iter()
                .all(|&(start, end)| may_be_name(&text[start..end]))
            {
                found.extend(values);
            }
        }
    }
    found
}

// "Opiekun: Zoë Ng Nr sprawy: ...": the last word with a capital opens the next label, unless
// a comma shows that the label is written small.
fn before_label(text: &str, start: usize, end: usize) -> usize {
    if !NEXT_LABEL.is_match(&text[end..]) {
        return end;
    }
    let mut value = text[start..end].trim_end();
    while let Some((rest, _)) = value
        .rsplit_once(' ')
        .filter(|(_, word)| !word.starts_with(char::is_uppercase))
    {
        value = rest;
    }
    if !value.ends_with([',', '.']) {
        value = value.rsplit_once(' ').map_or("", |(rest, _)| rest);
    }
    start + value.len()
}

fn next_label(value: &str) -> bool {
    heading(value) || form_label(value) || LABEL_WORD.is_match(value)
}

// Where a known label opens in "Kłos Data wpływu", the text before a colon. The last capital opens
// it, so a surname that is a label as well stays with the value.
pub(super) fn label_start(value: &str) -> Option<usize> {
    let spaces = value.rmatch_indices(' ');
    let starts = spaces.map(|(at, _)| at + 1);
    starts
        .take(4)
        .chain([0])
        .filter(|&at| next_label(&value[at..]))
        .max_by_key(|&at| (value[at..].starts_with(char::is_uppercase), at))
}

// The part before a colon that is still the value. An unknown label counts only behind a wide gap,
// because the last word may belong to the name as well.
fn before_next_label(value: &str) -> &str {
    let value = value.trim_end();
    let at = label_start(value).or_else(|| GAP.find_iter(value).last().map(|gap| gap.end()));
    value[..at.unwrap_or(value.len())].trim_end()
}

// "Ewa Kłos zamieszkała w Koninie": the part before the sentence that goes on behind the name, or
// before the rest of a label when a colon follows.
pub(super) fn before_prose(value: &str, colon: bool) -> &str {
    let spaces = value.match_indices(' ');
    let tail = spaces
        .map(|(at, _)| (at, &value[at + 1..]))
        .find(|(_, rest)| {
            let word = rest.split(' ').next().unwrap_or_default();
            word.starts_with(char::is_lowercase) && !particle(word)
        })
        // A surname written small is one word or two, and no preposition follows it.
        .filter(|(_, tail)| {
            colon || FUNCTION_WORD.is_match(tail) || tail.split_whitespace().nth(2).is_some()
        });
    match tail {
        Some((at, _)) if !value.starts_with(char::is_lowercase) => value[..at].trim_end(),
        _ => value,
    }
}

// Also a whole line that ends with a country.
pub(super) fn country_form(value: &str) -> bool {
    IN_COUNTRY.is_match(value) || OF_COUNTRY.is_match(&format!("{value} "))
}

pub(super) fn is_country(value: &str) -> bool {
    let value = value.trim_end();
    COUNTRY_TAIL.is_match(value) || COUNTRY_OR_NAME.is_match(value)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Label {
    // "Nazwisko": whatever follows is a surname.
    Name,
    // "Świadek:": only a person can follow.
    Human,
    // "Dłużnik:": a person or a company.
    Party,
    // "Panu ...", "pani dyrektor ...": only a person is addressed so.
    Address,
    // "Powód ..." inside a sentence.
    Mention,
    // "Strona:" outside a case: a side of a contract or the title of a page.
    Side,
}

// Labels that announce a person without a first name. The surname may be a common noun, so the
// model alone often passes over it.
pub(super) fn announced_people(text: &str, cells: &[Cell]) -> Vec<(usize, usize, Label)> {
    let proceedings = PROCEEDINGS.is_match(text);
    let role = |label: &str| {
        if HUMAN_ROLE.is_match(label) {
            Label::Human
        } else {
            Label::Party
        }
    };
    let mut found = vec![];
    let mut from = 0;
    while let Some(field) = ROLE_FIELD.captures_at(text, from) {
        let list = field.get(2).expect("value capture");
        // The next label may follow within the same line: "powód: Kłos, pozwany: Mróz".
        from = list.start();
        let label = field.get(1).expect("label capture");
        // Without a colon a label speaks for the next line only when it opens its own line; the
        // last heading of a table and a heading among stacked headings do not.
        let gap = &text[label.end()..list.start()];
        let below = gap.contains('\n') && !gap.contains(':');
        let lead = text[..label.start()].trim_end_matches(' ');
        let opens = lead.is_empty() || lead.ends_with('\n');
        let above = lead.trim_end().rsplit('\n').next().unwrap_or_default();
        // A page has a title and a contract has sides. Outside a case only the model can tell them
        // apart, while the reasons after "powód" sound like surnames too often.
        let unsure = !proceedings && DOUBLE_MEANING.is_match(label.as_str());
        let side = gap.contains(':') && !REASON.is_match(label.as_str());
        if (unsure && !side) || (below && (!opens || heading(above.trim()))) {
            continue;
        }
        let mut lines = vec![(list.start(), before_label(text, list.start(), list.end()))];
        let several = SEVERAL.is_match(label.as_str());
        // The other items of a list that opens below its label.
        if gap.contains('\n') {
            let mut at = list.end();
            let below = text[at..].split_inclusive('\n').map(|line| {
                at += line.len();
                (at - line.len(), line)
            });
            let items = below.skip(1).map_while(|(start, line)| {
                let item = ITEM.captures(line).and_then(|c| c.get(1));
                let item = item.map(|m| (start + m.start(), start + m.end()));
                // Only a label in the plural speaks for lines without a mark.
                item.or_else(|| {
                    let name = line.trim().trim_end_matches([',', ';', '.']);
                    let from = start + line.find(name)?;
                    (several && surname_shaped(name) && !heading(name))
                        .then_some((from, from + name.len()))
                })
            });
            lines.extend(items);
        }
        for (first, last) in lines {
            let line = &text[first..last];
            let line = &line[..sentence_end(line).unwrap_or(line.len())];
            let mut at = 0;
            let gaps = LISTED.find_iter(line).map(|m| (m.start(), m.end()));
            for (end, next) in gaps.chain([(line.len(), line.len())]) {
                let mut name = line[at..end].trim_end_matches(['.', ' ', '!', '?']);
                if !surname_shaped(name) {
                    name = VALUE_END.find(name).map_or(name, |m| &name[..m.start()]);
                }
                if name.split_whitespace().nth(4).is_some()
                    || !surname_shaped(name)
                    || ((at > 0 || below) && CITIES.contains(name))
                {
                    if several {
                        at = next;
                        continue;
                    }
                    break;
                }
                let start = first + at;
                // After one person a comma may bring another detail, after several the next of
                // them. Without a colon the next line may also be the next of several headings.
                let strength = if unsure {
                    Label::Side
                } else if !below && (several || (at == 0 && first == list.start())) {
                    role(label.as_str())
                } else {
                    Label::Mention
                };
                found.push((start, start + name.len(), strength));
                at = next;
            }
        }
    }
    for cell in cells {
        let value = &text[cell.start..cell.end];
        if NAME_COLUMN.is_match(&cell.heading) {
            let shaped = name_shaped(value)
                || (cell.closed.is_some() && value.contains(char::is_alphabetic));
            if shaped && !NOT_NAME.is_match(value) && !heading(value) {
                found.push((cell.start, cell.end, Label::Name));
            }
        } else if surname_shaped(value) {
            let post = ROLE_COLUMN.is_match(&cell.heading);
            if post || PERSON_COLUMN.is_match(&cell.heading) {
                // "autor=System": the values of a program name its own parts as well.
                let sure = post && cell.closed.is_none();
                let label = if sure {
                    role(&cell.heading)
                } else {
                    Label::Mention
                };
                found.push((cell.start, cell.end, label));
            }
        }
    }
    let parties = PARTY_NAME
        .captures_iter(text)
        .filter(|c| proceedings || !DOUBLE_MEANING.is_match(&c[1]))
        .filter_map(|c| c.get(2));
    // "Pan Tadeusz" in quotation marks is a book.
    let addressed = ADDRESSED.captures_iter(text).filter_map(|c| {
        let quoted = text[..c.get(0)?.start()].ends_with(['„', '"', '“', '«', '‘']);
        c.get(1).filter(|_| !quoted)
    });
    let detailed = DETAILED.captures_iter(text).filter_map(|c| c.get(1));
    found.extend(
        parties
            .chain(detailed)
            .map(|m| (m, Label::Mention))
            .chain(addressed.map(|m| (m, Label::Address)))
            .map(|(m, label)| (m.start(), before_label(text, m.start(), m.end()), label))
            // Here the colon follows the person, not a label.
            .chain(
                REACHED
                    .captures_iter(text)
                    .filter_map(|c| c.get(1))
                    .map(|m| (m.start(), m.end(), Label::Mention)),
            )
            .filter(|&(start, end, _)| surname_shaped(&text[start..end])),
    );
    found
}

pub(super) fn personal_heading(heading: &str) -> Option<(&'static str, usize)> {
    PERSONAL_COLUMN
        .iter()
        .find(|(_, _, rule)| rule.is_match(heading))
        .map(|(kind, digits, _)| (*kind, *digits))
}

pub(super) fn personal_value((kind, least): (&str, usize), value: &str) -> bool {
    let digits = value.bytes().filter(u8::is_ascii_digit).count();
    // "Tel. 601 224 118" and "ur. 4.02.1991" carry a label of their own.
    let bare = !value.starts_with(char::is_alphabetic);
    value.len() <= 48
        && digits >= least
        && (bare || !matches!(kind, "PHONE_NUMBER" | "DATE_OF_BIRTH"))
        && COLUMN_VALUE.is_match(value)
}

// Returns labelled values that may name somebody but were not recognized as a name.
pub(super) fn fields(text: &str, layout: &Layout, scan: &mut Scan) -> Vec<(usize, usize)> {
    let mut uncertain = vec![];
    for (kind, rule) in FIELDS.iter() {
        let mut at = 0;
        while let Some(caps) = rule.captures_at(text, at) {
            let m = caps.get(1).expect("value capture");
            at = m.end();
            if *kind == "POSTAL_ADDRESS" && NOT_STREET.is_match(m.as_str()) {
                // A real address may still begin inside the rejected phrase.
                at = m.start() + m.as_str().find(' ').unwrap_or(m.len());
                continue;
            }
            // "Dow. os." shortens an identity card, "os." alone a housing estate.
            if *kind == "POSTAL_ADDRESS"
                && previous_line(text, m.start())
                    .trim_end()
                    .to_lowercase()
                    .ends_with("dow.")
            {
                continue;
            }
            // No region has the letters of this make.
            if *kind == "VEHICLE_IDENTIFIER" && m.as_str().starts_with("BMW") {
                continue;
            }
            if *kind == "PERSON_IDENTIFIER"
                && ORDER_REFERENCE.is_match(previous_line(text, m.start()))
            {
                continue;
            }
            if *kind == "BANK_ACCOUNT_IDENTIFIER"
                && PRODUCT.is_match(previous_line(text, m.start()))
                && !polish_account(m.as_str())
            {
                continue;
            }
            if matches!(*kind, "PERSON_IDENTIFIER" | "DOCUMENT_IDENTIFIER")
                && !m.as_str().contains(|c: char| c.is_ascii_digit())
            {
                continue;
            }
            push_parts(text, m.start(), m.end(), kind, &mut scan.spans);
            if *kind == "POSTAL_ADDRESS" {
                if let Some(locality) = POSTAL.captures(&text[m.end()..]) {
                    for part in locality.iter().skip(1).flatten() {
                        push_parts(
                            text,
                            m.end() + part.start(),
                            m.end() + part.end(),
                            "POSTAL_ADDRESS",
                            &mut scan.spans,
                        );
                    }
                }
            }
        }
    }
    let explained = Coverage::of(layout.things.clone());
    let codes = Coverage::new(scan.spans.iter());
    for code in POSTCODES.find_iter(text) {
        if !codes.contains(code.start(), code.end()) {
            continue;
        }
        let town = TOWN_AFTER_CODE.captures(&text[code.end()..]);
        if let Some(town) = town
            .and_then(|c| c.get(1))
            .filter(|m| CITIES.contains(m.as_str()))
        {
            let (start, end) = (code.end() + town.start(), code.end() + town.end());
            push_parts(text, start, end, "POSTAL_ADDRESS", &mut scan.spans);
        }
    }
    for (kind, rule) in [
        ("DATE_OF_BIRTH", &*BIRTH_DATE),
        ("GEO_LOCATION", &*BIRTH_PLACE),
        ("GEO_LOCATION", &*RESIDENCE),
    ] {
        for m in rule
            .captures_iter(text)
            .filter_map(|c| c.iter().skip(1).flatten().next())
            .filter(|m| !country_form(m.as_str()) && !explained.overlaps(m.start(), m.end()))
        {
            // "Miejsce urodzenia: Lwów Nazwisko: Kos" on one line: the word before a colon is a label.
            let value = m.as_str();
            let label = text[m.end()..].trim_start_matches(' ').starts_with(':');
            let last = label.then(|| value.rfind(' ').map_or(0, |at| at + 1));
            let value = &value[..label_start(value).or(last).unwrap_or(value.len())];
            // Without a colon "miejsce zamieszkania" may also be followed by a sentence.
            let bare = HOME_BEFORE.is_match(previous_line(text, m.start()));
            if bare && !CITIES.contains(value.trim_end()) {
                continue;
            }
            push_parts(
                text,
                m.start(),
                m.start() + value.len(),
                kind,
                &mut scan.spans,
            );
        }
    }
    columns(text, &layout.cells, &mut scan.spans);
    columns(text, &layout.forms, &mut scan.spans);
    for c in COMPANY.captures_iter(text) {
        let v = c.get(1).unwrap();
        push_parts(
            text,
            v.start(),
            v.end(),
            "ORGANIZATION_NAME",
            &mut scan.spans,
        );
    }
    for &(start, end) in &layout.people {
        if name_shaped(&text[start..end]) {
            push_parts(text, start, end, "PERSON_NAME", &mut scan.spans);
        }
    }
    let names = Coverage::new(scan.spans.iter().filter(|s| person(&s.category)));
    let known = Coverage::new(scan.spans.iter());
    let mut from = 0;
    while let Some(c) = NAME_FIELD.captures_at(text, from) {
        let label = c[1].to_lowercase();
        let m = c.get(2).unwrap();
        let raw = m.as_str();
        from = m.end();
        // A tab can delimit a labelled value or separate two column headings.
        let mut columns = raw.split('\t');
        let labelled = text[m.end()..].starts_with(':') && !raw.contains('\t');
        let mut cell = columns.next().unwrap_or_default();
        let mut unknown = labelled;
        if labelled {
            cell = before_next_label(cell);
            unknown = cell.len() == raw.len();
            // The next label has a value of its own.
            from = m.start() + cell.len();
        }
        let tabular = text[c.get(1).unwrap().end()..m.start()].contains('\t');
        let first = m.start() + cell.len() - cell.trim_start().len();
        if tabular && (heading(cell.trim()) || explained.contains(first, first + cell.trim().len()))
        {
            continue;
        }
        // Some exported forms put the two parts of one labelled name in separate cells.
        if tabular
            && matches!(
                label.as_str(),
                "imię i nazwisko" | "nazwisko i imię" | "full name"
            )
        {
            if let Some(second) = columns.next().filter(|v| {
                let v = v.trim();
                !heading(v)
                    && !NOT_NAME.is_match(v)
                    && PERSON.is_match(v)
                    && v.chars().any(char::is_alphabetic)
            }) {
                cell = &raw[..cell.len() + 1 + second.len()];
            }
        }
        let label_of_name = ["imię", "nazwisko", "name"]
            .iter()
            .any(|n| label.contains(n));
        let mut value = cell.trim().trim_end_matches(['.', '!', '?']);
        if let Some((name, _)) = value.split_once(" z firmy ") {
            value = name.trim_end();
        }
        if let Some(end) = sentence_end(value) {
            value = &value[..end];
        }
        let name = before_prose(value, unknown);
        if name.len() < value.len() {
            value = name;
            // "Imię: Ewa Wniosek przyjęto", "Ewa Kłos Do wiadomości:": the model took the name but not
            // the capital that opens the sentence or the label.
            if let Some((first, _)) = name.rsplit_once(' ').filter(|(first, _)| {
                matches!(label.as_str(), "imię" | "nazwisko") || first.contains(' ')
            }) {
                let start = m.start() + raw.find(value).unwrap_or_default();
                let after = start + first.len() + 1;
                if names.contains(start, start + first.len())
                    && !names.overlaps(after, start + name.len())
                {
                    value = first.trim_end();
                }
            }
        }
        if value.is_empty()
            || value
                .chars()
                .all(|c| c.is_whitespace() || "-‐‑–\u{2014}_….".contains(c))
            || NOT_NAME.is_match(value)
            || (PUBLIC_BODY.is_match(value) && !label_of_name)
            || (ORGANIZATION.is_match(value)
                && !(label_of_name && (!organization(value) || !value.contains(' '))))
            || value
                .split_once(". ")
                .is_some_and(|(first, _)| NOT_NAME.is_match(first))
        {
            continue;
        }
        let explicit = matches!(
            label.as_str(),
            "imię"
                | "imię i nazwisko"
                | "nazwisko"
                | "nazwisko i imię"
                | "first name"
                | "last name"
                | "full name"
                | "imię ojca"
                | "imię matki"
                | "nazwisko rodowe"
                | "wnioskodawca"
                | "pacjent"
                | "pacjentka"
                | "osoba upoważniona"
        );
        let generic = matches!(label.as_str(), "do" | "od" | "z" | "kontakt");
        let start = m.start() + raw.find(value).unwrap_or_default();
        let end = start + value.len();
        let inferred = names.overlaps(start, end);
        if PERSON.is_match(value)
            && value.chars().any(char::is_alphabetic)
            && (explicit || (inferred && !value.contains(". ")))
        {
            push_parts(text, start, end, "PERSON_NAME", &mut scan.spans);
        } else if !generic && !inferred && !known.overlaps(start, end) {
            uncertain.push((start, end));
        }
    }
    uncertain
}

pub(super) fn sensitive(kind: &str) -> bool {
    matches!(
        kind,
        "HEALTH_DATA"
            | "BIOMETRIC_DATA"
            | "CRIMINAL_OFFENCE_DATA"
            | "SEXUAL_ORIENTATION"
            | "POLITICAL_OPINION"
            | "RELIGION_OR_BELIEF"
            | "ETHNIC_ORIGIN"
            | "TRADE_UNION_MEMBERSHIP"
            | "PERSON_ATTRIBUTE"
    )
}

pub(super) fn card_checksum(value: &str) -> bool {
    let digits: Vec<_> = value.bytes().filter(u8::is_ascii_digit).collect();
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(i, d)| u32::from(d - b'0') << (i % 2))
        .map(|d| d / 10 + d % 10)
        .sum();
    (13..=19).contains(&digits.len()) && sum % 10 == 0
}

// A checksum and a real birth date hardly ever meet by chance, unless the number is a time stamp.
pub(super) fn national_number(value: &str) -> bool {
    let digits: Vec<_> = value
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|d| u32::from(d - b'0'))
        .collect();
    let [_, _, m1, m2, d1, d2, .., check] = digits[..] else {
        return false;
    };
    digits.len() == 11
        && !TIME_STAMP.is_match(value)
        && matches!((m1 * 10 + m2) % 20, 1..=12)
        && matches!(d1 * 10 + d2, 1..=31)
        && digits
            .iter()
            .zip([1, 3, 7, 9, 1, 3, 7, 9, 1, 3])
            .map(|(d, weight)| d * weight)
            .sum::<u32>()
            .wrapping_add(check)
            % 10
            == 0
}

pub(super) fn form_label(value: &str) -> bool {
    TABLE_COLUMN.is_match(value)
        || NAME_FIELD
            .captures(&format!("{value}: x"))
            .is_some_and(|c| {
                c.get(0).is_some_and(|label| label.start() == 0)
                    && c.get(2).is_some_and(|v| v.start() == value.len() + 2)
            })
}

// Nine digits are most often a telephone number. The model may see only its last group.
pub(super) fn long_number(value: &str, before: &str) -> bool {
    let group = DIGIT_GROUPS.find(before).map_or("", |m| m.as_str());
    let digits = group.bytes().chain(value.bytes());
    digits.filter(u8::is_ascii_digit).count() >= 9
}
