// =============================================================================
// File: tentaflow-view/src/data/memory.rs
// Purpose: A source that holds its rows in memory, column by column: a million
//          rows are sorted and filtered in place, without a server. Texts are
//          kept once each, so a filter looks at every different text one time.
// =============================================================================

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::{
    Can, Change, Facets, Field, FieldKind, Filter, Id, Page, Query, Record, Reply, Sort, Source,
    Test, Ticket, Value,
};
use crate::locale::sort_key;
use crate::node::Str;

const NO_ROW: u32 = u32::MAX;
const BUCKETS: usize = 24;
/// More different numbers than this are not a list to choose from.
const LISTED: usize = 1000;
/// The same for texts, which a person looks for by typing.
const LISTED_TEXTS: usize = 20_000;
/// Days are grouped in months and years, so there may be more of them.
const LISTED_DAYS: usize = 20_000;
const DAY: f64 = 86_400_000.0;

enum Column {
    Number(Vec<f64>),
    Text { codes: Vec<u32>, words: Words },
    Many(Vec<Rc<[Str]>>),
}

/// Every different text once. Code 0 is the missing value.
struct Words {
    list: Vec<Str>,
    known: HashMap<Str, u32>,
    /// What a person sees instead of the value of a choice.
    labels: HashMap<Str, Str>,
}

impl Words {
    fn new(field: &Field) -> Words {
        let empty: Str = "".into();
        let labels = match &field.kind {
            FieldKind::Choice(choices) => choices.iter().map(|choice| (choice.value.clone(), choice.label.clone())).collect(),
            _ => HashMap::new(),
        };
        Words { list: vec![empty.clone()], known: HashMap::from([(empty, 0)]), labels }
    }

    fn label<'a>(&'a self, word: &'a Str) -> &'a Str {
        self.labels.get(word).unwrap_or(word)
    }

    fn code(&mut self, word: &Str) -> u32 {
        if let Some(code) = self.known.get(word) {
            return *code;
        }
        let code = self.list.len() as u32;
        self.list.push(word.clone());
        self.known.insert(word.clone(), code);
        code
    }

    /// Place of every word in the alphabet.
    fn ranks(&self) -> Vec<u32> {
        let mut order: Vec<(Vec<u8>, u32)> = self
            .list
            .iter()
            .enumerate()
            .map(|(code, word)| (sort_key(self.label(word)), code as u32))
            .collect();
        order.sort_unstable();
        let mut ranks = vec![0; order.len()];
        for (rank, (_, code)) in order.into_iter().enumerate() {
            ranks[code as usize] = rank as u32;
        }
        ranks
    }
}

/// The rows that match a question, kept while the question stays the same.
struct Found {
    filters: Rc<[Filter]>,
    search: Str,
    /// `None`: everything matches.
    hits: Option<Vec<bool>>,
    /// Rows with something below them that matches.
    path: Vec<bool>,
    /// Rows below one that matches: a conversation that was found opens with all
    /// that is in it.
    inside: Vec<bool>,
}

impl Found {
    fn shows(&self, row: usize) -> bool {
        self.hits.as_ref().is_none_or(|hits| hits[row]) || self.path.get(row) == Some(&true) || self.inside.get(row) == Some(&true)
    }

    /// Shown only because of what is below it.
    fn only_path(&self, row: usize) -> bool {
        self.hits.as_ref().is_some_and(|hits| !hits[row]) && self.path.get(row) == Some(&true) && self.inside.get(row) != Some(&true)
    }
}

struct Ordered {
    parent: u32,
    sort: Rc<[Sort]>,
    rows: Rc<Vec<u32>>,
}

struct Store {
    ids: Vec<Id>,
    at: HashMap<Id, u32>,
    columns: Vec<Column>,
    parents: Option<Vec<u32>>,
    /// All rows as a person put them; without it they stand as they came.
    order: Option<Vec<u32>>,
    removed: HashSet<u32>,
    fixed: HashSet<u32>,
    /// Where a row takes the rights it has not set itself, the nearest first.
    above: HashMap<u32, Vec<u32>>,
    next_id: u64,
    found: Option<Rc<Found>>,
    ordered: Vec<Ordered>,
    children: Option<HashMap<u32, Vec<u32>>>,
}

pub struct Memory {
    fields: Rc<[Field]>,
    can: Can,
    /// Minutes from UTC to the time of the person, for counting days.
    clock: Box<dyn Fn(i64) -> i32>,
    store: RefCell<Store>,
}

impl Memory {
    pub fn new(fields: Vec<Field>) -> Memory {
        let columns = fields
            .iter()
            .map(|field| match field.kind {
                FieldKind::Tags => Column::Many(Vec::new()),
                FieldKind::Text | FieldKind::Long | FieldKind::Secret | FieldKind::Choice(_) | FieldKind::Person | FieldKind::Right(_) | FieldKind::File(_) => {
                    Column::Text { codes: Vec::new(), words: Words::new(field) }
                }
                _ => Column::Number(Vec::new()),
            })
            .collect();
        Memory {
            fields: fields.into(),
            can: Can { add: true, set: true, remove: true, tree: false, near: true },
            clock: Box::new(|_| 0),
            store: RefCell::new(Store {
                ids: Vec::new(),
                at: HashMap::new(),
                columns,
                parents: None,
                order: None,
                removed: HashSet::new(),
                fixed: HashSet::new(),
                above: HashMap::new(),
                next_id: 1,
                found: None,
                ordered: Vec::new(),
                children: None,
            }),
        }
    }

