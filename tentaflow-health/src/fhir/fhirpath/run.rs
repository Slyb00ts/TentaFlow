// ===== File: fhir/fhirpath/run.rs - counts an expression over a resource =====

use std::borrow::Cow;
use std::cmp::Ordering;

use super::tree::{Function, Operator, Tree};
use super::{NoAnswer, Scope};
use crate::fhir::definitions::Definitions;
use crate::fhir::narrative;
use crate::fhir::node::Node;
use crate::fhir::primitive::{compare_moments, compare_numbers};
use crate::fhir::references;

/// One value of a result. An element stays an element until an operator needs its value.
#[derive(Debug, Clone)]
pub enum Item<'a> {
    Node(&'a Node),
    Bool(bool),
    Integer(i64),
    Decimal(Cow<'a, str>),
    Moment(Cow<'a, str>),
    Text(Cow<'a, str>),
}

type Items<'a> = Vec<Item<'a>>;
type Answer<T> = Result<T, NoAnswer>;

impl<'a> Item<'a> {
    /// The value of a primitive element, by its type.
    fn plain(&self) -> Self {
        let Self::Node(node) = self else {
            return self.clone();
        };
        let Some(value) = node.value() else {
            return self.clone();
        };
        match node.kind() {
            "boolean" => Self::Bool(value == "true"),
            "integer" | "positiveInt" | "unsignedInt" => match value.parse() {
                Ok(number) => Self::Integer(number),
                Err(_) => Self::Text(value.into()),
            },
            "decimal" => Self::Decimal(value.into()),
            "date" | "dateTime" | "instant" | "time" => Self::Moment(value.into()),
            _ => Self::Text(value.into()),
        }
    }

    fn number(&self) -> Option<Cow<'a, str>> {
        match self {
            Self::Integer(number) => Some(number.to_string().into()),
            Self::Decimal(number) => Some(number.clone()),
            _ => None,
        }
    }

    /// The value as a text; nothing for an element made of others.
    pub fn text(&self) -> Option<Cow<'a, str>> {
        match self.plain() {
            Self::Node(_) => None,
            Self::Bool(value) => Some(if value { "true" } else { "false" }.into()),
            Self::Integer(number) => Some(number.to_string().into()),
            Self::Decimal(text) | Self::Moment(text) | Self::Text(text) => Some(text),
        }
    }
}

pub(crate) struct Run<'s, 'a> {
    scope: &'s Scope<'s, 'a>,
    /// What the whole expression is about.
    context: &'a Node,
    this: Item<'a>,
    index: usize,
}

impl<'s, 'a> Run<'s, 'a> {
    pub fn new(focus: &'a Node, scope: &'s Scope<'s, 'a>) -> Self {
        Self {
            scope,
            context: focus,
            this: Item::Node(focus),
            index: 0,
        }
    }

    fn step(&self, count: usize) -> Answer<()> {
        let left = self.scope.steps.get().checked_sub(count as u64 + 1);
        self.scope.steps.set(left.unwrap_or(0));
        left.map(|_| ()).ok_or(NoAnswer::TooLong)
    }

    /// Counts a part for one element of a list.
    fn about<T>(
        &mut self,
        item: &Item<'a>,
        index: usize,
        count: impl FnOnce(&mut Self) -> Answer<T>,
    ) -> Answer<T> {
        let this = std::mem::replace(&mut self.this, item.clone());
        let before = std::mem::replace(&mut self.index, index);
        let result = count(self);
        self.this = this;
        self.index = before;
        result
    }

    pub fn all(&mut self, tree: &Tree) -> Answer<Items<'a>> {
        self.step(0)?;
        let one = |item| Ok(vec![item]);
        match tree {
            Tree::Nothing => Ok(Vec::new()),
            Tree::Bool(value) => one(Item::Bool(*value)),
            Tree::Integer(number) => one(Item::Integer(*number)),
            Tree::Decimal(number) => one(Item::Decimal(number.clone().into())),
            Tree::Text(text) => one(Item::Text(text.clone().into())),
            Tree::Moment(moment) => one(Item::Moment(moment.clone().into())),
            Tree::Pattern(_) => Err(NoAnswer::WrongValues),
            Tree::This => one(self.this.clone()),
            Tree::Index => one(Item::Integer(self.index as i64)),
            Tree::Resource => one(Item::Node(self.scope.resource)),
            Tree::RootResource => one(Item::Node(self.scope.root)),
            Tree::Context => one(Item::Node(self.context)),
            Tree::Member(of, name) => {
                let is_first = of.is_none();
                let of = self.focus(of.as_deref())?;
                self.member(&of, name, is_first)
            }
            Tree::At(of, index) => {
                let of = self.all(of)?;
                let index = match self.single(index)? {
                    Some(Item::Integer(index)) => usize::try_from(index).ok(),
                    _ => None,
                };
                Ok(index
                    .and_then(|at| of.into_iter().nth(at))
                    .into_iter()
                    .collect())
            }
            Tree::Call(of, function, arguments) => {
                let of = self.focus(of.as_deref())?;
                self.step(of.len())?;
                self.call(of, *function, arguments)
            }
            Tree::Is(of, kind) => {
                let of = self.all(of)?;
                match of.as_slice() {
                    // `x is decimal implies ...` has to hold where there is no x.
                    [] => one(Item::Bool(false)),
                    [item] => one(Item::Bool(is_of(item, kind))),
                    _ => Err(NoAnswer::WrongValues),
                }
            }
            Tree::As(of, kind) => {
                let mut of = self.all(of)?;
                of.retain(|item| is_of(item, kind));
                Ok(of)
            }
            Tree::Two(operator, left, right) => self.two(*operator, left, right),
            Tree::Negative(of) => match self.single(of)? {
                None => Ok(Vec::new()),
                Some(Item::Integer(number)) => one(Item::Integer(-number)),
                Some(Item::Decimal(number)) => one(Item::Decimal(match number.strip_prefix('-') {
                    Some(plain) => plain.to_owned().into(),
                    None => format!("-{number}").into(),
                })),
                Some(_) => Err(NoAnswer::WrongValues),
            },
        }
    }

    fn focus(&mut self, of: Option<&Tree>) -> Answer<Items<'a>> {
        match of {
            Some(of) => self.all(of),
            None => Ok(vec![self.this.clone()]),
        }
    }

    fn single(&mut self, tree: &Tree) -> Answer<Option<Item<'a>>> {
        let all = self.all(tree)?;
        match all.as_slice() {
            [] => Ok(None),
            [item] => Ok(Some(item.plain())),
            _ => Err(NoAnswer::WrongValues),
        }
    }

    /// The truth of a condition; one value that is not a yes or a no counts as a yes.
    pub fn truth(&mut self, tree: &Tree) -> Answer<Option<bool>> {
        let all = self.all(tree)?;
        match all.as_slice() {
            [] => Ok(None),
            [item] => Ok(Some(!matches!(item.plain(), Item::Bool(false)))),
            _ => Err(NoAnswer::WrongValues),
        }
    }

    fn member(&self, of: &[Item<'a>], name: &str, is_first: bool) -> Answer<Items<'a>> {
        let mut found = Vec::new();
        for item in of {
            let Item::Node(node) = item else {
                continue;
            };
            self.step(node.children().len())?;
            if is_first && node.is_a_resource() && node.child(name).is_none() {
                // `Patient.name` begins with the resource itself.
                if Definitions::r4().is_a(node.kind(), name) {
                    found.push(item.clone());
                    continue;
                }
            }
            found.extend(node.all(name).map(Item::Node));
        }
        Ok(found)
    }

    fn call(&mut self, of: Items<'a>, function: Function, arguments: &[Tree]) -> Answer<Items<'a>> {
        let one = |item| Ok(vec![item]);
        let yes = |answer| Ok(vec![Item::Bool(answer)]);
        match function {
            Function::Empty => yes(of.is_empty()),
            Function::Exists => match arguments.first() {
                None => yes(!of.is_empty()),
                Some(condition) => yes(!self.those(of, condition)?.is_empty()),
            },
            Function::Not => match of.as_slice() {
                [] => Ok(Vec::new()),
                [item] => yes(matches!(item.plain(), Item::Bool(false))),
                _ => Err(NoAnswer::WrongValues),
            },
            Function::All => {
                let count = of.len();
                yes(self.those(of, &arguments[0])?.len() == count)
            }
            Function::AllTrue => yes(of.iter().all(|i| matches!(i.plain(), Item::Bool(true)))),
            Function::AnyTrue => yes(of.iter().any(|i| matches!(i.plain(), Item::Bool(true)))),
            Function::Count => one(Item::Integer(of.len() as i64)),
            Function::Where => self.those(of, &arguments[0]),
            Function::Select => {
                let mut found = Vec::new();
                for (index, item) in of.iter().enumerate() {
                    found.extend(self.about(item, index, |run| run.all(&arguments[0]))?);
                }
                Ok(found)
            }
            Function::Repeat => {
                let (mut found, mut next) = (Vec::new(), of);
                while !next.is_empty() {
                    let mut more = Vec::new();
                    for (index, item) in next.iter().enumerate() {
                        more.extend(self.about(item, index, |run| run.all(&arguments[0]))?);
                    }
                    next = self.without(more, &found)?;
                    found.extend(next.iter().cloned());
                }
                Ok(found)
            }
            Function::Distinct => self.distinct(of),
            Function::IsDistinct => {
                let count = of.len();
                yes(self.distinct(of)?.len() == count)
            }
            Function::First => Ok(of.into_iter().take(1).collect()),
            Function::Last => Ok(of.into_iter().next_back().into_iter().collect()),
            Function::Tail => Ok(of.into_iter().skip(1).collect()),
            Function::Single if of.len() > 1 => Err(NoAnswer::WrongValues),
            Function::Single => Ok(of),
            Function::Skip | Function::Take => {
                let count = match self.single(&arguments[0])? {
                    Some(Item::Integer(count)) => usize::try_from(count).unwrap_or(0),
                    _ => return Err(NoAnswer::WrongValues),
                };
                Ok(if function == Function::Skip {
                    of.into_iter().skip(count).collect()
                } else {
                    of.into_iter().take(count).collect()
                })
            }
            Function::Union => {
                let other = self.all(&arguments[0])?;
                self.distinct(of.into_iter().chain(other).collect())
            }
            Function::Combine => {
                let other = self.all(&arguments[0])?;
                Ok(of.into_iter().chain(other).collect())
            }
            Function::Intersect => {
                let other = self.all(&arguments[0])?;
                let mut both = Vec::new();
                for item in of {
                    if self.has(&other, &item)? {
                        both.push(item);
                    }
                }
                self.distinct(both)
            }
            Function::Exclude => {
                let other = self.all(&arguments[0])?;
                self.without(of, &other)
            }
            Function::SubsetOf => {
                let other = self.all(&arguments[0])?;
                yes(self.without(of, &other)?.is_empty())
            }
            Function::SupersetOf => {
                let other = self.all(&arguments[0])?;
                yes(self.without(other, &of)?.is_empty())
            }
            Function::Children => {
                let mut found = Vec::new();
                for item in &of {
                    if let Item::Node(node) = item {
                        self.step(node.children().len())?;
                        found.extend(node.children().iter().map(Item::Node));
                    }
                }
                Ok(found)
            }
            Function::Descendants => {
                let mut found = Vec::new();
                for item in &of {
                    if let Item::Node(node) = item {
                        self.descend(node, &mut found)?;
                    }
                }
                Ok(found)
            }
            Function::Extension => {
                let url = self.needed_text(&arguments[0])?;
                let mut found = Vec::new();
                for item in &of {
                    if let Item::Node(node) = item {
                        let is_it = |e: &&'a Node| e.text("url") == Some(&*url);
                        found.extend(node.all("extension").filter(is_it).map(Item::Node));
                    }
                }
                Ok(found)
            }
            Function::HasValue => {
                let has = |item: &Item| !matches!(item, Item::Node(node) if node.value().is_none());
                yes(of.len() == 1 && has(&of[0]))
            }
            Function::GetValue => {
                let mut plain = of.iter().map(Item::plain);
                Ok(plain
                    .next()
                    .filter(|i| !matches!(i, Item::Node(_)))
                    .into_iter()
                    .collect())
            }
            Function::Resolve => {
                let mut found = Vec::new();
                for item in &of {
                    let reference = match item {
                        Item::Node(node) if node.value().is_none() => node.text("reference"),
                        Item::Node(node) => node.value(),
                        _ => None,
                    };
                    let Some(reference) = reference else {
                        continue;
                    };
                    self.step(self.scope.document.children().len())?;
                    let scope = references::Reach {
                        root: self.scope.root,
                        document: self.scope.document,
                    };
                    let there = scope.find(reference).ok_or(NoAnswer::NotInTheDocument)?;
                    found.push(Item::Node(there));
                }
                Ok(found)
            }
            Function::Iif => {
                if of.len() > 1 {
                    return Err(NoAnswer::WrongValues);
                }
                // About nothing, the conditions still have an answer: `empty()` is one.
                let answer = match of.first() {
                    Some(item) => self.about(item, 0, |run| run.truth(&arguments[0]))?,
                    None => Some(matches!(
                        &arguments[0],
                        Tree::Call(None, Function::Empty, _)
                    )),
                };
                let chosen = if answer == Some(true) {
                    arguments.get(1)
                } else {
                    arguments.get(2)
                };
                match (chosen, of.first()) {
                    (None, _) => Ok(Vec::new()),
                    (Some(chosen), Some(item)) => self.about(item, 0, |run| run.all(chosen)),
                    (Some(chosen), None) => self.all(chosen),
                }
            }
            // Tracing is for a debugger; a log would be told about the patient.
            Function::Trace => Ok(of),
            Function::HtmlChecks => {
                let proper =
                    |item: &Item| item.text().is_none_or(|text| narrative::is_proper(&text));
                yes(of.iter().all(proper))
            }
            // The rules count on this: `reference.startsWith('#').not()` holds for a
            // reference that has only a name.
            Function::StartsWith | Function::EndsWith | Function::HasText | Function::Matches
                if of.is_empty() =>
            {
                yes(false)
            }
            _ => match of.as_slice() {
                [] => Ok(Vec::new()),
                [item] => self.of_text(item, function, arguments),
                _ => Err(NoAnswer::WrongValues),
            },
        }
    }

    /// The functions of one text.
    fn of_text(
        &mut self,
        item: &Item<'a>,
        function: Function,
        arguments: &[Tree],
    ) -> Answer<Items<'a>> {
        let text = item.text().ok_or(NoAnswer::WrongValues)?;
        self.step(text.len() / 64)?;
        let one = |item| Ok(vec![item]);
        let number = |found: Option<usize>| Item::Integer(found.map_or(-1, |at| at as i64));
        match function {
            Function::ToText => one(Item::Text(text)),
            Function::ToInteger => {
                let read = match item.plain() {
                    Item::Bool(value) => Some(i64::from(value)),
                    _ => text.strip_prefix('+').unwrap_or(&text).parse().ok(),
                };
                Ok(read.map(Item::Integer).into_iter().collect())
            }
            Function::Length => one(number(Some(text.chars().count()))),
            Function::Upper => one(Item::Text(text.to_uppercase().into())),
            Function::Lower => one(Item::Text(text.to_lowercase().into())),
            Function::Substring => {
                let whole = |item: Option<Item>| match item {
                    Some(Item::Integer(number)) => usize::try_from(number).ok(),
                    _ => None,
                };
                let from = whole(self.single(&arguments[0])?);
                let count = match arguments.get(1) {
                    Some(count) => whole(self.single(count)?),
                    None => Some(usize::MAX),
                };
                let (Some(from), Some(count)) = (from, count) else {
                    return Ok(Vec::new());
                };
                if from >= text.chars().count() {
                    return Ok(Vec::new());
                }
                one(Item::Text(
                    text.chars()
                        .skip(from)
                        .take(count)
                        .collect::<String>()
                        .into(),
                ))
            }
            Function::Matches | Function::ReplaceMatches => {
                let Tree::Pattern(pattern) = &arguments[0] else {
                    return Err(NoAnswer::WrongValues);
                };
                if function == Function::Matches {
                    return one(Item::Bool(pattern.is_match(&text)));
                }
                let with = self.needed_text(&arguments[1])?;
                one(Item::Text(
                    pattern.replace_all(&text, &*with).into_owned().into(),
                ))
            }
            _ => {
                let other = self.needed_text(&arguments[0])?;
                one(match function {
                    Function::StartsWith => Item::Bool(text.starts_with(&*other)),
                    Function::EndsWith => Item::Bool(text.ends_with(&*other)),
                    Function::HasText => Item::Bool(text.contains(&*other)),
                    Function::IndexOf => {
                        number(text.find(&*other).map(|at| text[..at].chars().count()))
                    }
                    Function::Replace => {
                        let with = self.needed_text(&arguments[1])?;
                        Item::Text(text.replace(&*other, &with).into())
                    }
                    _ => return Err(NoAnswer::WrongValues),
                })
            }
        }
    }

    fn needed_text(&mut self, tree: &Tree) -> Answer<Cow<'a, str>> {
        let item = self.single(tree)?;
        item.and_then(|item| item.text())
            .ok_or(NoAnswer::WrongValues)
    }

    fn those(&mut self, of: Items<'a>, condition: &Tree) -> Answer<Items<'a>> {
        let mut found = Vec::new();
        for (index, item) in of.into_iter().enumerate() {
            if self.about(&item, index, |run| run.truth(condition))? == Some(true) {
                found.push(item);
            }
        }
        Ok(found)
    }

    fn descend(&self, node: &'a Node, found: &mut Items<'a>) -> Answer<()> {
        self.step(node.children().len())?;
        for child in node.children() {
            found.push(Item::Node(child));
            self.descend(child, found)?;
        }
        Ok(())
    }

    fn has(&self, all: &[Item<'a>], wanted: &Item<'a>) -> Answer<bool> {
        self.step(all.len())?;
        Ok(all.iter().any(|item| are_equal(item, wanted) == Some(true)))
    }

    fn distinct(&self, of: Items<'a>) -> Answer<Items<'a>> {
        let mut found: Items = Vec::with_capacity(of.len());
        for item in of {
            if !self.has(&found, &item)? {
                found.push(item);
            }
        }
        Ok(found)
    }

    fn without(&self, of: Items<'a>, others: &[Item<'a>]) -> Answer<Items<'a>> {
        let mut left = Vec::new();
        for item in of {
            if !self.has(others, &item)? {
                left.push(item);
            }
        }
        Ok(left)
    }

    fn two(&mut self, operator: Operator, left: &Tree, right: &Tree) -> Answer<Items<'a>> {
        let answer = |answer: Option<bool>| Ok(answer.map(Item::Bool).into_iter().collect());
        match operator {
            Operator::And | Operator::Or | Operator::Implies | Operator::Xor => {
                let left = self.truth(left)?;
                // What is settled by the left side does not ask the right one.
                let settled = match (operator, left) {
                    (Operator::And, Some(false)) => Some(false),
                    (Operator::Or, Some(true)) | (Operator::Implies, Some(false)) => Some(true),
                    _ => None,
                };
                if settled.is_some() {
                    return answer(settled);
                }
                let right = self.truth(right)?;
                answer(match operator {
                    Operator::And => match (left, right) {
                        (_, Some(false)) => Some(false),
                        (Some(true), Some(true)) => Some(true),
                        _ => None,
                    },
                    Operator::Or => match (left, right) {
                        (_, Some(true)) => Some(true),
                        (Some(false), Some(false)) => Some(false),
                        _ => None,
                    },
                    Operator::Implies => match (left, right) {
                        (Some(true), right) => right,
                        (_, Some(true)) => Some(true),
                        _ => None,
                    },
                    _ => left.zip(right).map(|(left, right)| left != right),
                })
            }
            Operator::Together => {
                let left = self.all(left)?;
                let right = self.all(right)?;
                self.distinct(left.into_iter().chain(right).collect())
            }
            Operator::In | Operator::Contains => {
                let (one, all) = match operator {
                    Operator::In => (left, right),
                    _ => (right, left),
                };
                let one = self.all(one)?;
                let all = self.all(all)?;
                match one.as_slice() {
                    [] => Ok(Vec::new()),
                    [one] => answer(Some(self.has(&all, one)?)),
                    _ => Err(NoAnswer::WrongValues),
                }
            }
            Operator::Equal | Operator::Different | Operator::Alike | Operator::NotAlike => {
                let left = self.all(left)?;
                let right = self.all(right)?;
                let is_alike = matches!(operator, Operator::Alike | Operator::NotAlike);
                let same = match (left.is_empty(), right.is_empty()) {
                    (true, true) if is_alike => Some(true),
                    (true, _) | (_, true) if is_alike => Some(false),
                    (true, _) | (_, true) => None,
                    _ if left.len() != right.len() => Some(false),
                    _ if is_alike => {
                        let is_there =
                            |item: &Item<'a>| right.iter().any(|other| are_alike(item, other));
                        Some(left.iter().all(is_there))
                    }
                    _ => left
                        .iter()
                        .zip(&right)
                        .try_fold(true, |so_far, (left, right)| {
                            are_equal(left, right).map(|same| so_far && same)
                        }),
                };
                let is_not = matches!(operator, Operator::Different | Operator::NotAlike);
                answer(same.map(|same| same != is_not))
            }
            Operator::Less | Operator::More | Operator::LessOrEqual | Operator::MoreOrEqual => {
                let (Some(left), Some(right)) = (self.single(left)?, self.single(right)?) else {
                    return Ok(Vec::new());
                };
                let order = compare(&left, &right)?;
                answer(order.map(|order| match operator {
                    Operator::Less => order == Ordering::Less,
                    Operator::More => order == Ordering::Greater,
                    Operator::LessOrEqual => order != Ordering::Greater,
                    _ => order != Ordering::Less,
                }))
            }
            Operator::Joined => {
                let mut text = String::new();
                for side in [left, right] {
                    let side = self.single(side)?;
                    text.push_str(&side.and_then(|item| item.text()).unwrap_or_default());
                }
                Ok(vec![Item::Text(text.into())])
            }
            _ => self.count(operator, left, right),
        }
    }

    fn count(&mut self, operator: Operator, left: &Tree, right: &Tree) -> Answer<Items<'a>> {
        let (Some(left), Some(right)) = (self.single(left)?, self.single(right)?) else {
            return Ok(Vec::new());
        };
        let counted = match (left, right) {
            (Item::Integer(left), Item::Integer(right)) => match operator {
                Operator::Plus => left.checked_add(right),
                Operator::Minus => left.checked_sub(right),
                Operator::Times => left.checked_mul(right),
                Operator::WholeBy => left.checked_div(right),
                Operator::Rest => left.checked_rem(right),
                _ => None,
            },
            (Item::Text(left), Item::Text(right)) if operator == Operator::Plus => {
                return Ok(vec![Item::Text(format!("{left}{right}").into())]);
            }
            _ => None,
        };
        // Fractions are not counted here: a rounded result could break a rule by itself.
        let counted = counted.ok_or(NoAnswer::WrongValues)?;
        Ok(vec![Item::Integer(counted)])
    }
}

