// ============ File: spoken.rs - Keep avatar stage directions out of spoken dialogue. ============

use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Default)]
pub(super) struct Dialogue {
    pending: String,
    continued: bool,
    emitted: bool,
    tool_started: bool,
    already_announced: bool,
}

fn is_action(marked: &str) -> bool {
    let lower = marked
        .trim_matches(['*', '_', '(', ')', '[', ']', ' ', '.'])
        .to_lowercase();
    let action = lower
        .strip_prefix("awatar doris ")
        .or_else(|| lower.strip_prefix("doris "))
        .unwrap_or(&lower);
    [
        "uśmiecha się",
        "uśmiecham się",
        "marszczy brwi",
        "marszczę brwi",
        "śmieje się",
        "śmieję się",
        "kiwa głową",
        "kiwam głową",
        "wzdycha",
        "przechyla głowę",
        "unosi brwi",
        "unosi brew",
        "podnosi brew",
        "patrzy",
        "spogląda",
        "przechyla lekko głowę",
        "kręci głową",
        "chichocze",
        "wybucha śmiechem",
        "przytakuje",
        "mruga",
        "macha ręką",
        "tańczy",
        "zaczyna tańczyć",
        "wstaję",
        "wstaje",
        "energicznie się porusza",
        "smiles",
        "laughs",
        "nods",
        "frowns",
        "dances",
    ]
    .iter()
    .any(|verb| {
        action
            .strip_prefix(verb)
            .is_some_and(|tail| !tail.starts_with(char::is_alphabetic))
    })
}

static GREETING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:cześć|hej|witaj|dzień dobry|dobry wieczór)(?:[!,.:?…\s]+|$)").unwrap()
});
// A mixed-case Polish digraph can make the voice spell the onset as initials.
// Require a lowercase suffix so real acronyms and identifiers survive.
static DIGRAPH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(SZ|CZ|RZ|DZ|DŹ|DŻ|CH)(\p{Ll}{2,})\b").unwrap());
static LINK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"!?\[([^\]]*)\]\(https?://[^)]+\)").unwrap());
static RANGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9])\s*[–—]\s*([0-9])").unwrap());

impl Dialogue {
    pub(super) fn new(continued: bool, already_announced: bool) -> Self {
        Self {
            continued,
            already_announced,
            ..Self::default()
        }
    }

    fn line(&mut self, raw: &str) -> String {
        let mut line = raw.trim();
        if line.starts_with("```") {
            return String::new();
        }
        while let Some(open) = line.chars().next() {
            let close = match open {
                '(' => ')',
                '[' => ']',
                '*' | '_' => open,
                _ => break,
            };
            let Some((marked, rest)) = line[1..].split_once(close) else {
                break;
            };
            if !is_action(marked) {
                break;
            }
            line = rest.trim_start();
        }
        let heading = line.starts_with('#');
        let table = line.starts_with('|') && line.ends_with('|');
        if table && line.chars().all(|c| "|-: ".contains(c)) {
            return String::new();
        }
        let line = line.trim_start_matches('#').trim_start();
        let line = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line);
        let text = LINK.replace_all(line, "$1");
        let text = text
            .replace("**", "")
            .replace("__", "")
            .replace(['"', '„', '”', '“', '«', '»', '\x60'], "");
        let mut text = if table {
            text.split('|')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            text
        };
        if self.continued && !self.emitted {
            text = GREETING.replace(&text, "").into_owned();
        }
        let mut text = DIGRAPH
            .replace(text.trim(), |caps: &regex::Captures<'_>| {
                format!(
                    "{}{}{}",
                    &caps[1][..1],
                    caps[1][1..].to_lowercase(),
                    &caps[2]
                )
            })
            .into_owned();
        if (heading || table) && !text.is_empty() && !text.ends_with(['.', '?', '!']) {
            text.push('.');
        }
        text
    }

    // Keep an incomplete line across token boundaries so headings, links and
    // table cells are normalized identically in history, captions and speech.
    pub(super) fn push(&mut self, text: &str, finished: bool, tool: bool) -> String {
        if self.tool_started {
            return String::new();
        }
        self.pending.push_str(text);
        // A short status may arrive with a newline before the first tool delta.
        if self.already_announced && !tool && !finished && !self.emitted && self.pending.len() < 240
        {
            return String::new();
        }
        if tool {
            self.tool_started = true;
            if self.already_announced {
                self.pending.clear();
                return String::new();
            }
        }
        let mut out = String::new();
        loop {
            let end = if let Some(i) = self.pending.find('\n') {
                i + 1
            } else if finished || tool {
                self.pending.len()
            } else if self.pending.len() > 480 {
                let prefix = &self.pending[..self.pending.floor_char_boundary(480)];
                prefix
                    .rfind(char::is_whitespace)
                    .filter(|&i| i > 0)
                    .unwrap_or(prefix.len())
            } else {
                break;
            };
            if end == 0 {
                break;
            }
            let raw: String = self.pending.drain(..end).collect();
            let line = self.line(&raw);
            if line.is_empty() {
                continue;
            }
            if self.emitted {
                out.push(' ');
            }
            out.push_str(&line);
            self.emitted = true;
        }
        if tool {
            if out.trim() == "Szukam." {
                out = "Jasne, już szukam.".to_owned();
            } else if !self.emitted {
                out.push_str("Jasne, już się tym zajmuję.");
            }
            out.push_str("\n\n");
        }
        out
    }
}

pub(crate) fn for_synthesis(text: &str) -> String {
    let text = RANGE.replace_all(text, "$1 do $2");
    static STRAY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([–—-])\p{Han}(\s)").unwrap());
    let text = STRAY.replace_all(&text, "$1$2");
    text.split_whitespace()
        .filter(|word| !word.starts_with("https://") && !word.starts_with("http://"))
        .collect::<Vec<_>>()
        .join(" ")
        .replace('%', " procent ")
        .replace("×", " razy ")
        .replace("~", " około ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spoken_reply_is_independent_of_token_boundaries() {
        let input = "*Uśmiecha się i kloni nieznacznie głowę* \n\nCześć! Szukam dla Ciebie.";
        for (split, _) in input.char_indices() {
            let mut gate = Dialogue::new(true, false);
            let first = gate.push(&input[..split], false, false);
            assert_eq!(
                first + &gate.push(&input[split..], false, true),
                "Szukam dla Ciebie.\n\n"
            );
            assert!(gate.push("", true, true).is_empty());
        }
        assert_eq!(for_synthesis("30–50 zł –极 opis"), "30 do 50 zł – opis");
        assert_eq!(
            Dialogue::default().push("SZukam.", false, true),
            "Jasne, już szukam.\n\n"
        );
        assert_eq!(
            Dialogue::default().push("SZukam w kilku źródłach.", true, false),
            "Szukam w kilku źródłach."
        );
        assert_eq!(Dialogue::default().push("SZRP", true, false), "SZRP");
        let mut next = Dialogue::new(true, true);
        assert!(next
            .push("Czekam na wyniki od agenta.", false, true)
            .is_empty());
        let reply = "# Wyniki\n|---|---|\n| **Model** | „cena” 30–50 zł |";
        assert_eq!(
            Dialogue::new(true, true).push(reply, true, false),
            "Wyniki. Model, cena 30–50 zł."
        );
        assert_eq!(Dialogue::default().push("Cześć!", true, false), "Cześć!");
    }
}
