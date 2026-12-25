// =============================================================================
// File: tentaflow-console/src/session.rs
// Purpose: Who the server knows this window as. All windows of a browser keep
//          one token between them, so what lies there may already belong to a
//          session begun in another one. A window takes its token once: what it
//          asks is always asked in the name of the person it was opened for.
// =============================================================================

use std::rc::Rc;

use serde_json::Value;

use crate::place::Place;

/// The same name under which the program kept it before.
pub const TOKEN: &str = "tentaflow_jwt";

pub struct Session {
    place: Rc<dyn Place>,
    own: Option<String>,
}

/// What a token says about itself.
fn claims(token: &str) -> Option<Value> {
    serde_json::from_slice(&plain(token.split('.').nth(1)?)?).ok()
}

/// Base64 of an address, without its padding.
fn plain(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    let (mut held, mut bits) = (0u32, 0);
    for letter in text.bytes().filter(|letter| *letter != b'=') {
        let six = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        };
        held = (held << 6 | u32::from(six)) & 0xffff;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((held >> bits) as u8);
        }
    }
    Some(bytes)
}

/// Read from the token itself, so that an old session ends without a question.
pub fn is_over(token: &str, now: f64) -> bool {
    claims(token).and_then(|own| own["exp"].as_f64()).is_some_and(|until| until * 1000.0 <= now)
}

impl Session {
    pub fn new(place: Rc<dyn Place>) -> Session {
        Session { own: place.kept(TOKEN).filter(|token| !token.is_empty()), place }
    }

    pub fn token(&self) -> Option<&str> {
        self.own.as_deref()
    }

    /// Somebody signed in here: it is the session of this window and of all others.
    pub fn begin(&mut self, token: &str) {
        self.place.keep(TOKEN, token);
        self.own = Some(token.to_owned());
    }

    /// The others go on when another window has a newer session already.
    pub fn end(&mut self) {
        let own = self.own.take();
        if own.is_some() && own == self.place.kept(TOKEN) {
            self.place.forget(TOKEN);
        }
    }

    /// Goes over to whatever session the browser is in now, or to none.
    pub fn moves(&mut self) {
        self.own = self.place.kept(TOKEN).filter(|token| !token.is_empty());
    }

    /// Whether the browser is still in the session of this window. The same person
    /// signed in again elsewhere is, and the window goes on under the newer token.
    pub fn follows(&mut self) -> bool {
        let now = self.place.kept(TOKEN).filter(|token| !token.is_empty());
        if now == self.own {
            return true;
        }
        let who = |token: &Option<String>| {
            let own = claims(token.as_deref()?)?;
            let who = own["user_id"].clone();
            (!who.is_null()).then(|| (who, own["password_change_only"].clone()))
        };
        let same = who(&self.own).is_some_and(|mine| who(&now) == Some(mine));
        if same {
            self.own = now;
        }
        same
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::play::Stage;

    /// A token with these claims; nobody checks its signature here.
    fn token(claims: &str) -> String {
        const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut says = String::new();
        for three in claims.as_bytes().chunks(3) {
            let held = three.iter().fold(0u32, |held, byte| held << 8 | u32::from(*byte)) << (8 * (3 - three.len()));
            says.extend((0..=three.len()).map(|at| LETTERS[(held >> (18 - 6 * at) & 63) as usize] as char));
        }
        format!("head.{says}.sign")
    }

    #[test]
    fn a_window_stays_in_the_session_it_was_opened_in() {
        let place = Stage::new();
        let anna = token(r#"{"user_id":"anna","exp":2000}"#);
        let newer = token(r#"{"user_id":"anna","exp":3000}"#);
        let jan = token(r#"{"user_id":"jan","exp":3000,"name":"Żółć ?>"}"#);
        place.keep(TOKEN, &anna);
        let mut own = Session::new(place.clone());
        assert_eq!(own.token(), Some(anna.as_str()));
        assert!(!is_over(&anna, 1_999_000.0) && is_over(&anna, 2_000_000.0));
        assert_eq!(claims(&jan).expect("they can be read")["name"], "Żółć ?>");
        place.keep(TOKEN, &newer);
        assert!(own.follows(), "the same person signed in again");
        assert_eq!(own.token(), Some(newer.as_str()));
        place.keep(TOKEN, &jan);
        assert!(!own.follows(), "somebody else is here now");
        own.end();
        assert_eq!(place.kept(TOKEN), Some(jan.clone()), "and their session is not taken from them");
        own.moves();
        assert_eq!(own.token(), Some(jan.as_str()));
    }
}
