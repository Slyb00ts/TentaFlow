// ===== File: outline.rs - where in its document a fragment stands =====
//
// A fragment cut out of a long document loses what the reader of the whole
// knew: which document it is, which article it belongs to, what that article
// amends. "ust. 1 otrzymuje brzmienie: … 12% minus kwota zmniejszająca podatek
// 3600 zł" is found by a search and still answers nothing, because neither the
// search nor the model can tell which act and which article it rewrites - and
// two amending acts rewrite the same article.
//
// The outline is read from the text itself: the title before the first heading,
// chapter and article headings, and list items that open a sub-list. Every
// fragment then starts with one line naming its place.

use super::extract::split_into_chunks;

/// Opens the context line of a fragment. A markdown heading mark, because that
/// is how every model already reads "this is where the text below belongs".
pub const CONTEXT_MARK: &str = "# ";
const PATH_SEPARATOR: &str = " › ";
const TITLE_MAX_CHARS: usize = 220;
/// A longer run of text before the first heading is a body, not a title.
const TITLE_SOURCE_MAX_CHARS: usize = 600;
const HEADING_MAX_CHARS: usize = 140;
/// Lines a heading may run over before its closing punctuation.
const HEADING_MAX_LINES: usize = 4;

const TITLE: u8 = 0;
const CHAPTER: u8 = 1;
const ARTICLE: u8 = 2;
const NUMBERED_ITEM: u8 = 3;
const LETTERED_ITEM: u8 = 4;

struct Heading {
    offset: usize,
    level: u8,
    /// `None` for a list item that opens nothing: it ends the item before it
    /// without becoming a place of its own.
    text: Option<String>,
}

pub struct Outline {
    headings: Vec<Heading>,
}

impl Outline {
    pub fn of(text: &str) -> Self {
        let lines = lines_with_offsets(text);
        let mut headings: Vec<Heading> = Vec::new();
        let mut quote_depth: usize = 0;
        let mut last_article: Option<u32> = None;
        let mut last_number: Option<u32> = None;
        let mut last_letter: Option<char> = None;

        for (at, (offset, line)) in lines.iter().enumerate() {
            let trimmed = line.trim();
            let found = classify(trimmed).and_then(|kind| {
                // Quoted text is the new wording of some other act: its articles
                // and items are content. A closing quote the extraction lost (a
                // table inside the quote is enough) would hide the rest of the
                // document, so a line that continues the document's own
                // numbering - the next article, item or letter - always counts.
                let continues = match kind {
                    Kind::Article(number) => last_article.map_or(true, |last| number == last + 1),
                    Kind::Numbered(number) => last_number.is_some_and(|last| number == last + 1),
                    Kind::Lettered(letter) => last_letter
                        .zip(letter)
                        .is_some_and(|(last, letter)| letter as u32 == last as u32 + 1),
                    _ => false,
                };
                (quote_depth == 0 || continues).then_some(kind)
            });
            if let Some(kind) = found {
                quote_depth = 0;
                let (level, opens) = match kind {
                    Kind::Markdown(level) => (level, true),
                    Kind::Chapter => (CHAPTER, true),
                    Kind::Article(number) => {
                        last_article = Some(number);
                        (last_number, last_letter) = (None, None);
                        (ARTICLE, true)
                    }
                    Kind::Numbered(number) => {
                        (last_number, last_letter) = (Some(number), None);
                        (NUMBERED_ITEM, false)
                    }
                    Kind::Lettered(letter) => {
                        last_letter = letter;
                        (LETTERED_ITEM, false)
                    }
                };
                let joined = match kind {
                    Kind::Markdown(_) | Kind::Chapter => trimmed.to_string(),
                    _ => heading_text(&lines[at..]),
                };
                let text =
                    (opens || joined.ends_with(':')).then(|| tidy(&joined, HEADING_MAX_CHARS));
                headings.push(Heading {
                    offset: *offset,
                    level,
                    text,
                });
            }
            for c in line.chars() {
                match c {
                    '„' => quote_depth += 1,
                    '”' | 'ˮ' => quote_depth = quote_depth.saturating_sub(1),
                    _ => {}
                }
            }
        }

        if let Some(first) = headings.first() {
            let before = text[..first.offset].trim();
            if !before.is_empty() && before.chars().count() <= TITLE_SOURCE_MAX_CHARS {
                headings.insert(
                    0,
                    Heading {
                        offset: 0,
                        level: TITLE,
                        text: Some(tidy(before, TITLE_MAX_CHARS)),
                    },
                );
            }
        }
        Self { headings }
    }

