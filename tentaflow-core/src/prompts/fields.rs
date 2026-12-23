// ===== File: prompts/fields.rs - the `{name}` places of a prompt =====
//
// A field is `{name}`, where the name starts with a letter or `_` and holds only
// letters, digits and `_`. Anything else in braces (JSON, an empty pair) is plain
// text, and `{{name}}` writes `{name}` itself. The console finds the fields of a
// text that is still being typed by the same rules (`www/js/lib/prompt-fields.js`);
// both sides are held to `__fixtures__/prompt-fields.json`.

enum Piece<'a> {
    Text(&'a str),
    Field(&'a str),
}

/// The name closed by the first `}` of `rest`, when it is one.
fn name_before_brace(rest: &str) -> Option<&str> {
    let name = &rest[..rest.find('}')?];
    let mut chars = name.chars();
    let starts = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_');
    (starts && chars.all(|c| c.is_alphanumeric() || c == '_')).then_some(name)
}

fn pieces(content: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut text_from = 0;
    let mut at = 0;
    while let Some(brace) = content[at..].find('{').map(|found| at + found) {
        let rest = &content[brace + 1..];
        if let Some(name) = rest.strip_prefix('{').and_then(name_before_brace) {
            let end = brace + 2 + name.len();
            if content[end..].starts_with("}}") {
                out.push(Piece::Text(&content[text_from..brace]));
                out.push(Piece::Text(&content[brace + 1..end + 1]));
                at = end + 2;
                text_from = at;
                continue;
            }
        } else if let Some(name) = name_before_brace(rest) {
            out.push(Piece::Text(&content[text_from..brace]));
            out.push(Piece::Field(name));
            at = brace + name.len() + 2;
            text_from = at;
            continue;
        }
        at = brace + 1;
    }
    out.push(Piece::Text(&content[text_from..]));
    out
}

/// Names of the fields of `content`, each once, in the order they appear.
pub fn names(content: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for piece in pieces(content) {
        if let Piece::Field(name) = piece {
            if !found.iter().any(|known| known == name) {
                found.push(name.to_string());
            }
        }
    }
    found
}

/// `content` with every field replaced by its value. A field `value` knows
/// nothing about stays in the text as it is written.
pub fn fill(content: &str, value: impl Fn(&str) -> Option<String>) -> String {
    pieces(content)
        .into_iter()
        .map(|piece| match piece {
            Piece::Text(text) => text.to_string(),
            Piece::Field(name) => value(name).unwrap_or_else(|| format!("{{{name}}}")),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    /// The console and the server read the same fields out of a text and fill
    /// them in the same way.
    #[test]
    fn fields_follow_the_vectors_shared_with_the_console() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../www/js/lib/__fixtures__/prompt-fields.json"
        ))
        .unwrap();
        for case in cases {
            let content = case["content"].as_str().unwrap();
            assert_eq!(
                serde_json::json!(super::names(content)),
                case["names"],
                "{content}"
            );
            let filled = super::fill(content, |name| {
                case["values"][name].as_str().map(str::to_string)
            });
            assert_eq!(filled, case["filled"].as_str().unwrap(), "{content}");
        }
    }
}