/// Whether a value is of a type, given by the name of FHIR or of the language itself.
fn is_of(item: &Item, wanted: &str) -> bool {
    let kind = match item {
        Item::Node(node) => node.kind(),
        Item::Bool(_) => "boolean",
        Item::Integer(_) => "integer",
        Item::Decimal(_) => "decimal",
        Item::Moment(_) => "dateTime",
        Item::Text(_) => "string",
    };
    let own = match wanted {
        "Boolean" => "boolean",
        "String" => "string",
        "Integer" => "integer",
        "Decimal" => "decimal",
        "Date" => "date",
        "DateTime" => "dateTime",
        "Time" => "time",
        _ => wanted,
    };
    Definitions::r4().is_a(kind, own)
}

/// Nothing when the values cannot be told apart for sure, as 2024 and 2024-05.
fn are_equal(left: &Item, right: &Item) -> Option<bool> {
    if let (Item::Node(left), Item::Node(right)) = (left, right) {
        if left.value().is_none() || right.value().is_none() {
            return Some(are_same_nodes(left, right));
        }
    }
    let (left, right) = (left.plain(), right.plain());
    if let (Some(left), Some(right)) = (left.number(), right.number()) {
        return compare_numbers(&left, &right).map(|order| order == Ordering::Equal);
    }
    match (&left, &right) {
        (Item::Bool(left), Item::Bool(right)) => Some(left == right),
        (Item::Moment(left), Item::Moment(right)) if left == right => Some(true),
        (Item::Moment(left), Item::Moment(right)) => {
            compare_moments(left, right).map(|order| order == Ordering::Equal)
        }
        (Item::Node(_), _) | (_, Item::Node(_)) => Some(false),
        _ => Some(left.text() == right.text()),
    }
}

