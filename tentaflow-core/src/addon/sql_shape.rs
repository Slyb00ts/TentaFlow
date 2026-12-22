// =============================================================================
// File: addon/sql_shape.rs - which row an addon write statement addresses
// =============================================================================
//
// Replication needs to know, from a statement's text, which bound parameters
// name the row it writes: retention supersedes an UPDATE only by a later write
// to the same row, and a manual `accept_remote` removes exactly the row an
// INSERT is about to replace. Both refuse every shape they cannot read with
// certainty, so a misread statement is kept or refused, never mis-addressed.

/// The parameter numbers (1-based) that pick the row of an `UPDATE` or
/// `DELETE` addressing one row by its full primary key, in `primary_key`
/// order (the rowid alone for a table without one): the statement starts
/// with the verb (no CTE), has no `FROM` before its `WHERE`, and the `WHERE` is
/// only `column = ?` terms joined by `AND`, naming every primary-key column (or
/// the rowid of a table without one). Any other shape returns `None`: its row
/// set may drift between two runs. The row is the one the text names, which is
/// not always the only one written: see `may_write_another_row`.
pub(crate) fn statement_key_params(query: &str, primary_key: &[String]) -> Option<Vec<usize>> {
    let tokens = tokenize(query)?;
    let verb = match tokens.first()? {
        Token::Word(word) => word.to_ascii_lowercase(),
        _ => return None,
    };
    if verb != "update" && verb != "delete" {
        return None;
    }
    let mut depth = 0i32;
    let mut where_at = None;
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::Open => depth += 1,
            Token::Close => depth -= 1,
            Token::Word(word) if depth == 0 => {
                let word = word.to_ascii_lowercase();
                if word == "where" {
                    where_at = Some(index);
                    break;
                }
                if verb == "update" && word == "from" {
                    return None;
                }
            }
            _ => {}
        }
    }
    let condition = &tokens[where_at? + 1..];
    let mut columns = Vec::new();
    let mut params = Vec::new();
    for term in
        condition.split(|token| matches!(token, Token::Word(w) if w.eq_ignore_ascii_case("and")))
    {
        let (column, param) = match term {
            [Token::Ident(column), Token::Equals, Token::Param(param)]
            | [Token::Param(param), Token::Equals, Token::Ident(column)] => (column, *param),
            [Token::Word(column), Token::Equals, Token::Param(param)]
            | [Token::Param(param), Token::Equals, Token::Word(column)] => (column, *param),
            _ => return None,
        };
        columns.push(column.to_ascii_lowercase());
        params.push(param);
    }
    if primary_key.is_empty() {
        let rowid = columns.iter().position(|c| is_rowid(c))?;
        return Some(vec![params[rowid]]);
    }
    primary_key
        .iter()
        .map(|pk| columns.iter().position(|c| c == pk).map(|i| params[i]))
        .collect()
}

pub(crate) fn is_rowid(column: &str) -> bool {
    matches!(column, "rowid" | "oid" | "_rowid_")
}

/// Whether the first `SET` in `tokens` assigns a key column or the rowid. A
/// `(a, b) = (...)` assignment counts as one: it is too rare to read.
fn assigns_key(tokens: &[Token], primary_key: &[String]) -> bool {
    let mut depth = 0i32;
    let mut in_set = false;
    let mut starts = false;
    for token in tokens {
        if starts {
            match token {
                Token::Word(name) | Token::Ident(name) => {
                    let name = name.to_ascii_lowercase();
                    if is_rowid(&name) || primary_key.contains(&name) {
                        return true;
                    }
                }
                _ => return true,
            }
            starts = false;
            continue;
        }
        match token {
            Token::Open => depth += 1,
            Token::Close => depth -= 1,
            Token::Comma if in_set && depth == 0 => starts = true,
            Token::Word(word) if !in_set && word.eq_ignore_ascii_case("set") => {
                in_set = true;
                starts = true;
            }
            _ => {}
        }
    }
    false
}

