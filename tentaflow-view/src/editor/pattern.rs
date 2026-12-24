// =============================================================================
// File: tentaflow-view/src/editor/pattern.rs
// Purpose: Finds a pattern (a regular expression) in one line: letters, sets,
//          groups, `|`, repeats. Counts its steps, so no pattern can hang.
// =============================================================================

/// A pattern that needs more steps on a line does not fit it.
const STEPS: usize = 200_000;
/// A group is not repeated more often: every turn stands on the ones before it.
const TURNS: usize = 300;

enum Part {
    Letter(char),
    Any,
    Set { not: bool, all: Vec<(char, char)> },
    Begin,
    End,
    /// `\b`, or `\B` when it is false.
    Edge(bool),
    Group { nth: Option<usize>, ways: Vec<Vec<Piece>> },
}

struct Piece {
    part: Part,
    least: usize,
    most: usize,
    lazy: bool,
}

pub struct Pattern {
    ways: Vec<Vec<Piece>>,
    groups: usize,
    /// Big and small letters are the same.
    loose: bool,
}

/// Where the whole fits, then where its groups do.
pub type Fit = Vec<Option<(usize, usize)>>;

struct Reader {
    says: Vec<char>,
    at: usize,
    groups: usize,
}

impl Reader {
    fn next(&mut self) -> Option<char> {
        self.at += 1;
        self.says.get(self.at - 1).copied()
    }

    fn sees(&mut self, letter: char) -> bool {
        let yes = self.says.get(self.at) == Some(&letter);
        self.at += usize::from(yes);
        yes
    }

    fn ways(&mut self) -> Option<Vec<Vec<Piece>>> {
        let mut ways = vec![Vec::new()];
        while let Some(letter) = self.says.get(self.at).copied() {
            match letter {
                ')' => break,
                '|' => {
                    self.at += 1;
                    ways.push(Vec::new());
                }
                _ => {
                    let part = self.part()?;
                    let (least, most) = self.repeats(&part)?;
                    let lazy = (least, most) != (1, 1) && self.sees('?');
                    ways.last_mut()?.push(Piece { part, least, most, lazy });
                }
            }
        }
        Some(ways)
    }

    fn repeats(&mut self, part: &Part) -> Option<(usize, usize)> {
        let range = match self.says.get(self.at) {
            Some('*') => (0, usize::MAX),
            Some('+') => (1, usize::MAX),
            Some('?') => (0, 1),
            Some('{') => {
                let end = self.says[self.at..].iter().position(|own| *own == '}')?;
                let says: String = self.says[self.at + 1..self.at + end].iter().collect();
                self.at += end;
                match says.split_once(',') {
                    None => (says.parse().ok()?, says.parse().ok()?),
                    Some((least, "")) => (least.parse().ok()?, usize::MAX),
                    Some((least, most)) => (least.parse().ok()?, most.parse().ok()?),
                }
            }
            _ => return Some((1, 1)),
        };
        self.at += 1;
        (range.0 <= range.1 && !matches!(part, Part::Begin | Part::End | Part::Edge(_))).then_some(range)
    }

    fn part(&mut self) -> Option<Part> {
        Some(match self.next()? {
            '.' => Part::Any,
            '^' => Part::Begin,
            '$' => Part::End,
            '(' => {
                let nth = if self.sees('?') {
                    self.sees(':').then_some(None)?
                } else {
                    self.groups += 1;
                    Some(self.groups)
                };
                let ways = self.ways()?;
                self.sees(')').then_some(Part::Group { nth, ways })?
            }
            '[' => {
                let not = self.sees('^');
                let mut all = Vec::new();
                while !self.sees(']') {
                    let from = self.next()?;
                    if from == '\\' {
                        let own = self.next()?;
                        match class(own) {
                            Some((false, own)) => all.extend(own),
                            Some(_) => return None,
                            None => all.push((plain(own), plain(own))),
                        }
                    } else if self.says.get(self.at) == Some(&'-') && self.says.get(self.at + 1).is_some_and(|own| *own != ']') {
                        self.at += 1;
                        let to = self.next()?;
                        all.push((from <= to).then_some((from, to))?);
                    } else {
                        all.push((from, from));
                    }
                }
                Part::Set { not, all }
            }
            '\\' => match self.next()? {
                'b' => Part::Edge(true),
                'B' => Part::Edge(false),
                own => match class(own) {
                    Some((not, all)) => Part::Set { not, all },
                    // A letter with a meaning nobody here knows.
                    None if own.is_ascii_digit() || (own.is_ascii_alphabetic() && !matches!(own, 't')) => return None,
                    None => Part::Letter(plain(own)),
                },
            },
            '*' | '+' | '?' | '{' => return None,
            own => Part::Letter(own),
        })
    }
}

fn plain(letter: char) -> char {
    if letter == 't' { '\t' } else { letter }
}

fn class(letter: char) -> Option<(bool, Vec<(char, char)>)> {
    let all = match letter.to_ascii_lowercase() {
        'd' => vec![('0', '9')],
        's' => vec![(' ', ' '), ('\t', '\r'), ('\u{a0}', '\u{a0}')],
        // Letters of all languages; what is a word is asked of the letter itself.
        'w' => vec![('0', '9'), ('A', 'Z'), ('_', '_'), ('a', 'z'), ('\u{aa}', '\u{2af}'), ('\u{370}', '\u{1fff}'), ('\u{3040}', '\u{d7ff}')],
        _ => return None,
    };
    Some((letter.is_ascii_uppercase(), all))
}

struct Walk<'a> {
    text: &'a [char],
    loose: bool,
    steps: usize,
    groups: Fit,
}

