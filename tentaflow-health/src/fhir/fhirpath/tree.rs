// ===== File: fhir/fhirpath/tree.rs - an expression as a tree, read once =====

use regex::Regex;

use crate::fhir::definitions::plain_spaces;

use super::words::{words_of, Word};
use super::Unread;

/// Expressions of the standard nest a few levels; a deeper one is a mistake or a trap.
const DEEPEST: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Operator {
    Implies,
    Or,
    Xor,
    And,
    In,
    Contains,
    Equal,
    Different,
    Alike,
    NotAlike,
    Less,
    More,
    LessOrEqual,
    MoreOrEqual,
    Together,
    Plus,
    Minus,
    Joined,
    Times,
    By,
    WholeBy,
    Rest,
}

impl Operator {
    /// How tightly it binds; `is` and `as` stand between `|` and `+`.
    fn strength(self) -> u8 {
        match self {
            Self::Implies => 1,
            Self::Or | Self::Xor => 2,
            Self::And => 3,
            Self::In | Self::Contains => 4,
            Self::Equal | Self::Different | Self::Alike | Self::NotAlike => 5,
            Self::Less | Self::More | Self::LessOrEqual | Self::MoreOrEqual => 6,
            Self::Together => 7,
            Self::Plus | Self::Minus | Self::Joined => 9,
            Self::Times | Self::By | Self::WholeBy | Self::Rest => 10,
        }
    }

    fn of(word: &Word) -> Option<Self> {
        Some(match word {
            Word::Name(name) => match name.as_str() {
                "implies" => Self::Implies,
                "or" => Self::Or,
                "xor" => Self::Xor,
                "and" => Self::And,
                "in" => Self::In,
                "contains" => Self::Contains,
                "div" => Self::WholeBy,
                "mod" => Self::Rest,
                _ => return None,
            },
            Word::Sign(sign) => match *sign {
                "=" => Self::Equal,
                "!=" => Self::Different,
                "~" => Self::Alike,
                "!~" => Self::NotAlike,
                "<" => Self::Less,
                ">" => Self::More,
                "<=" => Self::LessOrEqual,
                ">=" => Self::MoreOrEqual,
                "|" => Self::Together,
                "+" => Self::Plus,
                "-" => Self::Minus,
                "&" => Self::Joined,
                "*" => Self::Times,
                "/" => Self::By,
                _ => return None,
            },
            _ => return None,
        })
    }
}

const TYPE_TEST: u8 = 8;
const SIGNED: u8 = 11;

macro_rules! functions {
    ($($name:literal => $function:ident $least:literal..=$most:literal,)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(super) enum Function { $($function,)* }

        impl Function {
            /// The function and how many arguments it takes.
            fn named(name: &str) -> Option<(Self, std::ops::RangeInclusive<usize>)> {
                Some(match name {
                    $($name => (Self::$function, $least..=$most),)*
                    _ => return None,
                })
            }
        }
    };
}

functions! {
    "empty" => Empty 0..=0,
    "exists" => Exists 0..=1,
    "not" => Not 0..=0,
    "all" => All 1..=1,
    "allTrue" => AllTrue 0..=0,
    "anyTrue" => AnyTrue 0..=0,
    "count" => Count 0..=0,
    "where" => Where 1..=1,
    "select" => Select 1..=1,
    "repeat" => Repeat 1..=1,
    "distinct" => Distinct 0..=0,
    "isDistinct" => IsDistinct 0..=0,
    "first" => First 0..=0,
    "last" => Last 0..=0,
    "tail" => Tail 0..=0,
    "single" => Single 0..=0,
    "skip" => Skip 1..=1,
    "take" => Take 1..=1,
    "union" => Union 1..=1,
    "combine" => Combine 1..=1,
    "intersect" => Intersect 1..=1,
    "exclude" => Exclude 1..=1,
    "subsetOf" => SubsetOf 1..=1,
    "supersetOf" => SupersetOf 1..=1,
    "children" => Children 0..=0,
    "descendants" => Descendants 0..=0,
    "extension" => Extension 1..=1,
    "hasValue" => HasValue 0..=0,
    "getValue" => GetValue 0..=0,
    "resolve" => Resolve 0..=0,
    "iif" => Iif 2..=3,
    "trace" => Trace 1..=2,
    "toString" => ToText 0..=0,
    "toInteger" => ToInteger 0..=0,
    "startsWith" => StartsWith 1..=1,
    "endsWith" => EndsWith 1..=1,
    "contains" => HasText 1..=1,
    "indexOf" => IndexOf 1..=1,
    "substring" => Substring 1..=2,
    "length" => Length 0..=0,
    "upper" => Upper 0..=0,
    "lower" => Lower 0..=0,
    "replace" => Replace 2..=2,
    "matches" => Matches 1..=1,
    "replaceMatches" => ReplaceMatches 2..=2,
    "htmlChecks" => HtmlChecks 0..=0,
}