fn are_same_nodes(left: &Node, right: &Node) -> bool {
    left.kind() == right.kind()
        && left.value() == right.value()
        && left.children().len() == right.children().len()
        && left
            .children()
            .iter()
            .zip(right.children())
            .all(|(left, right)| {
                left.name() == right.name()
                    && are_equal(&Item::Node(left), &Item::Node(right)) == Some(true)
            })
}

/// As `=`, but a text counts as the same whatever its case and spaces.
fn are_alike(left: &Item, right: &Item) -> bool {
    match (left.plain(), right.plain()) {
        (Item::Text(left), Item::Text(right)) => {
            let plain = |text: &str| {
                let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
                words.join(" ")
            };
            plain(&left) == plain(&right)
        }
        _ => are_equal(left, right) == Some(true),
    }
}

fn compare(left: &Item, right: &Item) -> Answer<Option<Ordering>> {
    if let (Some(left), Some(right)) = (left.number(), right.number()) {
        return Ok(compare_numbers(&left, &right));
    }
    match (left, right) {
        (Item::Moment(left), Item::Moment(right)) => Ok(compare_moments(left, right)),
        (Item::Text(left), Item::Text(right)) => Ok(Some(left.cmp(right))),
        (Item::Node(left), Item::Node(right)) => {
            // Quantities compare only in the same unit; nobody converts units here.
            let same_unit = ["code", "system", "unit"].into_iter().all(|part| {
                left.text(part) == right.text(part) || part == "unit" && left.text("code").is_some()
            });
            let (Some(left), Some(right)) = (left.text("value"), right.text("value")) else {
                return Ok(None);
            };
            if !same_unit {
                return Err(NoAnswer::WrongValues);
            }
            Ok(compare_numbers(left, right))
        }
        _ => Err(NoAnswer::WrongValues),
    }
}