type Then<'t> = &'t mut dyn FnMut(&mut Walk, usize) -> bool;

fn is_word(letter: Option<&char>) -> bool {
    letter.is_some_and(|own| own.is_alphanumeric() || *own == '_')
}

impl Walk<'_> {
    fn fits(&self, part: &Part, at: usize) -> Option<usize> {
        let before = at.checked_sub(1).and_then(|nth| self.text.get(nth));
        let own = self.text.get(at);
        let other = |letter: char| if letter.is_lowercase() { letter.to_uppercase().next() } else { letter.to_lowercase().next() }.unwrap_or(letter);
        match part {
            Part::Begin => (at == 0).then_some(at),
            Part::End => (at == self.text.len()).then_some(at),
            Part::Edge(is) => ((is_word(before) != is_word(own)) == *is).then_some(at),
            Part::Any => own.map(|_| at + 1),
            Part::Letter(letter) => own.filter(|own| *own == letter || self.loose && other(**own) == *letter).map(|_| at + 1),
            Part::Set { not, all } => {
                let has = |letter: char| all.iter().any(|(from, to)| (*from..=*to).contains(&letter));
                own.filter(|own| (has(**own) || self.loose && has(other(**own))) != *not).map(|_| at + 1)
            }
            Part::Group { .. } => None,
        }
    }

    fn row(&mut self, pieces: &[Piece], at: usize, then: Then) -> bool {
        match pieces.split_first() {
            None => then(self, at),
            Some((first, rest)) if matches!(first.part, Part::Group { .. }) => self.many(first, 0, at, &mut |walk, at| walk.row(rest, at, then)),
            Some((first, rest)) => self.letters(first, at, &mut |walk, at| walk.row(rest, at, then)),
        }
    }

    /// One letter many times: all of them first, then one less and one less.
    fn letters(&mut self, piece: &Piece, at: usize, then: Then) -> bool {
        let one = !matches!(piece.part, Part::Begin | Part::End | Part::Edge(_));
        let most = if piece.lazy || piece.least == piece.most { piece.least } else { piece.most };
        let mut many = 0;
        while many < most && self.fits(&piece.part, if one { at + many } else { at }).is_some() {
            many += 1;
        }
        self.steps += many + 1;
        if many < piece.least || self.steps > STEPS {
            return false;
        }
        if !one {
            return then(self, at);
        }
        if !piece.lazy {
            return (piece.least..=many).rev().any(|many| then(self, at + many));
        }
        loop {
            if then(self, at + many) {
                return true;
            }
            self.steps += 1;
            if many == piece.most || self.steps > STEPS || self.fits(&piece.part, at + many).is_none() {
                return false;
            }
            many += 1;
        }
    }

    fn many(&mut self, piece: &Piece, had: usize, at: usize, then: Then) -> bool {
        self.steps += 1;
        if self.steps > STEPS {
            return false;
        }
        let enough = had >= piece.least;
        if enough && piece.lazy && then(self, at) {
            return true;
        }
        if had < piece.most.min(TURNS)
            && self.once(&piece.part, at, &mut |walk, next| {
                // A turn that took nothing would go on for ever.
                (next > at || had < piece.least) && walk.many(piece, had + 1, next, then)
            })
        {
            return true;
        }
        enough && !piece.lazy && then(self, at)
    }

    fn once(&mut self, part: &Part, at: usize, then: Then) -> bool {
        let Part::Group { nth, ways } = part else {
            return self.fits(part, at).is_some_and(|next| then(self, next));
        };
        ways.iter().any(|way| {
            self.row(way, at, &mut |walk, end| {
                let had = nth.map(|nth| walk.groups[nth].replace((at, end)));
                if then(walk, end) {
                    return true;
                }
                if let (Some(nth), Some(had)) = (*nth, had) {
                    walk.groups[nth] = had;
                }
                false
            })
        })
    }
}

impl Pattern {
    /// `None` when it is not a pattern.
    pub fn new(says: &str, loose: bool) -> Option<Pattern> {
        let mut reader = Reader { says: says.chars().collect(), at: 0, groups: 0 };
        let ways = reader.ways()?;
        (reader.at == reader.says.len() && !says.is_empty()).then_some(Pattern { ways, groups: reader.groups, loose })
    }

    /// The first place from here on where it fits.
    pub fn find(&self, line: &[char], from: usize) -> Option<Fit> {
        (from..=line.len()).find_map(|at| {
            let mut walk = Walk { text: line, loose: self.loose, steps: 0, groups: vec![None; self.groups + 1] };
            let fits = self.ways.iter().any(|way| {
                walk.row(way, at, &mut |walk, end| {
                    walk.groups[0] = Some((at, end));
                    true
                })
            });
            fits.then_some(walk.groups)
        })
    }
}

/// `$1` is the first group, `$0` all of it, `$$` a dollar.
pub fn fill(with: &str, fit: &Fit, line: &[char]) -> String {
    let mut out = String::new();
    let mut letters = with.chars().peekable();
    while let Some(letter) = letters.next() {
        match (letter, letters.peek().copied()) {
            ('$', Some('$')) => {
                letters.next();
                out.push('$');
            }
            ('$', Some(nth)) if nth.is_ascii_digit() => {
                letters.next();
                if let Some((from, to)) = fit.get(nth as usize - '0' as usize).copied().flatten() {
                    out.extend(&line[from..to]);
                }
            }
            ('\\', Some(next @ ('n' | 't'))) => {
                letters.next();
                out.push(if next == 'n' { '\n' } else { '\t' });
            }
            _ => out.push(letter),
        }
    }
    out
}
