// =============================================================================
// File: fold.rs - diacritic fold table shared by every client
// Purpose: one hand-maintained table that turns Latin letters with
// diacritics into plain lowercase ASCII, so a text search typed without
// Polish, German, French, Spanish or Czech marks ("zolw") finds the text that
// has them ("Żółw") - and every client (browser via protocol-wasm, Core,
// SDKs) folds exactly the same way. Kept as data rather than Unicode
// normalization: no tables of the size of `unicode-normalization` in the
// wasm, and the result never changes with a Unicode version bump.
// Example: `assert_eq!(fold("Żółw Straße"), "zolw strasse");`
// =============================================================================

/// `(letter, folded)` pairs sorted by code point. Covers Latin-1 Supplement
/// and Latin Extended-A letters plus Romanian comma-below letters and capital
/// sharp s. A German umlaut folds to the bare vowel ("ä" -> "a"), not to the
/// "ae" spelling, so "Mull" and "Müll" meet; ligatures and letters without a
/// decomposition (ß, æ, œ, ł, ø, þ) get their usual ASCII spelling.
pub const FOLD_TABLE: &[(char, &str)] = &[
    ('\u{00c0}', "a"),  // À
    ('\u{00c1}', "a"),  // Á
    ('\u{00c2}', "a"),  // Â
    ('\u{00c3}', "a"),  // Ã
    ('\u{00c4}', "a"),  // Ä
    ('\u{00c5}', "a"),  // Å
    ('\u{00c6}', "ae"), // Æ
    ('\u{00c7}', "c"),  // Ç
    ('\u{00c8}', "e"),  // È
    ('\u{00c9}', "e"),  // É
    ('\u{00ca}', "e"),  // Ê
    ('\u{00cb}', "e"),  // Ë
    ('\u{00cc}', "i"),  // Ì
    ('\u{00cd}', "i"),  // Í
    ('\u{00ce}', "i"),  // Î
    ('\u{00cf}', "i"),  // Ï
    ('\u{00d0}', "d"),  // Ð
    ('\u{00d1}', "n"),  // Ñ
    ('\u{00d2}', "o"),  // Ò
    ('\u{00d3}', "o"),  // Ó
    ('\u{00d4}', "o"),  // Ô
    ('\u{00d5}', "o"),  // Õ
    ('\u{00d6}', "o"),  // Ö
    ('\u{00d8}', "o"),  // Ø
    ('\u{00d9}', "u"),  // Ù
    ('\u{00da}', "u"),  // Ú
    ('\u{00db}', "u"),  // Û
    ('\u{00dc}', "u"),  // Ü
    ('\u{00dd}', "y"),  // Ý
    ('\u{00de}', "th"), // Þ
    ('\u{00df}', "ss"), // ß
    ('\u{00e0}', "a"),  // à
    ('\u{00e1}', "a"),  // á
    ('\u{00e2}', "a"),  // â
    ('\u{00e3}', "a"),  // ã
    ('\u{00e4}', "a"),  // ä
    ('\u{00e5}', "a"),  // å
    ('\u{00e6}', "ae"), // æ
    ('\u{00e7}', "c"),  // ç
    ('\u{00e8}', "e"),  // è
    ('\u{00e9}', "e"),  // é
    ('\u{00ea}', "e"),  // ê
    ('\u{00eb}', "e"),  // ë
    ('\u{00ec}', "i"),  // ì
    ('\u{00ed}', "i"),  // í
    ('\u{00ee}', "i"),  // î
    ('\u{00ef}', "i"),  // ï
    ('\u{00f0}', "d"),  // ð
    ('\u{00f1}', "n"),  // ñ
    ('\u{00f2}', "o"),  // ò
    ('\u{00f3}', "o"),  // ó
    ('\u{00f4}', "o"),  // ô
    ('\u{00f5}', "o"),  // õ
    ('\u{00f6}', "o"),  // ö
    ('\u{00f8}', "o"),  // ø
    ('\u{00f9}', "u"),  // ù
    ('\u{00fa}', "u"),  // ú
    ('\u{00fb}', "u"),  // û
    ('\u{00fc}', "u"),  // ü
    ('\u{00fd}', "y"),  // ý
    ('\u{00fe}', "th"), // þ
    ('\u{00ff}', "y"),  // ÿ
    ('\u{0100}', "a"),  // Ā
    ('\u{0101}', "a"),  // ā
    ('\u{0102}', "a"),  // Ă
    ('\u{0103}', "a"),  // ă
    ('\u{0104}', "a"),  // Ą
    ('\u{0105}', "a"),  // ą
    ('\u{0106}', "c"),  // Ć
    ('\u{0107}', "c"),  // ć
    ('\u{0108}', "c"),  // Ĉ
    ('\u{0109}', "c"),  // ĉ
    ('\u{010a}', "c"),  // Ċ
    ('\u{010b}', "c"),  // ċ
    ('\u{010c}', "c"),  // Č
    ('\u{010d}', "c"),  // č
    ('\u{010e}', "d"),  // Ď
    ('\u{010f}', "d"),  // ď
    ('\u{0110}', "d"),  // Đ
    ('\u{0111}', "d"),  // đ
    ('\u{0112}', "e"),  // Ē
    ('\u{0113}', "e"),  // ē
    ('\u{0114}', "e"),  // Ĕ
    ('\u{0115}', "e"),  // ĕ
    ('\u{0116}', "e"),  // Ė
    ('\u{0117}', "e"),  // ė
    ('\u{0118}', "e"),  // Ę
    ('\u{0119}', "e"),  // ę
    ('\u{011a}', "e"),  // Ě
    ('\u{011b}', "e"),  // ě
    ('\u{011c}', "g"),  // Ĝ
    ('\u{011d}', "g"),  // ĝ
    ('\u{011e}', "g"),  // Ğ
    ('\u{011f}', "g"),  // ğ
    ('\u{0120}', "g"),  // Ġ
    ('\u{0121}', "g"),  // ġ
    ('\u{0122}', "g"),  // Ģ
    ('\u{0123}', "g"),  // ģ
    ('\u{0124}', "h"),  // Ĥ
    ('\u{0125}', "h"),  // ĥ
    ('\u{0126}', "h"),  // Ħ
    ('\u{0127}', "h"),  // ħ
    ('\u{0128}', "i"),  // Ĩ
    ('\u{0129}', "i"),  // ĩ
    ('\u{012a}', "i"),  // Ī
    ('\u{012b}', "i"),  // ī
    ('\u{012c}', "i"),  // Ĭ
    ('\u{012d}', "i"),  // ĭ
    ('\u{012e}', "i"),  // Į
    ('\u{012f}', "i"),  // į
    ('\u{0130}', "i"),  // İ
    ('\u{0131}', "i"),  // ı
    ('\u{0132}', "ij"), // Ĳ
    ('\u{0133}', "ij"), // ĳ
    ('\u{0134}', "j"),  // Ĵ
    ('\u{0135}', "j"),  // ĵ
    ('\u{0136}', "k"),  // Ķ
    ('\u{0137}', "k"),  // ķ
    ('\u{0138}', "k"),  // ĸ
    ('\u{0139}', "l"),  // Ĺ
    ('\u{013a}', "l"),  // ĺ
    ('\u{013b}', "l"),  // Ļ
    ('\u{013c}', "l"),  // ļ
    ('\u{013d}', "l"),  // Ľ
    ('\u{013e}', "l"),  // ľ
    ('\u{013f}', "l"),  // Ŀ
    ('\u{0140}', "l"),  // ŀ
    ('\u{0141}', "l"),  // Ł
    ('\u{0142}', "l"),  // ł
    ('\u{0143}', "n"),  // Ń
    ('\u{0144}', "n"),  // ń
    ('\u{0145}', "n"),  // Ņ
    ('\u{0146}', "n"),  // ņ
    ('\u{0147}', "n"),  // Ň
    ('\u{0148}', "n"),  // ň
    ('\u{0149}', "n"),  // ŉ
    ('\u{014a}', "n"),  // Ŋ
    ('\u{014b}', "n"),  // ŋ
    ('\u{014c}', "o"),  // Ō
    ('\u{014d}', "o"),  // ō
    ('\u{014e}', "o"),  // Ŏ
    ('\u{014f}', "o"),  // ŏ
    ('\u{0150}', "o"),  // Ő
    ('\u{0151}', "o"),  // ő
    ('\u{0152}', "oe"), // Œ
    ('\u{0153}', "oe"), // œ
    ('\u{0154}', "r"),  // Ŕ
    ('\u{0155}', "r"),  // ŕ
    ('\u{0156}', "r"),  // Ŗ
    ('\u{0157}', "r"),  // ŗ
    ('\u{0158}', "r"),  // Ř
    ('\u{0159}', "r"),  // ř
    ('\u{015a}', "s"),  // Ś
    ('\u{015b}', "s"),  // ś
    ('\u{015c}', "s"),  // Ŝ
    ('\u{015d}', "s"),  // ŝ
    ('\u{015e}', "s"),  // Ş
    ('\u{015f}', "s"),  // ş
    ('\u{0160}', "s"),  // Š
    ('\u{0161}', "s"),  // š
    ('\u{0162}', "t"),  // Ţ
    ('\u{0163}', "t"),  // ţ
    ('\u{0164}', "t"),  // Ť
    ('\u{0165}', "t"),  // ť
    ('\u{0166}', "t"),  // Ŧ
    ('\u{0167}', "t"),  // ŧ
    ('\u{0168}', "u"),  // Ũ
    ('\u{0169}', "u"),  // ũ
    ('\u{016a}', "u"),  // Ū
    ('\u{016b}', "u"),  // ū
    ('\u{016c}', "u"),  // Ŭ
    ('\u{016d}', "u"),  // ŭ
    ('\u{016e}', "u"),  // Ů
    ('\u{016f}', "u"),  // ů
    ('\u{0170}', "u"),  // Ű
    ('\u{0171}', "u"),  // ű
    ('\u{0172}', "u"),  // Ų
    ('\u{0173}', "u"),  // ų
    ('\u{0174}', "w"),  // Ŵ
    ('\u{0175}', "w"),  // ŵ
    ('\u{0176}', "y"),  // Ŷ
    ('\u{0177}', "y"),  // ŷ
    ('\u{0178}', "y"),  // Ÿ
    ('\u{0179}', "z"),  // Ź
    ('\u{017a}', "z"),  // ź
    ('\u{017b}', "z"),  // Ż
    ('\u{017c}', "z"),  // ż
    ('\u{017d}', "z"),  // Ž
    ('\u{017e}', "z"),  // ž
    ('\u{017f}', "s"),  // ſ
    ('\u{0218}', "s"),  // Ș
    ('\u{0219}', "s"),  // ș
    ('\u{021a}', "t"),  // Ț
    ('\u{021b}', "t"),  // ț
    ('\u{1e9e}', "ss"), // ẞ
];