    /// Rows get a parent; `push_under` places them.
    pub fn tree(mut self) -> Memory {
        self.can.tree = true;
        self.store.get_mut().parents = Some(Vec::new());
        self
    }

    pub fn read_only(mut self) -> Memory {
        self.can = Can { tree: self.can.tree, near: true, ..Can::default() };
        self
    }

    pub fn clock(mut self, minutes: impl Fn(i64) -> i32 + 'static) -> Memory {
        self.clock = Box::new(minutes);
        self
    }

    pub fn push(&mut self, id: Id, values: Vec<Value>) {
        self.store.get_mut().push(id, NO_ROW, values);
    }

    pub fn push_under(&mut self, parent: &Id, id: Id, values: Vec<Value>) {
        let store = self.store.get_mut();
        let parent = store.at.get(parent).copied().unwrap_or(NO_ROW);
        store.push(id, parent, values);
    }

    /// The row takes what it has not set from these rows, the nearest first; the
    /// first field of a row is its name.
    pub fn inherits(&mut self, id: &Id, above: &[Id]) {
        let store = self.store.get_mut();
        let above = above.iter().filter_map(|id| store.at.get(id).copied()).collect();
        if let Some(row) = store.at.get(id) {
            store.above.insert(*row, above);
        }
    }

    /// Nobody may change the row or remove it.
    pub fn fix(&mut self, id: &Id) {
        let store = self.store.get_mut();
        if let Some(row) = store.at.get(id) {
            store.fixed.insert(*row);
        }
    }

    fn at(&self, field: &str) -> Option<usize> {
        self.fields.iter().position(|own| &*own.id == field)
    }

    fn check(&self, field: &Field, value: &Value) -> Result<(), Str> {
        if field.required && value.is_missing() {
            return Err("required".into());
        }
        match (field.range, value.number()) {
            (Some((from, to)), Some(number)) if number < from || number > to => Err("range".into()),
            _ => Ok(()),
        }
    }
}

impl Store {
    fn push(&mut self, id: Id, parent: u32, values: Vec<Value>) {
        let row = self.ids.len() as u32;
        if let Id::Number(number) = id {
            self.next_id = self.next_id.max(number + 1);
        }
        self.at.insert(id.clone(), row);
        self.ids.push(id);
        if let Some(parents) = &mut self.parents {
            parents.push(parent);
        }
        if let Some(order) = &mut self.order {
            order.push(row);
        }
        let mut values = values.into_iter();
        for column in &mut self.columns {
            let value = values.next().unwrap_or_default();
            match column {
                Column::Number(list) => list.push(as_number(&value)),
                Column::Text { codes, words } => codes.push(value.text().map_or(0, |text| words.code(&text.into()))),
                Column::Many(list) => list.push(match value {
                    Value::Many(tags) => tags,
                    _ => Rc::from([]),
                }),
            }
        }
        self.forget();
    }

    /// Whatever was worked out from the rows is worked out again.
    fn forget(&mut self) {
        self.found = None;
        self.ordered.clear();
        self.children = None;
    }

    fn set(&mut self, row: u32, column: usize, value: &Value) {
        let row = row as usize;
        match &mut self.columns[column] {
            Column::Number(list) => list[row] = as_number(value),
            Column::Text { codes, words } => codes[row] = value.text().map_or(0, |text| words.code(&text.into())),
            Column::Many(list) => {
                if let Value::Many(tags) = value {
                    list[row] = tags.clone();
                }
            }
        }
        self.found = None;
        self.ordered.clear();
    }

    fn value(&self, row: usize, column: usize, kind: &FieldKind) -> Value {
        match &self.columns[column] {
            Column::Number(list) => {
                let number = list[row];
                match kind {
                    _ if number.is_nan() => Value::Missing,
                    FieldKind::Time { .. } => Value::Time(number as i64),
                    FieldKind::Bool => Value::Bool(number != 0.0),
                    _ => Value::Number(number),
                }
            }
            Column::Text { codes, words } => match codes[row] {
                0 => Value::Missing,
                code => Value::Text(words.list[code as usize].clone()),
            },
            Column::Many(list) => Value::Many(list[row].clone()),
        }
    }