#[derive(Debug, Clone)]
pub(super) enum Tree {
    Nothing,
    Bool(bool),
    Integer(i64),
    Decimal(String),
    Text(String),
    Moment(String),
    /// A pattern given as a text, made ready while the expression is read.
    Pattern(Regex),
    This,
    Index,
    Resource,
    RootResource,
    Context,
    Member(Option<Box<Tree>>, String),
    At(Box<Tree>, Box<Tree>),
    Call(Option<Box<Tree>>, Function, Vec<Tree>),
    Is(Box<Tree>, String),
    /// `as` and `ofType`.
    As(Box<Tree>, String),
    Two(Operator, Box<Tree>, Box<Tree>),
    Negative(Box<Tree>),
}

struct Words {
    words: Vec<Word>,
    at: usize,
    depth: usize,
}

pub(super) fn read(text: &str) -> Result<Tree, Unread> {
    let mut words = Words {
        words: words_of(text)?,
        at: 0,
        depth: 0,
    };
    let tree = words.expression(0)?;
    match words.next() {
        None => Ok(tree),
        Some(_) => Err(Unread::Expression),
    }
}

impl Words {
    fn peek(&self) -> Option<&Word> {
        self.words.get(self.at)
    }

    fn next(&mut self) -> Option<Word> {
        let word = self.words.get(self.at).cloned();
        self.at += 1;
        word
    }

    fn takes(&mut self, sign: &str) -> bool {
        let is_it = matches!(self.peek(), Some(Word::Sign(next)) if *next == sign);
        self.at += usize::from(is_it);
        is_it
    }

    fn wants(&mut self, sign: &str) -> Result<(), Unread> {
        self.takes(sign).then_some(()).ok_or(Unread::Expression)
    }

    fn expression(&mut self, weakest: u8) -> Result<Tree, Unread> {
        self.depth += 1;
        if self.depth > DEEPEST {
            return Err(Unread::Expression);
        }
        let mut left = self.signed()?;
        while let Some(word) = self.peek() {
            let is_type_test = matches!(word, Word::Name(name) if name == "is" || name == "as");
            if is_type_test && TYPE_TEST >= weakest {
                let is_as = matches!(self.next(), Some(Word::Name(name)) if name == "as");
                let kind = self.type_name()?;
                left = if is_as {
                    Tree::As(Box::new(left), kind)
                } else {
                    Tree::Is(Box::new(left), kind)
                };
                continue;
            }
            let Some(operator) = Operator::of(word) else {
                break;
            };
            if operator.strength() < weakest {
                break;
            }
            self.at += 1;
            let right = self.expression(operator.strength() + 1)?;
            left = Tree::Two(operator, Box::new(left), Box::new(right));
        }
        self.depth -= 1;
        Ok(left)
    }

    fn signed(&mut self) -> Result<Tree, Unread> {
        if self.takes("-") {
            return Ok(Tree::Negative(Box::new(self.expression(SIGNED)?)));
        }
        self.takes("+");
        let mut tree = self.term()?;
        loop {
            if self.takes(".") {
                tree = self.member(Some(Box::new(tree)))?;
            } else if self.takes("[") {
                let index = self.expression(0)?;
                self.wants("]")?;
                tree = Tree::At(Box::new(tree), Box::new(index));
            } else {
                return Ok(tree);
            }
        }
    }

