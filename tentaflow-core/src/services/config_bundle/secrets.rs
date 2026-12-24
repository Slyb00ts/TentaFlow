// ===== File: services/config_bundle/secrets.rs - what a person typed into a block that may open something =====
//
// A login belongs to an external service or a bridge, and those never hand theirs
// out. Yet some places of a block or a step take any text, and a person may have
// typed a password there. It stays on its server: `LEFT_OUT` takes its place in the
// bundle, the import names the block that waits for it, and what is typed in the
// same place on the other server stays there.
//
// Nobody can tell a password by its look alone, so where one is most likely to stand
// (a header or a query of a call, an argument of a command, the settings of an
// addon's block, a value given to an addon's tool) every typed value stays. Only
// what the run brings travels, and names of things the other server is asked for.
// Everywhere else a value stays when the name it was typed under or its shape says
// what it is.

use serde_json::{Map, Value};

use super::items::Need;
use super::references;
use crate::code_studio::redact;
use crate::flow_engine::expr;

/// An expression with it fails, so nothing is ever called with an empty password.
pub const LEFT_OUT: &str = redact::REDACTED;

const COMMAND: &str = "argv";
const HEADERS: &str = "headers";
/// The addresses of a call, below the one of its service.
const PATHS: [&str; 2] = ["path", "poll_path"];

/// Headers that describe the message and open nothing.
const PLAIN_HEADERS: [&str; 8] = [
    "accept",
    "accept-charset",
    "accept-language",
    "content-language",
    "content-type",
    "if-none-match",
    "prefer",
    "user-agent",
];

/// The shortest word taken for a password.
const SHORTEST: usize = 4;

/// Words that say how a login is sent.
const SCHEMES: [&str; 6] = ["bearer", "basic", "token", "digest", "apikey", "negotiate"];

/// What says where the values of a block go. A password never follows to another place.
const WHERE: [&str; 8] = [
    "type",
    "node_type",
    "service_id",
    "instance_id",
    "topic",
    "addon_id",
    "tool_name",
    "target_action_id",
];

/// Words of a name, in the languages of the console.
const NAMES: [&str; 17] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "token",
    "credential",
    "credentials",
    "authorization",
    "cookie",
    "apikey",
    "hasło",
    "haslo",
    "passwort",
    "kennwort",
    "contraseña",
    "contrasena",
    "passe",
];
/// What makes a key one that opens something: a topic has a partition key as well.
const KEYS: [&str; 7] = [
    "api",
    "access",
    "private",
    "secret",
    "subscription",
    "license",
    "signing",
];

/// What an expression can read while a flow or a process runs.
const SCOPE: [&str; 9] = [
    "payload",
    "vars",
    "meta",
    "artifacts",
    "inputs",
    "outputs",
    "item",
    "index",
    "callback_url",
];

/// `X-Api-Key`, `api_key` and `apiKey` are the same words.
pub(crate) fn words(name: &str) -> Vec<String> {
    let mut spaced = String::new();
    let mut after_small = false;
    for letter in name.chars() {
        if letter.is_uppercase() && after_small {
            spaced.push(' ');
        }
        after_small = letter.is_lowercase();
        spaced.extend(letter.to_lowercase());
    }
    let words = spaced.split(|letter: char| !letter.is_alphanumeric());
    words
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect()
}

pub(crate) fn names_a_secret(name: &str) -> bool {
    let words = words(name);
    let any = |of: &[&str]| words.iter().any(|word| of.contains(&word.as_str()));
    any(&NAMES) || (any(&["key"]) && any(&KEYS))
}

/// Whether a text put together with what the run brings gives nothing away: a
/// separator, or the word before a token.
fn is_harmless(text: &str) -> bool {
    let text = text.trim();
    text.chars().count() <= 1 || SCHEMES.contains(&text.to_lowercase().as_str())
}

fn is_of_a_word(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_'
}