    fn rows(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.ids.len()).map(|at| self.order.as_ref().map_or(at as u32, |order| order[at]))
    }

    /// Puts the row before another one, or after all of them.
    fn put(&mut self, row: u32, before: Option<u32>) {
        let mut order: Vec<u32> = self.rows().filter(|own| *own != row).collect();
        let at = before.and_then(|before| order.iter().position(|own| *own == before)).unwrap_or(order.len());
        order.insert(at, row);
        self.order = Some(order);
        self.forget();
    }

    fn children(&mut self) -> &HashMap<u32, Vec<u32>> {
        if self.children.is_none() {
            let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
            if let Some(parents) = &self.parents {
                for row in self.rows().filter(|row| !self.removed.contains(row)) {
                    children.entry(parents[row as usize]).or_default().push(row);
                }
            }
            self.children = Some(children);
        }
        self.children.as_ref().expect("just made")
    }

    fn found(&mut self, fields: &[Field], filters: &Rc<[Filter]>, search: &Str) -> Rc<Found> {
        if let Some(found) = &self.found {
            if found.filters == *filters && found.search == *search {
                return found.clone();
            }
        }
        let rows = self.ids.len();
        let mut hits: Option<Vec<bool>> = None;
        for filter in filters.iter() {
            if let Some(column) = fields.iter().position(|field| field.id == filter.field) {
                let hits = hits.get_or_insert_with(|| vec![true; rows]);
                self.columns[column].keep(&filter.test, hits);
            }
        }
        if !search.trim().is_empty() {
            let wanted: Vec<Vec<u8>> = search.split_whitespace().map(plain).collect();
            let mut all = hits.take().unwrap_or_else(|| vec![true; rows]);
            // Every word has to be somewhere in the row, not all in one field.
            for word in &wanted {
                let mut any = vec![false; rows];
                for column in &self.columns {
                    column.mark(word, &mut any);
                }
                for (hit, any) in all.iter_mut().zip(any) {
                    *hit &= any;
                }
            }
            hits = Some(all);
        }
        let (mut path, mut inside) = (Vec::new(), Vec::new());
        if let (Some(hits), Some(parents)) = (&hits, &self.parents) {
            (path, inside) = (vec![false; rows], vec![false; rows]);
            for row in 0..rows {
                // A parent always stands before its children.
                let parent = parents[row] as usize;
                inside[row] = parents[row] != NO_ROW && (hits[parent] || inside[parent]);
                if hits[row] && !self.removed.contains(&(row as u32)) {
                    let mut up = parents[row];
                    while up != NO_ROW && !path[up as usize] {
                        path[up as usize] = true;
                        up = parents[up as usize];
                    }
                }
            }
        }
        let found = Rc::new(Found { filters: filters.clone(), search: search.clone(), hits, path, inside });
        self.found = Some(found.clone());
        self.ordered.clear();
        found
    }

    fn ordered(&mut self, fields: &[Field], query: &Query, parent: u32) -> Rc<Vec<u32>> {
        let found = self.found(fields, &query.filters, &query.search);
        if let Some(ordered) = self.ordered.iter().find(|one| one.parent == parent && one.sort == query.sort) {
            return ordered.rows.clone();
        }
        let shown = |row: u32| found.shows(row as usize);
        let mut rows: Vec<u32> = if self.parents.is_some() {
            self.children().get(&parent).map_or_else(Vec::new, |rows| rows.iter().copied().filter(|row| shown(*row)).collect())
        } else {
            self.rows().filter(|row| (self.removed.is_empty() || !self.removed.contains(row)) && shown(*row)).collect()
        };
        // From the least important order to the most: every sort is stable.
        for sort in query.sort.iter().rev() {
            if let Some(column) = fields.iter().position(|field| field.id == sort.field) {
                self.columns[column].sort(&mut rows, sort.down);
            }
        }
        let rows = Rc::new(rows);
        self.ordered.retain(|one| one.sort == query.sort);
        self.ordered.push(Ordered { parent, sort: query.sort.clone(), rows: rows.clone() });
        rows
    }

    fn record(&mut self, fields: &[Field], row: u32) -> Record {
        let found = self.found.clone();
        let has_children = self.parents.is_some()
            && self.children().get(&row).is_some_and(|rows| found.as_ref().is_none_or(|found| rows.iter().any(|row| found.shows(*row as usize))));
        let at = row as usize;
        Record {
            id: self.ids[at].clone(),
            values: fields.iter().enumerate().map(|(column, field)| self.taken(at, column, &field.kind)).collect(),
            has_children,
            only_path: found.is_some_and(|found| found.only_path(at)),
            fixed: self.fixed.contains(&row),
        }
    }

    /// The own value, or the nearest one above with the name of its row.
    fn taken(&self, row: usize, column: usize, kind: &FieldKind) -> Value {
        let own = self.value(row, column, kind);
        if !matches!(kind, FieldKind::Right(_)) || own != Value::Missing {
            return own;
        }
        let above = self.above.get(&(row as u32)).into_iter().flatten();
        above
            .map(|from| (*from as usize, self.value(*from as usize, column, kind)))
            .find(|(_, value)| *value != Value::Missing)
            .map_or(Value::Missing, |(from, value)| Value::Inherited {
                value: Rc::new(value),
                from: self.value(from, 0, &FieldKind::Text).text().unwrap_or_default().into(),
            })
    }
}

impl Column {
    fn keep(&self, test: &Test, hits: &mut [bool]) {
        match self {
            Column::Number(list) => {
                let keep = |fits: &dyn Fn(f64) -> bool, hits: &mut [bool]| {
                    for (hit, number) in hits.iter_mut().zip(list) {
                        *hit = *hit && fits(*number);
                    }
                };
                let picked = |ranges: &[(f64, f64)], missing: bool, number: f64| {
                    if number.is_nan() { missing } else { ranges.iter().any(|(from, to)| number >= *from && number <= *to) }
                };
                match test {
                    Test::Between { from, to } => {
                        let (from, to) = (from.unwrap_or(f64::NEG_INFINITY), to.unwrap_or(f64::INFINITY));
                        keep(&|n| n >= from && n <= to, hits);
                    }
                    Test::Above(limit) => keep(&|n| n > *limit, hits),
                    Test::Below(limit) => keep(&|n| n < *limit, hits),
                    Test::Same(value) => keep(&|n| Some(n) == value.number(), hits),
                    Test::Not(value) => keep(&|n| Some(n) != value.number(), hits),
                    Test::Within { ranges, missing } => keep(&|n| picked(ranges, *missing, n), hits),
                    Test::Without { ranges, missing } => keep(&|n| !picked(ranges, *missing, n), hits),
                    Test::Is(wanted) => keep(&|n| !n.is_nan() && (n != 0.0) == *wanted, hits),
                    Test::Missing => keep(&f64::is_nan, hits),
                    Test::Present => keep(&|n| !n.is_nan(), hits),
                    _ => {}
                }
            }
            Column::Text { codes, words } => {
                let fits: Vec<bool> = words.list.iter().map(|word| text_fits(word, test)).collect();
                for (hit, code) in hits.iter_mut().zip(codes) {
                    *hit &= fits[*code as usize];
                }
            }
            Column::Many(list) => {
                // Of many tags one is enough, and for a refusal none may fit.
                for (hit, tags) in hits.iter_mut().zip(list) {
                    *hit &= match test {
                        Test::Missing => tags.is_empty(),
                        Test::Present => !tags.is_empty(),
                        Test::Lacks(_) | Test::Not(_) | Test::NoneOf(_) => tags.iter().all(|tag| text_fits(tag, test)),
                        _ => tags.iter().any(|tag| text_fits(tag, test)),
                    };
                }
            }
        }
    }