/// The parameter numbers (1-based) that carry the primary-key values of a
/// single-row `INSERT`/`REPLACE`, in `primary_key` order: the statement names
/// its columns, has exactly one `VALUES` row made only of bound parameters, and
/// that column list covers every primary-key column. `INSERT ... SELECT`,
/// several value rows, expressions in `VALUES` or a key column left to its
/// default return `None`.
pub(crate) fn insert_key_params(query: &str, primary_key: &[String]) -> Option<Vec<usize>> {
    if primary_key.is_empty() {
        return None;
    }
    let tokens = tokenize(query)?;
    let word_at = |i: usize, expected: &str| matches!(tokens.get(i), Some(Token::Word(w)) if w.eq_ignore_ascii_case(expected));
    let mut at = if word_at(0, "replace") {
        1
    } else if word_at(0, "insert") {
        // `INSERT OR <conflict>`
        if word_at(1, "or") {
            3
        } else {
            1
        }
    } else {
        return None;
    };
    if !word_at(at, "into") {
        return None;
    }
    at += 1;
    // Table name, optionally `schema.table`, optionally `AS alias`.
    if !matches!(tokens.get(at), Some(Token::Word(_) | Token::Ident(_))) {
        return None;
    }
    at += 1;
    if matches!(tokens.get(at), Some(Token::Dot)) {
        if !matches!(tokens.get(at + 1), Some(Token::Word(_) | Token::Ident(_))) {
            return None;
        }
        at += 2;
    }
    if word_at(at, "as") {
        at += 2;
    }
    let columns = parenthesized_list(&tokens, &mut at, |token| match token {
        Token::Word(name) | Token::Ident(name) => Some(name.to_ascii_lowercase()),
        _ => None,
    })?;
    if !word_at(at, "values") {
        return None;
    }
    at += 1;
    let values = parenthesized_list(&tokens, &mut at, |token| match token {
        Token::Param(number) => Some(*number),
        _ => None,
    })?;
    // One value row only: a second row could address another key.
    if matches!(tokens.get(at), Some(Token::Comma)) || values.len() != columns.len() {
        return None;
    }
    primary_key
        .iter()
        .map(|pk| {
            columns
                .iter()
                .position(|column| column == pk)
                .map(|index| values[index])
        })
        .collect()
}

/// Whether a write may touch a row other than the one `statement_key_params`
/// or `insert_key_params` names: an `UPDATE` assigning a key column, or an
/// `INSERT` whose `ON CONFLICT ... DO UPDATE` has a conflict target that is not
/// the primary key or assigns a key column.
pub(crate) fn may_write_another_row(query: &str, primary_key: &[String]) -> bool {
    let Some(tokens) = tokenize(query) else {
        return true;
    };
    let is_word = |token: &Token, expected: &str| matches!(token, Token::Word(word) if word.eq_ignore_ascii_case(expected));
    if tokens.first().is_some_and(|token| is_word(token, "update")) {
        return assigns_key(&tokens, primary_key);
    }
    tokens
        .windows(2)
        .enumerate()
        .filter(|(_, pair)| is_word(&pair[0], "on") && is_word(&pair[1], "conflict"))
        .any(|(index, _)| {
            let mut at = index + 2;
            let target = parenthesized_list(&tokens, &mut at, |token| match token {
                Token::Word(name) | Token::Ident(name) => Some(name.to_ascii_lowercase()),
                _ => None,
            });
            let Some(action) = tokens[at..].iter().position(|token| is_word(token, "do")) else {
                return true;
            };
            let action = &tokens[at + action + 1..];
            if !action.first().is_some_and(|token| is_word(token, "update")) {
                return false;
            }
            let names_the_key = target.is_some_and(|columns| {
                columns.len() == primary_key.len()
                    && primary_key.iter().all(|pk| columns.contains(pk))
            });
            !names_the_key || assigns_key(action, primary_key)
        })
}

/// Reads `( item, item, ... )` at `*at`, every item a single token accepted
/// by `item`, and moves `*at` past the closing parenthesis.
fn parenthesized_list<T>(
    tokens: &[Token],
    at: &mut usize,
    item: impl Fn(&Token) -> Option<T>,
) -> Option<Vec<T>> {
    if !matches!(tokens.get(*at), Some(Token::Open)) {
        return None;
    }
    let mut out = Vec::new();
    let mut i = *at + 1;
    loop {
        out.push(item(tokens.get(i)?)?);
        match tokens.get(i + 1)? {
            Token::Comma => i += 2,
            Token::Close => {
                *at = i + 2;
                return Some(out);
            }
            _ => return None,
        }
    }
}