    fn term(&mut self) -> Result<Tree, Unread> {
        if self.takes("(") {
            let inside = self.expression(0)?;
            self.wants(")")?;
            return Ok(inside);
        }
        if self.takes("{") {
            self.wants("}")?;
            return Ok(Tree::Nothing);
        }
        let word = self.peek().ok_or(Unread::Expression)?.clone();
        let tree = match word {
            Word::Name(name) if name == "true" || name == "false" => Tree::Bool(name == "true"),
            Word::Text(text) => Tree::Text(text),
            Word::Moment(moment) => Tree::Moment(moment),
            Word::Number(number) if number.contains('.') => Tree::Decimal(number),
            Word::Number(number) => Tree::Integer(number.parse().map_err(|_| Unread::Expression)?),
            Word::Own(name) => match name.as_str() {
                "this" => Tree::This,
                "index" => Tree::Index,
                _ => return Err(Unread::Unknown(format!("${name}"))),
            },
            Word::Variable(name) => match name.as_str() {
                "resource" => Tree::Resource,
                "rootResource" => Tree::RootResource,
                "context" => Tree::Context,
                "ucum" => Tree::Text("http://unitsofmeasure.org".to_owned()),
                "sct" => Tree::Text("http://snomed.info/sct".to_owned()),
                "loinc" => Tree::Text("http://loinc.org".to_owned()),
                _ => return Err(Unread::Unknown(format!("%{name}"))),
            },
            Word::Name(_) | Word::Quoted(_) => return self.member(None),
            Word::Sign(_) => return Err(Unread::Expression),
        };
        self.at += 1;
        Ok(tree)
    }

    /// A name after a dot or at the beginning: a value inside, or a function.
    fn member(&mut self, of: Option<Box<Tree>>) -> Result<Tree, Unread> {
        let name = match self.next() {
            Some(Word::Quoted(name)) => return Ok(Tree::Member(of, name)),
            Some(Word::Name(name)) => name,
            _ => return Err(Unread::Expression),
        };
        if !self.takes("(") {
            return Ok(Tree::Member(of, name));
        }
        if matches!(name.as_str(), "is" | "as" | "ofType") {
            let kind = self.type_name()?;
            self.wants(")")?;
            let of = of.unwrap_or(Box::new(Tree::This));
            return Ok(if name == "is" {
                Tree::Is(of, kind)
            } else {
                Tree::As(of, kind)
            });
        }
        let mut arguments = Vec::new();
        if !self.takes(")") {
            loop {
                arguments.push(self.expression(0)?);
                if self.takes(")") {
                    break;
                }
                self.wants(",")?;
            }
        }
        let (function, takes) =
            Function::named(&name).ok_or(Unread::Unknown(format!("{name}()")))?;
        if !takes.contains(&arguments.len()) {
            return Err(Unread::Expression);
        }
        if matches!(function, Function::Matches | Function::ReplaceMatches) {
            let whole = function == Function::Matches;
            arguments[0] = pattern(&arguments[0], whole)?;
        }
        Ok(Tree::Call(of, function, arguments))
    }

    fn type_name(&mut self) -> Result<String, Unread> {
        let mut name = None;
        while name.is_none() || self.takes(".") {
            name = match self.next() {
                Some(Word::Name(part) | Word::Quoted(part)) => Some(part),
                _ => return Err(Unread::Expression),
            };
        }
        name.ok_or(Unread::Expression)
    }
}

/// The rules of the standard give patterns meant for the whole text and leave out the
/// signs that would say so.
fn pattern(tree: &Tree, whole: bool) -> Result<Tree, Unread> {
    let Tree::Text(text) = tree else {
        return Err(Unread::Unknown(
            "matches() of a computed pattern".to_owned(),
        ));
    };
    let text = plain_spaces(text);
    let text = if whole {
        format!("^(?s:{text})$")
    } else {
        text
    };
    let read =
        Regex::new(&text).map_err(|_| Unread::Unknown("the pattern of matches()".to_owned()))?;
    Ok(Tree::Pattern(read))
}