/// Fold of one character: its table entry, otherwise the character's
/// lowercase form (characters outside the table keep their marks).
pub fn fold_char(c: char, out: &mut String) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
        return;
    }
    match FOLD_TABLE.binary_search_by(|(k, _)| k.cmp(&c)) {
        Ok(i) => out.push_str(FOLD_TABLE[i].1),
        Err(_) => out.extend(c.to_lowercase()),
    }
}

/// Append the fold of `text` to `out`.
pub fn fold_into(text: &str, out: &mut String) {
    out.reserve(text.len());
    for c in text.chars() {
        fold_char(c, out);
    }
}

/// Fold of `text`: lowercase, diacritics of covered letters removed.
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    fold_into(text, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_unique_and_ascii() {
        assert!(FOLD_TABLE.windows(2).all(|w| w[0].0 < w[1].0));
        for (c, f) in FOLD_TABLE {
            assert!(!c.is_ascii(), "{c}");
            assert!(
                !f.is_empty() && f.bytes().all(|b| b.is_ascii_lowercase()),
                "{c} -> {f}"
            );
        }
    }

    #[test]
    fn fold_vectors() {
        let cases = [
            ("Żółw", "zolw"),
            ("ZAŻÓŁĆ GĘŚLĄ JAŹŃ", "zazolc gesla jazn"),
            ("Straße Müller ẞ", "strasse muller ss"),
            ("Œuvre façade crème naïve", "oeuvre facade creme naive"),
            ("Señor año", "senor ano"),
            (
                "Příliš žluťoučký kůň úpěl ďábelské ódy",
                "prilis zlutoucky kun upel dabelske ody",
            ),
            ("Ærø Þór", "aero thor"),
            ("Știință țară", "stiinta tara"),
            ("Ωmega 42", "ωmega 42"),
            ("", ""),
        ];
        for (input, want) in cases {
            assert_eq!(fold(input), want, "{input}");
        }
    }

}