#[derive(Debug, PartialEq)]
enum Token {
    /// Keyword or bare identifier.
    Word(String),
    /// Quoted identifier.
    Ident(String),
    /// Bound parameter, by number.
    Param(usize),
    Equals,
    Open,
    Close,
    Comma,
    Dot,
    Other,
}

/// A small SQL tokenizer, enough to find parameter numbers and top-level
/// keywords: string literals, quoted identifiers and comments are skipped as
/// units. Named parameters return `None` (their numbering is not textual).
fn tokenize(query: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = query.chars().collect();
    let mut tokens = Vec::new();
    let mut highest_param = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        match c {
            c if c.is_whitespace() => i += 1,
            '-' if chars.get(i + 1) == Some(&'-') => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if chars.get(i + 1) == Some(&'*') => {
                i += 2;
                while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                    i += 1;
                }
                i += 2;
            }
            '\'' => {
                i += 1;
                loop {
                    match chars.get(i) {
                        None => return None,
                        Some('\'') if chars.get(i + 1) == Some(&'\'') => i += 2,
                        Some('\'') => {
                            i += 1;
                            break;
                        }
                        Some(_) => i += 1,
                    }
                }
                tokens.push(Token::Other);
            }
            '"' | '`' | '[' => {
                let close = if c == '[' { ']' } else { c };
                let start = i + 1;
                i = start;
                while i < chars.len() && chars[i] != close {
                    i += 1;
                }
                if i >= chars.len() {
                    return None;
                }
                tokens.push(Token::Ident(chars[start..i].iter().collect()));
                i += 1;
            }
            '?' => {
                i += 1;
                let start = i;
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                let number = if i > start {
                    chars[start..i].iter().collect::<String>().parse().ok()?
                } else {
                    highest_param + 1
                };
                highest_param = highest_param.max(number);
                tokens.push(Token::Param(number));
            }
            ':' | '@' | '$' => return None,
            '=' => {
                i += 1;
                if chars.get(i) == Some(&'=') {
                    i += 1;
                }
                tokens.push(Token::Equals);
            }
            '(' => {
                tokens.push(Token::Open);
                i += 1;
            }
            ')' => {
                tokens.push(Token::Close);
                i += 1;
            }
            ',' => {
                tokens.push(Token::Comma);
                i += 1;
            }
            '.' if !chars.get(i + 1).is_some_and(char::is_ascii_digit) => {
                tokens.push(Token::Dot);
                i += 1;
            }
            c if c.is_alphanumeric() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                tokens.push(Token::Word(chars[start..i].iter().collect()));
            }
            _ => {
                tokens.push(Token::Other);
                i += 1;
            }
        }
    }
    Some(tokens)
}

#[cfg(test)]
mod tests {
    use super::{insert_key_params, may_write_another_row, statement_key_params};