    /// Rows with the searched word in this column.
    fn mark(&self, word: &[u8], any: &mut [bool]) {
        match self {
            Column::Text { codes, words } => {
                let fits: Vec<bool> = words.list.iter().map(|own| contains(&plain(words.label(own)), word)).collect();
                for (any, code) in any.iter_mut().zip(codes) {
                    *any |= fits[*code as usize];
                }
            }
            Column::Many(list) => {
                for (any, tags) in any.iter_mut().zip(list) {
                    *any |= tags.iter().any(|tag| contains(&plain(tag), word));
                }
            }
            Column::Number(_) => {}
        }
    }

    /// Rows without a value stay at the end in both directions.
    fn sort(&self, rows: &mut [u32], down: bool) {
        let turn = |order: Ordering| if down { order.reverse() } else { order };
        match self {
            Column::Number(list) => rows.sort_by(|a, b| {
                let (a, b) = (list[*a as usize], list[*b as usize]);
                match (a.is_nan(), b.is_nan()) {
                    (false, false) => turn(a.total_cmp(&b)),
                    (a, b) => a.cmp(&b),
                }
            }),
            Column::Text { codes, words } => {
                let ranks = words.ranks();
                rows.sort_by(|a, b| {
                    let (a, b) = (codes[*a as usize], codes[*b as usize]);
                    match (a == 0, b == 0) {
                        (false, false) => turn(ranks[a as usize].cmp(&ranks[b as usize])),
                        (a, b) => a.cmp(&b),
                    }
                });
            }
            Column::Many(list) => {
                let key = |row: u32| list[row as usize].iter().map(|tag| sort_key(tag)).collect::<Vec<_>>();
                let keys: HashMap<u32, Vec<Vec<u8>>> = rows.iter().map(|row| (*row, key(*row))).collect();
                rows.sort_by(|a, b| {
                    let (a, b) = (&keys[a], &keys[b]);
                    match (a.is_empty(), b.is_empty()) {
                        (false, false) => turn(a.cmp(b)),
                        (a, b) => a.cmp(&b),
                    }
                });
            }
        }
    }
}

/// Puts the most frequent first; `true` when some had to be left out.
fn most_first(counts: &mut Vec<(Str, usize)>) -> bool {
    counts.sort_by_cached_key(|(word, count)| (std::cmp::Reverse(*count), sort_key(word)));
    let more = counts.len() > LISTED_TEXTS;
    counts.truncate(if more { 200 } else { LISTED_TEXTS });
    more
}

fn as_number(value: &Value) -> f64 {
    match value {
        Value::Bool(yes) => f64::from(u8::from(*yes)),
        other => other.number().unwrap_or(f64::NAN),
    }
}

/// Lower case without accents, for looking a text up.
fn plain(text: &str) -> Vec<u8> {
    crate::locale::plain(text).into_bytes()
}

fn text_fits(text: &Str, test: &Test) -> bool {
    match test {
        Test::Contains(part) => contains(&plain(text), &plain(part)),
        Test::Lacks(part) => !contains(&plain(text), &plain(part)),
        Test::Starts(part) => plain(text).starts_with(&plain(part)),
        Test::Ends(part) => plain(text).ends_with(&plain(part)),
        Test::Same(value) => value.text().is_some_and(|value| plain(value) == plain(text)),
        Test::Not(value) => value.text().is_none_or(|value| plain(value) != plain(text)),
        Test::OneOf(list) => list.contains(text),
        Test::NoneOf(list) => !list.contains(text),
        Test::Missing => text.is_empty(),
        Test::Present => !text.is_empty(),
        _ => true,
    }
}

fn contains(text: &[u8], part: &[u8]) -> bool {
    part.is_empty() || text.windows(part.len()).any(|window| window == part)
}

impl Source for Memory {
    fn fields(&self) -> Rc<[Field]> {
        self.fields.clone()
    }

    fn can(&self) -> Can {
        self.can
    }