    /// The headings in force at `offset`, outermost first.
    fn path_at(&self, offset: usize) -> Option<String> {
        let mut stack: Vec<&Heading> = Vec::new();
        for heading in self.headings.iter().take_while(|h| h.offset <= offset) {
            stack.retain(|open| open.level < heading.level);
            stack.push(heading);
        }
        let parts: Vec<&str> = stack.iter().filter_map(|h| h.text.as_deref()).collect();
        (!parts.is_empty()).then(|| parts.join(PATH_SEPARATOR))
    }
}

/// Cuts `text` into fragments of at most `size` characters, one provision to
/// a fragment, each under the line naming its place. A provision is an article
/// or an item that opens a sub-list ("14) w art. 27 ust. 1 otrzymuje
/// brzmienie:"); the plain items and lettered sub-items below it stay with it
/// while they fit. Two provisions sharing a fragment hid the second one from
/// both search and reranker - the fragment is named and embedded for what it
/// starts with, and the tax scale stood behind an unrelated amendment. A
/// heading that only introduces its list goes with the first provision of that
/// list. A provision longer than `size` is cut by sentences with `overlap`,
/// every piece keeping its place. Text without headings is cut by sentences.
pub fn split(text: &str, size: usize, overlap: usize) -> Vec<String> {
    let outline = Outline::of(text);
    if outline.headings.is_empty() {
        return split_into_chunks(text, size, overlap);
    }
    let mut bounds: Vec<usize> = std::iter::once(0)
        .chain(outline.headings.iter().map(|h| h.offset))
        .chain(std::iter::once(text.len()))
        .collect();
    bounds.dedup();
    let provisions: std::collections::HashSet<usize> = outline
        .headings
        .iter()
        .filter(|h| h.text.is_some() && (ARTICLE..=NUMBERED_ITEM).contains(&h.level))
        .map(|h| h.offset)
        .collect();

    let mut out: Vec<String> = Vec::new();
    let mut emit = |place: usize, pieces: Vec<String>| {
        let path = outline.path_at(place);
        for piece in pieces {
            out.push(match &path {
                Some(path) => format!("{CONTEXT_MARK}{path}\n{piece}"),
                None => piece,
            });
        }
    };
    let whole = |from: usize, to: usize| {
        let body = text[from..to].trim();
        if body.is_empty() { Vec::new() } else { vec![body.to_string()] }
    };
    // The fragment being built: where it starts, its length, and the provision
    // whose place it is named for.
    let mut open: Option<(usize, usize, usize)> = None;
    for pair in bounds.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let length = text[from..to].chars().count();
        if let Some((start, gathered, place)) = open {
            let introduces = text[start..from].trim_end().ends_with(':') || !provisions.contains(&place);
            let next_provision = provisions.contains(&from);
            if gathered + length <= size && (!next_provision || introduces) {
                open = Some((start, gathered + length, if next_provision { from } else { place }));
                continue;
            }
            emit(place, whole(start, from));
            open = None;
        }
        if length > size {
            emit(from, split_into_chunks(&text[from..to], size, overlap));
        } else {
            open = Some((from, length, from));
        }
    }
    if let Some((start, _, place)) = open {
        emit(place, whole(start, text.len()));
    }
    out
}

/// The context line of a fragment written by [`split`], without its mark.
pub fn context_of(chunk: &str) -> Option<&str> {
    chunk.strip_prefix(CONTEXT_MARK)?.lines().next()
}

/// How a context line separates the levels of a fragment's place.
const PLACE_SEPARATOR: &str = " › ";