    fn pk(cols: &[&str]) -> Vec<String> {
        cols.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn key_params_follow_the_primary_key_terms() {
        let lww = "UPDATE notes SET content = CASE WHEN content_ms < ?1 THEN ?2 ELSE content END, \
                   content_ms = MAX(content_ms, ?1) WHERE id = ?3";
        assert_eq!(statement_key_params(lww, &pk(&["id"])), Some(vec![3]));
        assert_eq!(
            statement_key_params("UPDATE t SET a = ?, b = ? WHERE id = ?", &pk(&["id"])),
            Some(vec![3])
        );
        assert_eq!(
            statement_key_params("DELETE FROM t WHERE \"a\" = ? AND ? = b", &pk(&["b", "a"])),
            Some(vec![2, 1])
        );
        assert_eq!(
            statement_key_params("DELETE FROM t WHERE rowid = ?", &[]),
            Some(vec![1])
        );
    }

    #[test]
    fn statements_whose_rows_may_drift_have_no_key() {
        let id = pk(&["id"]);
        // Predicate beyond the key, partial key, no WHERE, CTE, UPDATE FROM,
        // named parameters, INSERT.
        for query in [
            "UPDATE t SET a = ? WHERE id = ? AND owner = 'x'",
            "UPDATE t SET a = ? WHERE folder = ?",
            "UPDATE t SET a = ?",
            "WITH c AS (SELECT 1) UPDATE t SET a = ? WHERE id = ?",
            "UPDATE t SET a = u.b FROM u WHERE id = ?",
            "UPDATE t SET a = :a WHERE id = :id",
            "INSERT INTO t (id) VALUES (?)",
            "UPDATE t SET a = ? WHERE id IN (?, ?)",
            "UPDATE t SET a = ? WHERE id = ? OR id = ?",
        ] {
            assert_eq!(statement_key_params(query, &id), None, "{query}");
        }
        assert_eq!(
            statement_key_params("UPDATE t SET a = ? WHERE a = ?", &pk(&["a", "b"])),
            None
        );
    }

    #[test]
    fn a_where_inside_a_subquery_or_literal_is_not_the_statement_where() {
        assert_eq!(
            statement_key_params(
                "UPDATE t SET a = (SELECT x FROM u WHERE u.k = ?), b = 'WHERE' WHERE id = ?",
                &pk(&["id"])
            ),
            Some(vec![2])
        );
    }

    #[test]
    fn insert_key_params_map_every_key_column_to_its_value() {
        let shares = pk(&["note_id", "user_id"]);
        assert_eq!(
            insert_key_params(
                "INSERT INTO note_shares (role, user_id, note_id) VALUES (?1, ?2, ?3)",
                &shares
            ),
            Some(vec![3, 2])
        );
        assert_eq!(
            insert_key_params(
                "INSERT OR REPLACE INTO main.\"note_shares\" (note_id, user_id) VALUES (?, ?) \
                 ON CONFLICT DO NOTHING",
                &shares
            ),
            Some(vec![1, 2])
        );
        assert_eq!(
            insert_key_params("REPLACE INTO notes(id, title) VALUES(?2, ?1)", &pk(&["id"])),
            Some(vec![2])
        );
    }

    /// An upsert may land on the row another unique key picks, and either
    /// statement may move the row to another primary key.
    #[test]
    fn a_write_may_touch_a_row_other_than_the_one_it_names() {
        let id = pk(&["id"]);
        for (tail, other) in [
            ("", false),
            ("ON CONFLICT DO NOTHING", false),
            ("ON CONFLICT (name) DO NOTHING", false),
            (
                "ON CONFLICT(\"ID\") DO UPDATE SET name = excluded.name",
                false,
            ),
            ("ON CONFLICT(name) DO UPDATE SET hits = hits + 1", true),
            ("ON CONFLICT DO UPDATE SET hits = hits + 1", true),
            ("ON CONFLICT(id) DO UPDATE SET id = ?3", true),
        ] {
            let query = format!("INSERT INTO tags (id, name) VALUES (?1, ?2) {tail}");
            assert_eq!(may_write_another_row(&query, &id), other, "{query}");
        }
        for (set, other) in [
            ("a = max(id, ?1), b = ?2", false),
            ("a = max(a, ?1), \"ID\" = ?2", true),
            ("rowid = ?1", true),
            ("(a, id) = (?1, ?2)", true),
        ] {
            let query = format!("UPDATE t SET {set} WHERE id = ?3");
            assert_eq!(may_write_another_row(&query, &id), other, "{query}");
            assert_eq!(statement_key_params(&query, &id), Some(vec![3]), "{query}");
        }
    }

    #[test]
    fn inserts_that_do_not_name_the_whole_key_have_no_key() {
        let shares = pk(&["note_id", "user_id"]);
        for query in [
            "INSERT INTO note_shares (note_id, role) VALUES (?1, ?2)",
            "INSERT INTO note_shares VALUES (?1, ?2)",
            "INSERT INTO note_shares (note_id, user_id) SELECT ?1, id FROM users",
            "INSERT INTO note_shares (note_id, user_id) VALUES (?1, lower(?2))",
            "INSERT INTO note_shares (note_id, user_id) VALUES (?1, ?2), (?3, ?4)",
            "INSERT INTO note_shares (note_id, user_id) VALUES (?1, 'x')",
            "INSERT INTO note_shares (note_id, user_id) VALUES (:a, :b)",
            "UPDATE note_shares SET role = ? WHERE note_id = ? AND user_id = ?",
        ] {
            assert_eq!(insert_key_params(query, &shares), None, "{query}");
        }
        assert_eq!(
            insert_key_params("INSERT INTO t (id) VALUES (?)", &[]),
            None
        );
    }
}
