// =============================================================================
// File: tentaflow-view/src/writer/text.rs
// Purpose: One line of what is written: letters in pieces of one look. Places in
//          it are counted in letters (`char`), never in bytes.
// =============================================================================

use crate::node::Str;

/// Looks of a piece, any number of them at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look(u8);

impl Look {
    pub const STRONG: Look = Look(1);
    pub const SOFT: Look = Look(2);
    pub const UNDER: Look = Look(4);
    pub const GONE: Look = Look(8);
    pub const CODE: Look = Look(16);
    /// Marked with a pen.
    pub const LIT: Look = Look(32);

    pub fn has(self, other: Look) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn with(self, other: Look, on: bool) -> Look {
        Look(if on { self.0 | other.0 } else { self.0 & !other.0 })
    }

    pub fn is_plain(self) -> bool {
        self.0 == 0
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Piece {
    pub text: String,
    pub look: Look,
    pub link: Option<Str>,
}

/// Never holds an empty piece, nor two pieces of one look beside each other.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Text(Vec<Piece>);

fn bytes(text: &str, letters: usize) -> usize {
    text.char_indices().nth(letters).map_or(text.len(), |(at, _)| at)
}

impl Text {
    pub fn plain(says: &str) -> Text {
        Text::looking(says, Look::default(), None)
    }

    pub fn looking(says: &str, look: Look, link: Option<Str>) -> Text {
        let mut text = Text::default();
        text.push(Piece { text: says.to_owned(), look, link });
        text
    }

    pub fn pieces(&self) -> &[Piece] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.iter().map(|piece| piece.text.chars().count()).sum()
    }

    /// The letters alone.
    pub fn says(&self) -> String {
        self.0.iter().map(|piece| piece.text.as_str()).collect()
    }

    pub fn push(&mut self, piece: Piece) {
        match self.0.last_mut() {
            _ if piece.text.is_empty() => {}
            Some(last) if last.look == piece.look && last.link == piece.link => last.text.push_str(&piece.text),
            _ => self.0.push(piece),
        }
    }

    pub fn join(&mut self, other: Text) {
        other.0.into_iter().for_each(|piece| self.push(piece));
    }

    pub fn part(&self, from: usize, to: usize) -> Text {
        let mut part = Text::default();
        let mut begin = 0;
        for piece in &self.0 {
            let end = begin + piece.text.chars().count();
            let (a, b) = (from.max(begin), to.min(end));
            if a < b {
                let text = piece.text[bytes(&piece.text, a - begin)..bytes(&piece.text, b - begin)].to_owned();
                part.push(Piece { text, ..piece.clone() });
            }
            begin = end;
        }
        part
    }

    /// Puts `with` in the place of the letters between.
    pub fn splice(&mut self, from: usize, to: usize, with: Text) {
        let mut text = self.part(0, from);
        text.join(with);
        text.join(self.part(to.max(from), usize::MAX));
        *self = text;
    }

    /// The piece the letter belongs to.
    fn piece_at(&self, letter: usize) -> Option<&Piece> {
        let mut end = 0;
        self.0.iter().find(|piece| {
            end += piece.text.chars().count();
            letter < end
        })
    }

    /// How something typed here looks: like the letter before. A link goes on only
    /// between two letters of it, so there is a way out at its end.
    pub fn look_for(&self, at: usize) -> (Look, Option<Str>) {
        let before = at.checked_sub(1).and_then(|before| self.piece_at(before));
        let after = self.piece_at(at);
        let link = before.and_then(|own| own.link.clone()).filter(|link| after.is_some_and(|own| own.link.as_ref() == Some(link)));
        (before.or(after).map_or(Look::default(), |own| own.look), link)
    }

    /// The link the place is in or beside, with its beginning and end.
    pub fn link_at(&self, at: usize) -> Option<(Str, usize, usize)> {
        let mut begin = 0;
        let mut found: Option<(Str, usize, usize)> = None;
        for piece in &self.0 {
            let end = begin + piece.text.chars().count();
            match (&piece.link, &mut found) {
                (Some(link), Some(own)) if own.0 == *link && own.2 == begin => own.2 = end,
                (_, Some(own)) if (own.1..=own.2).contains(&at) => return found,
                (Some(link), _) => found = Some((link.clone(), begin, end)),
                _ => {}
            }
            begin = end;
        }
        found.filter(|own| (own.1..=own.2).contains(&at))
    }

    /// Every letter between has the look.
    pub fn every(&self, from: usize, to: usize, look: Look) -> bool {
        self.part(from, to).0.iter().all(|piece| piece.look.has(look))
    }

    pub fn paint(&mut self, from: usize, to: usize, change: impl Fn(&mut Piece)) {
        let mut part = self.part(from, to);
        part.0.iter_mut().for_each(change);
        self.splice(from, to, part);
    }
}