/// Words a text names a numbered place by, each with the mark headings of that
/// kind share. A question spells out and inflects what a heading abbreviates
/// ("w artykule 31", "paragraf 5"), so a word matches by its beginning.
const PLACE_WORDS: [(&str, char); 9] = [
    ("art.", 'a'),
    ("artyku", 'a'),
    ("article", 'a'),
    ("§", 'p'),
    ("paragraf", 'p'),
    ("rozdzia", 'c'),
    ("chapter", 'c'),
    ("section", 'c'),
    ("dzia", 'c'),
];

/// The numbered places a text names ("art. 31", "§ 5", "rozdział 3"), in one
/// spelling whatever the wording, in the order met.
pub fn places_named(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let mut places = Vec::new();
    for pair in words.windows(2) {
        let Some((_, mark)) = PLACE_WORDS.iter().find(|(word, _)| pair[0].starts_with(word)) else {
            continue;
        };
        let number: String = pair[1]
            .chars()
            .take_while(|c| c.is_alphanumeric())
            .collect();
        if number.starts_with(|c: char| c.is_ascii_digit()) {
            let place = format!("{mark}{number}");
            if !places.contains(&place) {
                places.push(place);
            }
        }
    }
    places
}

/// How far down a fragment's context line `place` (one of [`places_named`])
/// stands: 0 when the fragment IS that place, more when it lies inside it,
/// `None` when the line does not name it.
pub fn place_depth(context: &str, place: &str) -> Option<usize> {
    let levels: Vec<&str> = context.split(PLACE_SEPARATOR).collect();
    levels
        .iter()
        .rposition(|level| places_named(level).first().is_some_and(|named| named == place)
            && classify(level).is_some_and(|kind| matches!(kind, Kind::Article(_) | Kind::Chapter)))
        .map(|at| levels.len() - 1 - at)
}

