// =============================================================================
// File: tentaflow-console/src/words.rs
// Purpose: What the screens say, in the languages of the program, and how a
//          refusal of the server is told to a person.
// =============================================================================

use tentaflow_protocol::message_body::ProtocolErrorCode;
use tentaflow_view::Locale;

use crate::link::{Refusal, Why};

/// For `Locale::knows`.
pub const WORDS: [(&str, &str); 5] = [
    ("pl", include_str!("../words/pl.txt")),
    ("en", include_str!("../words/en.txt")),
    ("de", include_str!("../words/de.txt")),
    ("fr", include_str!("../words/fr.txt")),
    ("es", include_str!("../words/es.txt")),
];

/// What a person reads when a screen has no words of its own for the refusal.
pub fn refused(locale: &Locale, why: &Refusal) -> String {
    match why.why {
        Why::Away | Why::Broke | Why::Ended => locale.t("away.ask").into(),
        Why::Late => locale.t("refused.late").into(),
        Why::Strange => locale.t("refused.broken").into(),
        Why::Says(code) => {
            let kind = match code {
                ProtocolErrorCode::RateLimited => "refused.often",
                ProtocolErrorCode::PolicyDenied => "refused.right",
                ProtocolErrorCode::NotFound => "refused.gone",
                ProtocolErrorCode::AuthRequired => "refused.out",
                ProtocolErrorCode::Internal => "refused.inside",
                _ if why.says.is_empty() => "entry.error",
                // Better in English than not at all.
                _ => return why.says.clone(),
            };
            locale.t(kind).into()
        }
    }
}