/// Whether an expression reads the run and has nothing typed into it. What cannot be
/// made out here counts as typed.
fn is_from_the_run(text: &str) -> bool {
    let reads = |name: &&str| expr::references_variable(text, name).unwrap_or(false);
    if !SCOPE.iter().any(reads) {
        return false;
    }
    let mut rest = text;
    while let Some(at) = rest.find(['\'', '"']) {
        let (code, quoted) = rest.split_at(at);
        let Some((typed, after)) = quoted[1..].split_once(&quoted[..1]) else {
            return false;
        };
        // `vars['x']` reads by a key, `in ['x']` is a list with a word in it.
        let is_a_key = code.trim_end().strip_suffix('[').is_some_and(|of| {
            let word = of.rsplit(|letter| !is_of_a_word(letter)).next();
            let of_a_thing = of.ends_with(']') || !matches!(word, None | Some("" | "in"));
            of_a_thing && after.trim_start().starts_with(']')
        });
        let is_plain = is_a_key || is_harmless(typed);
        if typed.contains('\\') || !is_plain || !is_only_code(code) {
            return false;
        }
        rest = after;
    }
    is_only_code(rest)
}

/// Whether what stands outside the quotes holds no long number and no note.
fn is_only_code(code: &str) -> bool {
    let is_a_number = |word: &str| word.starts_with(|letter: char| letter.is_ascii_digit());
    let mut words = code.split(|letter| !is_of_a_word(letter));
    !code.contains("//") && !words.any(|word| word.len() >= SHORTEST && is_a_number(word))
}

/// The same for a text with places the run fills: `{{vars.x}}`, or `{x}` in an address.
fn is_filled_by_the_run(text: &str, open: &str, close: &str) -> bool {
    let is_a_name = |name: &str| {
        name.chars()
            .all(|letter| is_of_a_word(letter) || " .[]-".contains(letter))
    };
    let mut parts = text.split(open);
    parts.next().is_some_and(is_harmless)
        && parts.all(|part| {
            let filled = part.split_once(close);
            filled.is_some_and(|(name, after)| is_a_name(name) && is_harmless(after))
        })
}

/// Digits enough for a PIN; a limit or a number of attempts has fewer.
fn is_plain(text: &str) -> bool {
    let digits = text.bytes().filter(u8::is_ascii_digit).count();
    let is_small = digits < SHORTEST && text.parse::<f64>().is_ok();
    is_small || matches!(text, "true" | "false" | "null")
}

/// Whether the text stays on its server. `free` is a place that takes anything.
fn stays(name: &str, text: &str, free: bool) -> bool {
    let text = text.trim();
    let under_its_name = names_a_secret(name);
    if !(free || under_its_name) || text.is_empty() {
        return false;
    }
    let is_an_id = text
        .chars()
        .all(|letter| is_of_a_word(letter) || "-:./".contains(letter));
    let points_at_a_thing =
        is_an_id && !under_its_name && references::source_by_name(name).is_some();
    if is_plain(text) || points_at_a_thing {
        return false;
    }
    if text.contains("{{") {
        !is_filled_by_the_run(text, "{{", "}}")
    } else {
        !is_from_the_run(text)
    }
}

/// Takes the secrets out of settings; true when there was one.
pub fn leave_out(settings: &mut Value) -> bool {
    clean("", settings, false)
}

/// Whether what `name` holds in `fields` takes any text a person types.
fn takes_anything(fields: &Map<String, Value>, name: &str, value: &Value) -> bool {
    let text = |key: &str| fields.get(key).and_then(Value::as_str).unwrap_or_default();
    let of_an_addon = |key: &str| text(key).starts_with("addon.");
    match name {
        COMMAND | HEADERS => true,
        "query" => value.is_object(),
        "config" => of_an_addon("type") || of_an_addon("node_type"),
        "input_mapping" => fields
            .get("implementation")
            .is_some_and(|run| run.get("AddonTool").is_some()),
        "input" => !["", "flow"].contains(&text("target_type")),
        _ => false,
    }
}

fn clean(name: &str, value: &mut Value, free: bool) -> bool {
    match value {
        Value::Object(fields) => {
            let is_plain =
                |key: &str| name == HEADERS && PLAIN_HEADERS.contains(&key.to_lowercase().as_str());
            let places: Vec<bool> = fields
                .iter()
                // What a block writes into variables comes from its own result.
                .map(|(key, value)| match key.as_str() {
                    "output_mapping" => false,
                    key => (free && !is_plain(key)) || takes_anything(fields, key, value),
                })
                .collect();
            let fields = fields.iter_mut().zip(places);
            fields.fold(false, |found, ((key, value), free)| {
                clean(key, value, free) | found
            })
        }
        Value::Array(arguments) if name == COMMAND => clean_command(arguments),
        Value::Array(values) => {
            let values = values.iter_mut();
            values.fold(false, |found, value| clean(name, value, free) | found)
        }
        Value::String(text) => {
            let cleaned = if stays(name, text, free) {
                LEFT_OUT.to_string()
            } else if PATHS.contains(&name) {
                clean_path(&redact::redact_credentials(text))
            } else {
                redact::redact_credentials(text)
            };
            let found = cleaned != *text;
            *text = cleaned;
            found
        }
        Value::Number(number) if free && stays(name, &number.to_string(), free) => {
            *value = LEFT_OUT.into();
            true
        }
        _ => false,
    }
}