fn lines_with_offsets(text: &str) -> Vec<(usize, &str)> {
    let mut offset = 0;
    text.split('\n')
        .map(|line| {
            let start = offset;
            offset += line.len() + 1;
            (start, line.trim_end_matches('\r'))
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Kind {
    Markdown(u8),
    Chapter,
    Article(u32),
    Numbered(u32),
    /// The letter of a one-letter label; a longer one ("aa") has no successor
    /// to recognise.
    Lettered(Option<char>),
}

fn classify(line: &str) -> Option<Kind> {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
        return Some(Kind::Markdown(hashes as u8));
    }
    let lower = line.to_lowercase();
    let chapter_words = ["rozdział ", "dział ", "tytuł ", "część ", "chapter ", "section ", "part "];
    if chapter_words.iter().any(|word| lower.starts_with(word))
        && line.chars().count() <= HEADING_MAX_CHARS
        && lower.split_whitespace().nth(1).is_some_and(is_ordinal)
    {
        return Some(Kind::Chapter);
    }
    for mark in ["Art. ", "Article ", "§ "] {
        if let Some(rest) = line.strip_prefix(mark) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(number) = digits.parse() {
                return Some(Kind::Article(number));
            }
        }
    }
    let (label, rest) = line.split_once(')')?;
    if !rest.starts_with(' ') || label.is_empty() || label.chars().count() > 4 {
        return None;
    }
    let digits: String = label.chars().take_while(|c| c.is_ascii_digit()).collect();
    let letters: Vec<char> = label.chars().skip(digits.len()).collect();
    if !letters.iter().all(|c| c.is_lowercase()) {
        return None;
    }
    match (digits.parse().ok(), letters.as_slice()) {
        (Some(number), _) => Some(Kind::Numbered(number)),
        (None, [letter]) => Some(Kind::Lettered(Some(*letter))),
        (None, [_, _]) => Some(Kind::Lettered(None)),
        _ => None,
    }
}

fn is_ordinal(word: &str) -> bool {
    let word = word.trim_end_matches(['.', ':']);
    !word.is_empty()
        && (word.chars().all(|c| c.is_ascii_digit())
            || word.chars().all(|c| "ivxlcdm".contains(c)))
}

/// A heading with the lines it runs over: up to its closing punctuation, and
/// never into a line that is a heading itself.
fn heading_text(lines: &[(usize, &str)]) -> String {
    let mut joined = String::new();
    for (at, (_, line)) in lines.iter().take(HEADING_MAX_LINES).enumerate() {
        let line = line.trim();
        if at > 0 && (classify(line).is_some() || line.starts_with('„')) {
            break;
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(line);
        if joined.ends_with([':', '.', ';']) && !joined.ends_with(" r.") {
            break;
        }
    }
    joined
}

/// One line: parentheses dropped (in a heading they hold publication references
/// and footnotes), whitespace collapsed, cut to `max` characters.
fn tidy(text: &str, max: usize) -> String {
    let mut depth = 0usize;
    let mut kept = String::new();
    for c in text.trim_start_matches('#').chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth == 0 => kept.push(c),
            _ => {}
        }
    }
    let collapsed = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    let collapsed = collapsed.trim_end_matches(':').trim();
    if collapsed.chars().count() <= max {
        collapsed.to_string()
    } else {
        let cut: String = collapsed.chars().take(max).collect();
        format!("{}…", cut.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACT: &str = "USTAWA\r\nz dnia 9 czerwca 2022 r.\r\no zmianie ustawy o podatku dochodowym\r\n\
Art. 1. W ustawie z dnia 26 lipca 1991 r. o podatku dochodowym od osób fizycznych (Dz. U. z 2021 r. poz. 1128, \r\n\
z późn. zm.) wprowadza się następujące zmiany:\r\n\
1) w art. 6:\r\n\
a) po ust. 4b dodaje się ust. 4c w brzmieniu:\r\n\
„4c. Od dochodów rodzica:\r\n\
1) małoletnie:\r\n\
Art. 99. Cytowany przepis.”;\r\n\
2) uchyla się art. 16a;\r\n\
13) w art. 27:\r\n\
a) ust. 1 otrzymuje brzmienie:\r\n\
„1. Podatek wynosi 12% minus kwota zmniejszająca podatek 3600 zł.”;\r\n\
Art. 2. W ustawie o ryczałcie wprowadza się zmiany:\r\n\
1) w art. 21 dodaje się ust. 1j.\r\n";

    #[test]
    fn a_named_place_is_found_in_a_question_and_in_a_context_line() {
        assert_eq!(
            places_named("Art. 32 odsyła do artykułu 31 tej ustawy, zob. też § 5 i art. 27ea."),
            vec!["a32", "a31", "p5", "a27ea"]
        );
        assert!(places_named("31 grudnia 2022 r. i 12% podatku").is_empty());
        let own = "Ustawa z 9 czerwca 2022 r. › Art. 31. Stawka przejściowego ryczałtu wynosi 8%";
        let inside = "Ustawa › Art. 1. W ustawie wprowadza się zmiany › 15) w art. 27f";
        assert_eq!(place_depth(own, "a31"), Some(0));
        assert_eq!(place_depth(inside, "a1"), Some(1));
        // An item that only mentions an article is not that article.
        assert_eq!(place_depth(inside, "a27f"), None);
    }

    fn path(needle: &str) -> String {
        let outline = Outline::of(ACT);
        outline.path_at(ACT.find(needle).unwrap()).unwrap()
    }

    #[test]
    fn a_fragment_knows_its_act_article_and_item() {
        assert_eq!(
            path("„1. Podatek wynosi"),
            "USTAWA z dnia 9 czerwca 2022 r. o zmianie ustawy o podatku dochodowym › \
             Art. 1. W ustawie z dnia 26 lipca 1991 r. o podatku dochodowym od osób fizycznych \
             wprowadza się następujące zmiany › 13) w art. 27 › a) ust. 1 otrzymuje brzmienie"
        );
    }

    #[test]
    fn quoted_wording_is_content_not_structure() {
        let inside = path("Art. 99. Cytowany");
        assert!(inside.ends_with("a) po ust. 4b dodaje się ust. 4c w brzmieniu"), "{inside}");
    }

    #[test]
    fn an_item_that_opens_nothing_ends_the_item_before_it() {
        let after = path("2) uchyla się art. 16a;");
        assert!(after.ends_with("wprowadza się następujące zmiany"), "{after}");
    }

    #[test]
    fn the_next_article_leaves_the_previous_one() {
        let second = path("1) w art. 21 dodaje");
        assert!(second.ends_with("Art. 2. W ustawie o ryczałcie wprowadza się zmiany"), "{second}");
        assert!(!second.contains("Art. 1."));
    }

    #[test]
    fn the_documents_own_next_article_counts_even_after_a_lost_closing_quote() {
        let text = "Art. 1. Zmiany:\n„1. Nowe brzmienie bez zamknięcia;\nArt. 7. Cytat.\nArt. 2. Dalej.\ntreść";
        let outline = Outline::of(text);
        let at = outline.path_at(text.find("treść").unwrap()).unwrap();
        assert_eq!(at, "Art. 2. Dalej.");
    }

    #[test]
    fn the_next_letter_counts_after_a_quote_that_never_closed() {
        let text = "Art. 1. Zmiany:\n13) w art. 27:\na) ust. 1 otrzymuje brzmienie:\n\
                    „1. Skala:\n120 000 12% minus 3600 zł\nb) ust. 1c otrzymuje brzmienie:\n„1c. Kwota.”;\n\
                    14) w art. 30:\ntreść";
        let outline = Outline::of(text);
        let second = outline.path_at(text.find("„1c. Kwota").unwrap()).unwrap();
        assert_eq!(second, "Art. 1. Zmiany › 13) w art. 27 › b) ust. 1c otrzymuje brzmienie");
        let third = outline.path_at(text.find("treść").unwrap()).unwrap();
        assert_eq!(third, "Art. 1. Zmiany › 14) w art. 30");
    }

    #[test]
    fn every_provision_opens_its_own_fragment() {
        let out = split(ACT, 2000, 20);
        let scale = out.iter().find(|f| f.contains("12% minus")).unwrap();
        assert!(context_of(scale).unwrap().ends_with("13) w art. 27"), "{scale}");
        assert!(scale.split_once('\n').unwrap().1.starts_with("13) w art. 27:"), "{scale}");
        let flat_rate = out.iter().find(|f| f.contains("dodaje się ust. 1j")).unwrap();
        assert!(!flat_rate.contains("Art. 1."), "{flat_rate}");
        assert!(flat_rate.contains("Art. 2. W ustawie o ryczałcie"), "{flat_rate}");
    }

    #[test]
    fn a_heading_that_introduces_a_list_goes_with_its_first_provision() {
        let out = split(ACT, 2000, 20);
        assert!(out[0].contains("USTAWA") && out[0].contains("Art. 1.") && out[0].contains("małoletnie"), "{out:#?}");
        assert!(context_of(&out[0]).unwrap().ends_with("1) w art. 6"), "{}", out[0]);
        assert!(out[0].contains("2) uchyla się art. 16a;"), "plain items stay with the provision before them");
    }

    #[test]
    fn a_provision_longer_than_a_fragment_keeps_its_place_in_every_piece() {
        let long = format!("Art. 1. Zmiany:\n1) w art. 5:\n{}\n2) uchyla się art. 6;", "Zdanie przepisu. ".repeat(40));
        let out = split(&long, 200, 20);
        let pieces: Vec<&String> = out.iter().filter(|f| f.contains("Zdanie przepisu")).collect();
        assert!(pieces.len() > 2);
        assert!(pieces.iter().all(|f| context_of(f).unwrap().ends_with("1) w art. 5")), "{out:#?}");
        assert!(out.iter().all(|f| f.split_once('\n').unwrap().1.chars().count() <= 200));
    }

    #[test]
    fn markdown_headings_nest_by_their_level() {
        let text = "# Podręcznik\nwstęp\n## Instalacja\nkroki\n### Linux\napt\n## Sieć\nporty";
        let outline = Outline::of(text);
        assert_eq!(
            outline.path_at(text.find("apt").unwrap()).unwrap(),
            "Podręcznik › Instalacja › Linux"
        );
        assert_eq!(outline.path_at(text.find("porty").unwrap()).unwrap(), "Podręcznik › Sieć");
    }

    #[test]
    fn text_without_headings_is_cut_by_sentences() {
        assert_eq!(split("Zwykły tekst bez struktury.", 100, 10), vec!["Zwykły tekst bez struktury."]);
    }
}