    fn load(&self, query: &Query, _ticket: Ticket) -> Reply<Page> {
        let mut store = self.store.borrow_mut();
        let parent = match &query.parent {
            None => NO_ROW,
            Some(id) => match store.at.get(id) {
                Some(row) => *row,
                None => return Reply::Now(Page::default()),
            },
        };
        let rows = store.ordered(&self.fields, query, parent);
        let part = rows.iter().skip(query.start).take(query.count);
        Reply::Now(Page {
            total: rows.len(),
            rows: part.map(|row| Rc::new(store.record(&self.fields, *row))).collect(),
            sums: query.sums.iter().map(|field| match self.at(field).map(|at| &store.columns[at]) {
                Some(Column::Number(list)) => rows.iter().map(|row| list[*row as usize]).filter(|number| !number.is_nan()).sum(),
                _ => 0.0,
            }).collect(),
        })
    }

    fn facets(&self, field: &str, query: &Query, _ticket: Ticket) -> Reply<Option<Facets>> {
        let Some(at) = self.at(field) else { return Reply::Now(None) };
        let mut store = self.store.borrow_mut();
        // The own filter of the field would hide the values it could be changed to.
        let others: Rc<[Filter]> = query.filters.iter().filter(|filter| &*filter.field != field).cloned().collect();
        let kept = store.found.take();
        let order = std::mem::take(&mut store.ordered);
        let found = store.found(&self.fields, &others, &query.search);
        store.found = kept;
        store.ordered = order;
        let shown = |row: usize| found.hits.as_ref().is_none_or(|hits| hits[row]) && !store.removed.contains(&(row as u32));
        Reply::Now(Some(match &store.columns[at] {
            Column::Text { codes, words } => {
                let mut counts = vec![0usize; words.list.len()];
                for (row, code) in codes.iter().enumerate() {
                    counts[*code as usize] += usize::from(shown(row));
                }
                let missing = counts[0];
                let mut counts: Vec<(Str, usize)> = words.list.iter().cloned().zip(counts).skip(1).filter(|(_, count)| *count > 0).collect();
                Facets::Choices { more: most_first(&mut counts), counts, missing }
            }
            Column::Many(list) => {
                let mut counts: HashMap<Str, usize> = HashMap::new();
                let mut missing = 0;
                for (_, tags) in list.iter().enumerate().filter(|(row, _)| shown(*row)) {
                    missing += usize::from(tags.is_empty());
                    for tag in tags.iter() {
                        *counts.entry(tag.clone()).or_default() += 1;
                    }
                }
                let mut counts: Vec<_> = counts.into_iter().collect();
                Facets::Choices { more: most_first(&mut counts), counts, missing }
            }
            Column::Number(list) => {
                let (mut from, mut to, mut missing) = (f64::INFINITY, f64::NEG_INFINITY, 0);
                for (_, number) in list.iter().enumerate().filter(|(row, _)| shown(*row)) {
                    if number.is_nan() {
                        missing += 1;
                    } else {
                        from = from.min(*number);
                        to = to.max(*number);
                    }
                }
                if from > to {
                    return Reply::Now(Some(Facets::Spread { from: 0.0, to: 0.0, step: 0.0, buckets: Vec::new(), missing, values: Vec::new() }));
                }
                // Buckets of whole numbers hold the same count of them, or the
                // picture would have gaps the data does not have.
                let unit = match self.fields[at].kind {
                    FieldKind::Number { decimals, .. } => 10f64.powi(-i32::from(decimals)),
                    _ => 0.0,
                };
                let values = if unit > 0.0 { ((to - from) / unit).round() + 1.0 } else { f64::INFINITY };
                let (step, many) = if to == from {
                    (0.0, 1)
                } else if values < 20.0 * BUCKETS as f64 {
                    let each = (values / BUCKETS as f64).ceil();
                    (each * unit, (values / each).ceil() as usize)
                } else {
                    ((to - from) / BUCKETS as f64, BUCKETS)
                };
                // Half a unit keeps 0.3 out of the bucket of 0.2999.
                let from_edge = if values.is_finite() { from - unit * 0.5 } else { from };
                let mut buckets = vec![0; many];
                let last = many - 1;
                for (_, number) in list.iter().enumerate().filter(|(row, number)| !number.is_nan() && shown(*row)) {
                    let bucket = if step > 0.0 { ((number - from_edge) / step) as usize } else { 0 };
                    buckets[bucket.min(last)] += 1;
                }
                let days = matches!(self.fields[at].kind, FieldKind::Time { .. });
                let mut seen: HashMap<i64, usize> = HashMap::new();
                for (_, number) in list.iter().enumerate().filter(|(row, number)| !number.is_nan() && shown(*row)) {
                    // A day by its number in the time of the person, a number by its bits.
                    let key = if days {
                        (number + f64::from((self.clock)(*number as i64)) * 60_000.0).div_euclid(DAY) as i64
                    } else {
                        number.to_bits() as i64
                    };
                    *seen.entry(key).or_default() += 1;
                    if seen.len() > if days { LISTED_DAYS } else { LISTED } {
                        seen.clear();
                        break;
                    }
                }
                let mut values: Vec<(f64, f64, usize)> = seen
                    .into_iter()
                    .map(|(key, count)| {
                        if days {
                            // The day the clock is moved has another length.
                            let start = |day: i64| {
                                let ms = day as f64 * DAY;
                                ms - f64::from((self.clock)(ms as i64)) * 60_000.0
                            };
                            (start(key), start(key + 1) - 1.0, count)
                        } else {
                            let number = f64::from_bits(key as u64);
                            (number, number, count)
                        }
                    })
                    .collect();
                values.sort_by(|a, b| if days { b.0.total_cmp(&a.0) } else { a.0.total_cmp(&b.0) });
                Facets::Spread { from, to, step, buckets, missing, values }
            }
        }))
    }