/// The query of an address is a query like any other: `{numer}` in it is filled by the run.
fn clean_path(path: &str) -> String {
    let Some((path, query)) = path.split_once('?') else {
        return path.to_string();
    };
    let pairs = query.split('&').map(|pair| match pair.split_once('=') {
        Some((key, value)) if stays(key, value, true) && !is_filled_by_the_run(value, "{", "}") => {
            format!("{key}={LEFT_OUT}")
        }
        _ => pair.to_string(),
    });
    format!("{path}?{}", pairs.collect::<Vec<_>>().join("&"))
}

/// The program and the names of its options travel, what they are given does not.
fn clean_command(arguments: &mut [Value]) -> bool {
    let mut found = false;
    for argument in arguments.iter_mut().skip(1) {
        let Value::String(text) = argument else {
            continue;
        };
        let is_option = match text.strip_prefix("--") {
            Some(long) => !long.contains('='),
            // `-pzima2026` is an option and its value in one.
            None => text.strip_prefix('-').is_some_and(|short| {
                short.len() <= 3 && short.bytes().all(|byte| byte.is_ascii_alphabetic())
            }),
        };
        let cleaned = match text.split_once('=') {
            _ if is_option || !stays("", text, true) => continue,
            Some((option, _)) if option.starts_with("--") => format!("{option}={LEFT_OUT}"),
            _ => LEFT_OUT.to_string(),
        };
        found |= cleaned != *text;
        *text = cleaned;
    }
    found
}

/// Gives `incoming` what was typed into the same places of `here`, where the two
/// say the same apart from it and send it to the same place.
pub fn put_back(incoming: &mut Value, here: &Value) {
    let mut shown = here.clone();
    leave_out(&mut shown);
    fill(incoming, &shown, here);
}

fn goes_elsewhere(incoming: &Map<String, Value>, here: &Map<String, Value>) -> bool {
    let tool = |fields: &Map<String, Value>| {
        let run = fields.get("implementation");
        run.and_then(|run| run.get("AddonTool")).cloned()
    };
    let moved = |key: &&str| incoming.get(*key) != here.get(*key);
    WHERE.iter().any(moved) || tool(incoming) != tool(here)
}

fn fill(incoming: &mut Value, shown: &Value, here: &Value) {
    match (incoming, shown, here) {
        (Value::Object(incoming), Value::Object(shown), Value::Object(here)) => {
            if goes_elsewhere(incoming, shown) {
                return;
            }
            for (name, value) in incoming {
                if let (Some(shown), Some(here)) = (shown.get(name), here.get(name)) {
                    fill(value, shown, here);
                }
            }
        }
        (Value::Array(incoming), Value::Array(shown), Value::Array(here)) => {
            // An argument means something only among the others.
            if incoming.iter().any(is_left_out) {
                if *incoming == *shown {
                    incoming.clone_from(here);
                }
                return;
            }
            for (index, value) in incoming.iter_mut().enumerate() {
                // Blocks and steps are known by their id, wherever they stand.
                let index = match value["id"].as_str() {
                    Some(id) => shown.iter().position(|one| one["id"].as_str() == Some(id)),
                    None => Some(index),
                };
                let shown = index.and_then(|index| shown.get(index));
                let here = index.and_then(|index| here.get(index));
                if let (Some(shown), Some(here)) = (shown, here) {
                    fill(value, shown, here);
                }
            }
        }
        (incoming, shown, here) => {
            if is_left_out(incoming) && *incoming == *shown {
                *incoming = here.clone();
            }
        }
    }
}

fn is_left_out(value: &Value) -> bool {
    value.as_str().is_some_and(|text| text.contains(LEFT_OUT))
}

/// The names of the settings a typed value is missing from. One that lost only a part
/// of its text has an empty name: the setting itself is there.
fn missing(name: &str, value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(fields) => {
            fields
                .iter()
                .for_each(|(name, value)| missing(name, value, found));
        }
        Value::Array(values) => values.iter().for_each(|value| missing(name, value, found)),
        value if is_left_out(value) => {
            let whole = value.as_str() == Some(LEFT_OUT) || name == COMMAND;
            let name = if whole { name } else { "" };
            if !found.iter().any(|known| known == name) {
                found.push(name.to_string());
            }
        }
        _ => {}
    }
}

/// What the person types into one block again.
pub fn missing_in(settings: &Value, block: &str, block_kind: &str) -> Vec<Need> {
    let mut names = Vec::new();
    missing("", settings, &mut names);
    let need = |name: String| Need {
        kind: "typed".to_string(),
        name,
        block: block.to_string(),
        block_kind: block_kind.to_string(),
    };
    names.into_iter().map(need).collect()
}

pub fn missing_in_flow(flow_json: &str) -> Vec<Need> {
    let flow: Value = serde_json::from_str(flow_json).unwrap_or_default();
    let blocks = flow["nodes"].as_array().into_iter().flatten();
    let needs = blocks.flat_map(|block| {
        let text = |key: &str| block[key].as_str().unwrap_or_default().trim();
        missing_in(&block["config"], text("label"), text("type"))
    });
    needs.collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn cleaned(mut settings: Value) -> Value {
        leave_out(&mut settings);
        settings
    }

    #[test]
    fn a_value_typed_where_anything_may_stand_stays() {
        let place = |place: &str, name: &str, value: &str| match place {
            "header" => json!({ "headers": { name: value } }),
            "query" => json!({ "query": { name: value } }),
            "addon" => json!({ "type": "addon.laboratorium.wyslij", "config": { name: value } }),
            "given" => {
                json!({ "type": "llm", "config": { "input_mapping": { "headers": value } } })
            }
            "tool" => json!({
                "implementation": { "AddonTool": { "addon_id": "a", "tool_name": "b" } },
                "input_mapping": { name: value }
            }),
            _ => json!({ name: value }),
        };
        // The names say nothing, the places do.
        for (where_, name, value) in [
            ("header", "X-Oddzial", "'zima2026'"),
            ("header", "Authorization", "'Basic ' + 'dXNlcjpoYXNsbw=='"),
            // An expression is typed as well, whatever it reads next to it.
            ("header", "Authorization", "'Bearer abc123'"),
            ("header", "Authorization", "'Bearer ' + 'abc123'"),
            (
                "header",
                "Authorization",
                "\"Bearer \" + \"abc\" + vars.token",
            ),
            ("header", "Authorization", "'Bearer abc' + vars.token"),
            ("header", "Authorization", "'''Bearer abc''' + vars.token"),
            ("header", "Authorization", "r'\\' + 'abc' + vars.token"),
            ("header", "Authorization", "vars.jest ? vars.token : 'abc'"),
            ("header", "X-Znak", "vars.znak in ['abc'] ? 'a' : 'b'"),
            ("header", "X-Znak", "vars.znak // abc"),
            ("header", "X-Znak", "vars.znak + string(4412)"),
            ("header", "X-Podpis", "payload.numer + ':zima'"),
            ("query", "k", "'abc' + payload.numer"),
            ("query", "flow_id", "'abc'"),
            ("query", "k", "'zima'"),
            ("addon", "wejscie", "zima"),
            ("addon", "wejscie", "zima{{vars.numer}}"),
            ("addon", "wejscie", "{{vars.numer || 'zima'}}"),
            ("addon", "wejscie", "'{{' + 'zima' + '}}'"),
            ("addon", "wejscie", "2026"),
            ("header", "X-Pin", "4412"),
            ("given", "headers", "{'X-Oddzial': 'zima'}"),
            ("tool", "wejscie", "'zima'"),
            ("setting", "hasło", "zima 2026"),
            ("setting", "hasło", "4412"),
            ("setting", "client_secret", "payload-4412!"),
            ("setting", "Authorization", "'Bearer zimowy' + vars.token"),
        ] {
            let left = cleaned(place(where_, name, value));
            assert_eq!(
                left,
                place(where_, name, LEFT_OUT),
                "{where_} {name} {value}"
            );
        }
        // What the run brings, what opens nothing, what names a thing.
        for (where_, name, value) in [
            ("header", "Authorization", "'Bearer ' + vars.token"),
            ("header", "X-Api-Key", "vars['klucz_uslugi']"),
            (
                "header",
                "X-Wizyta",
                "payload['wizyta'].oddzial + '/' + payload.numer",
            ),
            ("header", "Accept", "'application/fhir+json'"),
            ("query", "limit", "100"),
            ("addon", "wejscie", "{{vars.numer}} {{vars.rok}}"),
            ("addon", "wejscie", "Bearer {{vars.token}}"),
            ("addon", "agent_id", "agent-1"),
            ("addon", "zawsze", "true"),
            ("tool", "wejscie", "payload.termin"),
            ("setting", "token", "{{vars.token}}"),
            ("setting", "key", "'laboratorium'"),
            (
                "setting",
                "expression",
                "payload.token == 'x' && vars.key == 5",
            ),
            ("setting", "query", "wyniki z ostatniego tygodnia"),
            (
                "setting",
                "system_prompt",
                "Zwróć:\n-pacjent\n-powód, hasło = nazwa oddziału",
            ),
            (
                "setting",
                "service_id",
                "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
            ),
        ] {
            let kept = place(where_, name, value);
            assert_eq!(cleaned(kept.clone()), kept, "{where_} {name} {value}");
        }

        // A shape that is a password wherever it stands, and a command.
        let shapes = json!({
            "system_prompt": "Wołaj z sk-abcdefghijklmnop1234 i pisz krótko.",
            "opis": "https://jan:zima2026@rejestr.example/wyniki",
            "path": "/wyniki/{numer}?k=zima&m=zima{numer}&oddzial={oddzial}&limit=10",
            "type": "addon.laboratorium.wyslij",
            "config": { "pin": 4412, "prog": 0.75, "zawsze": true },
            "max_token": 4096,
            "argv": ["mysql", "-pzima", "-v", "--user=jan", "--host", "db", "--port", "3306"],
        });
        let expected = json!({
            "system_prompt": format!("Wołaj z {LEFT_OUT} i pisz krótko."),
            "opis": format!("https://{LEFT_OUT}@rejestr.example/wyniki"),
            "path": format!("/wyniki/{{numer}}?k={LEFT_OUT}&m={LEFT_OUT}&oddzial={{oddzial}}&limit=10"),
            "type": "addon.laboratorium.wyslij",
            "config": { "pin": LEFT_OUT, "prog": 0.75, "zawsze": true },
            "max_token": 4096,
            "argv": ["mysql", LEFT_OUT, "-v", format!("--user={LEFT_OUT}"), "--host", LEFT_OUT,
                     "--port", LEFT_OUT],
        });
        assert_eq!(cleaned(shapes), expected);
    }

    #[test]
    fn what_is_typed_here_comes_back_only_to_its_own_place() {
        let block = |id: &str, service: &str, key: &str, prompt: &str| {
            json!({ "id": id, "type": "external_service", "config": {
                "service_id": service, "headers": { "X-Oddzial": key }, "opis": prompt } })
        };
        let secret_prompt = "Klucz: sk-abcdefghijklmnop1234";
        let command =
            |program: &str| json!({ "id": program, "config": { "argv": ["mysql", "-p", "zima"] } });
        let here = json!([
            block("a", "s", "'tu-a'", secret_prompt),
            block("b", "s", "'tu-b'", ""),
            block("c", "s", "'tu-c'", ""),
            command("d"),
            command("e"),
        ]);
        let mut there = json!([
            block("new", "s", "'tam'", ""),
            block("b", "s", "'tam'", ""),
            block("c", "another", "'tam'", ""),
            block("a", "s", "'tam'", &format!("{secret_prompt}. Pisz krótko.")),
            command("d"),
            command("e"),
        ]);
        there[5]["config"]["argv"][0] = json!("curl");
        let mut incoming = cleaned(there);
        put_back(&mut incoming, &here);
        let changed = format!("Klucz: {LEFT_OUT}. Pisz krótko.");
        let mut expected = json!([
            block("new", "s", LEFT_OUT, ""),
            block("b", "s", "'tu-b'", ""),
            block("c", "another", LEFT_OUT, ""),
            block("a", "s", "'tu-a'", &changed),
            command("d"),
            command("e"),
        ]);
        expected[5]["config"]["argv"] = json!(["curl", "-p", LEFT_OUT]);
        assert_eq!(incoming, expected);
        let mut names = Vec::new();
        missing("", &incoming, &mut names);
        assert_eq!(names, ["X-Oddzial", "", "argv"]);
    }
}