    fn apply(&self, change: &Change, _ticket: Ticket) -> Reply<Result<Vec<Rc<Record>>, Str>> {
        let mut store = self.store.borrow_mut();
        let store = &mut *store;
        Reply::Now(match change {
            Change::Add { parent, values } => {
                let mut row = vec![Value::Missing; self.fields.len()];
                for (field, value) in values {
                    if let Some(at) = self.at(field) {
                        row[at] = value.clone();
                    }
                }
                match self.fields.iter().zip(&row).find_map(|(field, value)| self.check(field, value).err()) {
                    Some(refusal) => Err(refusal),
                    None => {
                        let parent = parent.as_ref().and_then(|id| store.at.get(id).copied()).unwrap_or(NO_ROW);
                        let id = Id::Number(store.next_id);
                        store.push(id, parent, row);
                        let at = store.ids.len() as u32 - 1;
                        Ok(vec![Rc::new(store.record(&self.fields, at))])
                    }
                }
            }
            Change::Set { id, field, value } => match (store.at.get(id).copied(), self.at(field)) {
                (Some(row), _) if store.fixed.contains(&row) => Err("fixed".into()),
                (Some(row), Some(column)) => self.check(&self.fields[column], value).map(|()| {
                    store.set(row, column, value);
                    // Whoever takes the value from this row has another one now too.
                    let mut rows = vec![row];
                    rows.extend(store.above.iter().filter(|(_, above)| above.contains(&row)).map(|(row, _)| *row));
                    rows.into_iter().map(|row| Rc::new(store.record(&self.fields, row))).collect()
                }),
                _ => Err("gone".into()),
            },
            Change::Edit { id, values } => match store.at.get(id).copied() {
                Some(row) if store.fixed.contains(&row) => Err("fixed".into()),
                Some(row) => {
                    let columns: Vec<(usize, &Value)> = values.iter().filter_map(|(field, value)| Some((self.at(field)?, value))).collect();
                    match columns.iter().find_map(|(column, value)| self.check(&self.fields[*column], value).err()) {
                        Some(refusal) => Err(refusal),
                        None => {
                            for (column, value) in columns {
                                store.set(row, column, value);
                            }
                            Ok(vec![Rc::new(store.record(&self.fields, row))])
                        }
                    }
                }
                None => Err("gone".into()),
            },
            Change::Put { id, field, value, before } => match (store.at.get(id).copied(), self.at(field)) {
                (Some(row), _) if store.fixed.contains(&row) => Err("fixed".into()),
                (Some(row), Some(column)) => self.check(&self.fields[column], value).map(|()| {
                    store.set(row, column, value);
                    store.put(row, before.as_ref().and_then(|id| store.at.get(id).copied()));
                    vec![Rc::new(store.record(&self.fields, row))]
                }),
                _ => Err("gone".into()),
            },
            Change::Remove { ids } if ids.iter().any(|id| store.at.get(id).is_some_and(|row| store.fixed.contains(row))) => Err("fixed".into()),
            Change::Remove { ids } => {
                let mut going: Vec<u32> = ids.iter().filter_map(|id| store.at.get(id).copied()).collect();
                while let Some(row) = going.pop() {
                    going.extend(store.children().get(&row).cloned().unwrap_or_default());
                    store.removed.insert(row);
                }
                store.forget();
                Ok(Vec::new())
            }
            Change::Restore { ids } => {
                let mut coming: Vec<u32> = ids.iter().filter_map(|id| store.at.get(id).copied()).collect();
                while let Some(row) = coming.pop() {
                    store.removed.remove(&row);
                    if let Some(parents) = &store.parents {
                        coming.extend(parents.iter().enumerate().filter(|(_, parent)| **parent == row).map(|(row, _)| row as u32));
                    }
                }
                store.forget();
                let back: Vec<u32> = ids.iter().filter_map(|id| store.at.get(id).copied()).collect();
                Ok(back.into_iter().map(|row| Rc::new(store.record(&self.fields, row))).collect())
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::{Choice, Tone};

    fn source() -> Memory {
        let states: Rc<[Choice]> = Rc::from([Choice::new("ok", "opisane", Tone::Good), Choice::new("wait", "czeka", Tone::Info)]);
        let mut memory = Memory::new(vec![
            Field::new("name", "Nazwa", FieldKind::Text).required(),
            Field::new("dose", "Dawka", FieldKind::Number { decimals: 1, unit: "mGy".into() }),
            Field::new("state", "Stan", FieldKind::Choice(states)),
            Field::new("tags", "Znaki", FieldKind::Tags),
        ]);
        let rows: [(&str, Option<f64>, &str, &[&str]); 6] = [
            ("Łódź", Some(4.0), "ok", &["a", "b"]),
            ("Lublin", None, "wait", &[]),
            ("Żory", Some(12.5), "ok", &["b"]),
            ("Zabrze", Some(8.0), "", &["c"]),
            ("Opole", Some(4.0), "wait", &[]),
            ("", Some(30.0), "ok", &["a"]),
        ];
        for (at, (name, dose, state, tags)) in rows.into_iter().enumerate() {
            let tags: Rc<[Str]> = tags.iter().map(|tag| Str::from(*tag)).collect();
            let text = |word: &str| if word.is_empty() { Value::Missing } else { Value::Text(word.into()) };
            memory.push(Id::Number(at as u64 + 1), vec![text(name), dose.map_or(Value::Missing, Value::Number), text(state), Value::Many(tags)]);
        }
        memory
    }

    fn ask(memory: &Memory, query: &Query) -> Vec<u64> {
        let Reply::Now(page) = memory.load(query, Ticket(0)) else { panic!("memory answers at once") };
        page.rows.iter().map(|row| if let Id::Number(id) = row.id { id } else { 0 }).collect()
    }

    fn everything() -> Query {
        Query { parent: None, start: 0, count: 100, sort: Rc::from([]), filters: Rc::from([]), search: "".into(), sums: Rc::from([]) }
    }

    fn filtered(memory: &Memory, field: &str, test: Test) -> Vec<u64> {
        ask(memory, &Query { filters: Rc::from([Filter { field: field.into(), test }]), ..everything() })
    }

    fn sorted(memory: &Memory, field: &str, down: bool) -> Vec<u64> {
        ask(memory, &Query { sort: Rc::from([Sort { field: field.into(), down }]), ..everything() })
    }

    #[test]
    fn numbers_are_filtered_the_way_the_sentence_says() {
        let memory = source();
        for (test, ids) in [
            (Test::Between { from: Some(4.0), to: Some(12.5) }, vec![1, 3, 4, 5]),
            (Test::Between { from: Some(8.0), to: None }, vec![3, 4, 6]),
            (Test::Above(8.0), vec![3, 6]),
            (Test::Below(8.0), vec![1, 5]),
            (Test::Same(Value::Number(4.0)), vec![1, 5]),
            (Test::Within { ranges: Rc::from([(4.0, 4.0), (30.0, 30.0)]), missing: true }, vec![1, 2, 5, 6]),
            (Test::Without { ranges: Rc::from([(4.0, 4.0)]), missing: false }, vec![2, 3, 4, 6]),
            (Test::Missing, vec![2]),
            (Test::Present, vec![1, 3, 4, 5, 6]),
        ] {
            assert_eq!(filtered(&memory, "dose", test.clone()), ids, "{test:?}");
        }
    }

    #[test]
    fn texts_are_filtered_without_accents_and_choices_by_what_is_seen() {
        let memory = source();
        assert_eq!(filtered(&memory, "name", Test::Contains("lod".into())), [1]);
        assert_eq!(filtered(&memory, "name", Test::Starts("z".into())), [3, 4]);
        assert_eq!(filtered(&memory, "state", Test::OneOf(Rc::from(["wait".into(), "".into()]))), [2, 4, 5]);
        assert_eq!(filtered(&memory, "state", Test::NoneOf(Rc::from(["ok".into()]))), [2, 4, 5]);
        assert_eq!(filtered(&memory, "tags", Test::OneOf(Rc::from(["a".into()]))), [1, 6]);
        assert_eq!(filtered(&memory, "tags", Test::NoneOf(Rc::from(["b".into()]))), [2, 4, 5, 6]);
        assert_eq!(ask(&memory, &Query { search: "opisane".into(), ..everything() }), [1, 3, 6], "the word on the screen, not the value behind it");
        assert_eq!(ask(&memory, &Query { search: "czeka lub".into(), ..everything() }), [2], "words may stand in different columns");
    }

    #[test]
    fn what_is_missing_stands_last_both_ways() {
        let memory = source();
        assert_eq!(sorted(&memory, "name", false), [2, 1, 5, 4, 3, 6]);
        assert_eq!(sorted(&memory, "name", true), [3, 4, 5, 1, 2, 6]);
        assert_eq!(sorted(&memory, "dose", false), [1, 5, 4, 3, 6, 2]);
        assert_eq!(sorted(&memory, "dose", true), [6, 3, 4, 1, 5, 2], "equal rows keep their order");
        assert_eq!(sorted(&memory, "state", false), [2, 5, 1, 3, 6, 4], "czeka before opisane");
        assert_eq!(sorted(&memory, "tags", true), [4, 3, 1, 6, 2, 5]);
        let two = Query { sort: Rc::from([Sort { field: "dose".into(), down: false }, Sort { field: "name".into(), down: true }]), ..everything() };
        assert_eq!(ask(&memory, &two), [5, 1, 4, 3, 6, 2]);
    }

    #[test]
    fn counts_leave_out_the_filter_of_their_own_field() {
        let memory = source();
        let query = Query { filters: Rc::from([Filter { field: "state".into(), test: Test::OneOf(Rc::from(["ok".into()])) }, Filter { field: "dose".into(), test: Test::Above(3.0) }]), ..everything() };
        let Reply::Now(Some(Facets::Choices { counts, missing, more })) = memory.facets("state", &query, Ticket(0)) else { panic!("counts") };
        assert_eq!((counts, missing, more), (vec![("ok".into(), 3), ("wait".into(), 1)], 1, false));
        let Reply::Now(Some(Facets::Spread { from, to, step, buckets, missing, values })) = memory.facets("dose", &everything(), Ticket(0)) else { panic!("a spread") };
        assert_eq!((from, to, missing), (4.0, 30.0, 1));
        assert_eq!(buckets.iter().sum::<usize>(), 5);
        assert!((step * 10.0).fract().abs() < 1e-9 && from + step * buckets.len() as f64 > to, "{step} times {}", buckets.len());
        assert_eq!(values.iter().map(|(from, _, count)| (*from, *count)).collect::<Vec<_>>(), [(4.0, 2), (8.0, 1), (12.5, 1), (30.0, 1)]);
    }

    #[test]
    fn whole_numbers_fill_the_buckets_evenly() {
        let mut memory = Memory::new(vec![Field::new("n", "N", FieldKind::Number { decimals: 0, unit: "".into() })]);
        for at in 0..41 * 3 {
            memory.push(Id::Number(at + 1), vec![Value::Number((at % 41) as f64)]);
        }
        let Reply::Now(Some(Facets::Spread { buckets, .. })) = memory.facets("n", &everything(), Ticket(0)) else { panic!("a spread") };
        assert!(buckets[..buckets.len() - 1].iter().all(|count| *count == 6), "{buckets:?}");
    }

    #[test]
    fn a_day_is_the_day_of_the_person() {
        // An hour ahead of UTC: 23:30 of the 24th in UTC is the 25th.
        let mut memory = Memory::new(vec![Field::new("when", "Kiedy", FieldKind::Time { clock: true })]).clock(|_| 60);
        let day = 1_798_070_400_000; // 2026-12-24 00:00 UTC
        for (at, ms) in [day + 3_600_000, day + 23 * 3_600_000 + 1_800_000, day + 25 * 3_600_000].into_iter().enumerate() {
            memory.push(Id::Number(at as u64), vec![Value::Time(ms)]);
        }
        let Reply::Now(Some(Facets::Spread { values, .. })) = memory.facets("when", &everything(), Ticket(0)) else { panic!("a spread") };
        assert_eq!(values, [((day + 23 * 3_600_000) as f64, (day + 47 * 3_600_000 - 1) as f64, 2), ((day - 3_600_000) as f64, (day + 23 * 3_600_000 - 1) as f64, 1)]);
    }

    #[test]
    fn a_removed_row_comes_back_where_it_was() {
        let memory = source();
        let Reply::Now(Ok(_)) = memory.apply(&Change::Remove { ids: vec![Id::Number(2), Id::Number(4)] }, Ticket(0)) else { panic!("removed") };
        assert_eq!(ask(&memory, &everything()), [1, 3, 5, 6]);
        let Reply::Now(Ok(_)) = memory.apply(&Change::Restore { ids: vec![Id::Number(2), Id::Number(4)] }, Ticket(0)) else { panic!("restored") };
        assert_eq!(ask(&memory, &everything()), [1, 2, 3, 4, 5, 6]);
        let Reply::Now(Err(says)) = memory.apply(&Change::Set { id: Id::Number(1), field: "name".into(), value: Value::Missing }, Ticket(0)) else { panic!("refused") };
        assert_eq!(&*says, "required");
    }

    #[test]
    fn fields_that_belong_together_are_changed_all_or_none() {
        let mut memory = Memory::new(vec![Field::new("from", "Od", FieldKind::Time { clock: true }).required(), Field::new("to", "Do", FieldKind::Time { clock: true }).required()]);
        memory.push(Id::Number(1), vec![Value::Time(10), Value::Time(20)]);
        let edit = |from: Value, to: Value| Change::Edit { id: Id::Number(1), values: vec![("from".into(), from), ("to".into(), to)] };
        let Reply::Now(Err(why)) = memory.apply(&edit(Value::Time(30), Value::Missing), Ticket(0)) else { panic!("refused") };
        assert_eq!(&*why, "required");
        let query = Query { sums: Rc::new(["from".into(), "to".into()]), ..everything() };
        let Reply::Now(page) = memory.load(&query, Ticket(0)) else { panic!("at hand") };
        assert_eq!(page.rows[0].values, [Value::Time(10), Value::Time(20)], "neither of them");
        let Reply::Now(Ok(rows)) = memory.apply(&edit(Value::Time(30), Value::Time(40)), Ticket(0)) else { panic!("saved") };
        assert_eq!(rows[0].values, [Value::Time(30), Value::Time(40)]);
        let Reply::Now(Err(why)) = memory.apply(&Change::Edit { id: Id::Number(7), values: Vec::new() }, Ticket(0)) else { panic!("nobody has it") };
        assert_eq!(&*why, "gone");
    }

    #[test]
    fn a_found_branch_opens_with_all_that_is_in_it() {
        let mut memory = Memory::new(vec![Field::new("name", "Nazwa", FieldKind::Text)]).tree();
        let row = |name: &str| vec![Value::Text(name.into())];
        memory.push(Id::Number(1), row("raport"));
        memory.push_under(&Id::Number(1), Id::Number(2), row("pytanie"));
        memory.push_under(&Id::Number(2), Id::Number(3), row("model"));
        memory.push(Id::Number(4), row("inne"));
        memory.push_under(&Id::Number(4), Id::Number(5), row("raport"));
        memory.push_under(&Id::Number(4), Id::Number(6), row("nic"));
        let query = |parent: Option<u64>| Query { parent: parent.map(Id::Number), search: "raport".into(), ..everything() };
        assert_eq!(ask(&memory, &query(None)), [1, 4]);
        assert_eq!(ask(&memory, &query(Some(1))), [2]);
        assert_eq!(ask(&memory, &query(Some(2))), [3]);
        assert_eq!(ask(&memory, &query(Some(4))), [5], "only the way to what was found");
        let Reply::Now(page) = memory.load(&query(None), Ticket(0)) else { panic!("a page") };
        assert_eq!(page.rows.iter().map(|row| (row.only_path, row.has_children)).collect::<Vec<_>>(), [(false, true), (true, true)]);
    }
}
