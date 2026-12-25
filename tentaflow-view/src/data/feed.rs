// =============================================================================
// File: tentaflow-view/src/data/feed.rs
// Purpose: What every control that shows data shares: it knows the question
//          (order, filters, words searched for), reads only the parts that are
//          looked at, opens branches, and turns a place on the screen into a
//          row. A list without branches is a tree with one level.
// =============================================================================

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use super::{Answer, Can, Change, Facets, Field, Filter, Id, Page, Query, Record, Reply, Sort, Source, Ticket};
use crate::node::Str;

/// Rows are read in parts of this size.
const PART: usize = 100;

#[derive(Default)]
struct Level {
    /// `None` until the first answer.
    total: Option<usize>,
    parts: HashMap<usize, Vec<Rc<Record>>>,
    /// Open branches, by the place of their row in this level.
    open: BTreeMap<usize, Id>,
}

enum Asked {
    Part { parent: Option<Id>, part: usize },
    Facets { field: Str },
    Change { change: Change },
}

/// One line of the screen.
#[derive(Clone, Debug)]
pub struct Line {
    pub at: usize,
    pub depth: usize,
    /// `None` while the row is being read.
    pub record: Option<Rc<Record>>,
    pub open: bool,
    /// For every level above, whether more rows of that branch follow below;
    /// the lines of the tree are drawn from it.
    pub more: Vec<bool>,
    /// The row above it in the tree, the nearest last.
    pub path: Vec<Rc<Record>>,
}

pub type Lines = Vec<Line>;

/// How a change ended.
pub enum Done {
    Saved(Change, Vec<Rc<Record>>),
    Refused(Change, Str),
}

type Levels = HashMap<Option<Id>, Level>;

pub struct Feed {
    source: Rc<dyn Source>,
    pub fields: Rc<[Field]>,
    sort: Rc<[Sort]>,
    filters: Rc<[Filter]>,
    search: Str,
    levels: Levels,
    /// What was read before the question changed. It stays on the screen until
    /// there is something to put in its place.
    before: Option<Levels>,
    /// Branches a person opened; they stay open when the question changes.
    open: HashSet<Id>,
    /// Branches closed by hand while a filter opens everything it found.
    shut: HashSet<Id>,
    all_open: bool,
    asked: HashMap<Ticket, Asked>,
    /// `None` for a field nobody counts, so it is not asked for again.
    facets: HashMap<Str, Option<Facets>>,
    /// Counts from before the question changed, until the new ones come.
    old_facets: HashMap<Str, Option<Facets>>,
    /// Why the rows could not be read. Nothing more is asked for until somebody
    /// wants to try again.
    wrong: Option<Str>,
    next: Cell<u64>,
}

impl Feed {
    pub fn new(source: Rc<dyn Source>) -> Feed {
        Feed {
            fields: source.fields(),
            source,
            sort: Rc::from([]),
            filters: Rc::from([]),
            search: "".into(),
            levels: HashMap::new(),
            before: None,
            open: HashSet::new(),
            shut: HashSet::new(),
            all_open: false,
            asked: HashMap::new(),
            facets: HashMap::new(),
            old_facets: HashMap::new(),
            wrong: None,
            next: Cell::new(1),
        }
    }

    pub fn can(&self) -> Can {
        self.source.can()
    }

    pub fn field(&self, id: &str) -> Option<&Field> {
        self.fields.iter().find(|field| &*field.id == id)
    }

    pub fn column(&self, id: &str) -> Option<usize> {
        self.fields.iter().position(|field| &*field.id == id)
    }

    pub fn sort(&self) -> &Rc<[Sort]> {
        &self.sort
    }

    pub fn filters(&self) -> &Rc<[Filter]> {
        &self.filters
    }

    pub fn filter(&self, field: &str) -> Option<&Filter> {
        self.filters.iter().find(|filter| &*filter.field == field)
    }

    pub fn search(&self) -> &Str {
        &self.search
    }

    /// Something narrows the rows, so an empty screen means "nothing fits".
    pub fn narrowed(&self) -> bool {
        !self.filters.is_empty() || !self.search.trim().is_empty()
    }

    pub fn order(&mut self, sort: Vec<Sort>) {
        self.sort = sort.into();
        self.again(false);
    }

    /// `None` takes the filter of the field away.
    pub fn narrow(&mut self, field: &str, filter: Option<Filter>) {
        let mut filters: Vec<Filter> = self.filters.iter().filter(|own| &*own.field != field).cloned().collect();
        let had = self.filters.iter().position(|own| &*own.field == field);
        if let Some(filter) = filter {
            filters.insert(had.unwrap_or(filters.len()).min(filters.len()), filter);
        }
        self.filters = filters.into();
        self.shut.clear();
        self.again(true);
    }

    pub fn widen(&mut self) {
        self.filters = Rc::from([]);
        self.search = "".into();
        self.shut.clear();
        self.again(true);
    }

    pub fn look_for(&mut self, words: Str) {
        if self.search != words {
            self.search = words;
            self.shut.clear();
            self.again(true);
        }
    }

    /// Reads everything again, e.g. after the source said it changed.
    pub fn again(&mut self, counts_too: bool) {
        let levels = std::mem::take(&mut self.levels);
        if self.before.is_none() && levels.get(&None).is_some_and(|level| level.total.is_some()) {
            self.before = Some(levels);
        }
        self.asked.retain(|_, asked| matches!(asked, Asked::Change { .. }));
        self.wrong = None;
        if counts_too {
            self.forget_facets();
        }
    }

    fn ticket(&self) -> Ticket {
        let next = self.next.get();
        self.next.set(next + 1);
        Ticket(next)
    }

    fn query(&self, parent: Option<Id>, start: usize, count: usize) -> Query {
        Query { parent, start, count, sort: self.sort.clone(), filters: self.filters.clone(), search: self.search.clone(), sums: Rc::new([]) }
    }

    fn is_open(&self, record: &Record) -> bool {
        record.has_children && (self.all_open || self.open.contains(&record.id) || (self.narrowed() && record.only_path && !self.shut.contains(&record.id)))
    }

    /// Every row that fits, when they are all at hand and none lies under another.
    pub fn every(&self) -> Option<Vec<Rc<Record>>> {
        if !self.can().near || self.can().tree {
            return None;
        }
        match self.source.load(&self.query(None, 0, self.len()), Ticket(0)) {
            Reply::Now(page) => Some(page.rows),
            Reply::Later => None,
        }
    }

    /// Reads the part unless it is here or on its way.
    fn read(&mut self, parent: &Option<Id>, part: usize) {
        if self.wrong.is_some() || self.has_or_waits(parent, part) {
            return;
        }
        let ticket = self.ticket();
        let source = self.source.clone();
        match source.load(&self.query(parent.clone(), part * PART, PART), ticket) {
            Reply::Now(page) => self.keep(parent.clone(), part, page),
            Reply::Later => {
                self.asked.insert(ticket, Asked::Part { parent: parent.clone(), part });
            }
        }
    }

    fn keep(&mut self, parent: Option<Id>, part: usize, page: Page) {
        let opened: Vec<(usize, Id)> = page
            .rows
            .iter()
            .enumerate()
            .filter(|(_, record)| self.is_open(record))
            .map(|(at, record)| (part * PART + at, record.id.clone()))
            .collect();
        let level = self.levels.entry(parent).or_default();
        level.total = Some(page.total);
        level.parts.insert(part, page.rows);
        level.open.extend(opened);
    }

    /// What is on the screen comes from an earlier question.
    pub fn is_old(&self) -> bool {
        self.before.is_some()
    }

    fn shown(&self) -> &Levels {
        self.before.as_ref().unwrap_or(&self.levels)
    }

    pub fn len(&self) -> usize {
        length(self.shown())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Rows of the first level alone, the number a person is told.
    pub fn total(&self) -> Option<usize> {
        self.shown().get(&None)?.total
    }

    /// Makes sure the lines `from..to` are here or asked for. Opening a branch
    /// can bring more branches, so it looks until nothing new comes at once.
    pub fn want(&mut self, from: usize, to: usize) {
        self.read(&None, 0);
        if self.wrong.is_some() {
            return;
        }
        for _ in 0..64 {
            let mut missing: Vec<(Option<Id>, usize)> = Vec::new();
            for line in from..to.min(length(&self.levels)) {
                if let Some((parent, at, _)) = place(&self.levels, line) {
                    let wanted = (parent, at / PART);
                    if !missing.contains(&wanted) && !self.has_or_waits(&wanted.0, wanted.1) {
                        missing.push(wanted);
                    }
                }
            }
            if missing.is_empty() {
                let here = |line| place(&self.levels, line).is_some_and(|(parent, at, _)| record(&self.levels, &parent, at).is_some());
                if self.before.is_some() && self.levels.get(&None).is_some_and(|level| level.total.is_some()) && (from..to.min(length(&self.levels))).all(here) {
                    self.before = None;
                }
                return;
            }
            for (parent, part) in missing {
                self.read(&parent, part);
            }
        }
    }

    fn has_or_waits(&self, parent: &Option<Id>, part: usize) -> bool {
        self.levels.get(parent).is_some_and(|level| level.parts.contains_key(&part))
            || self.asked.values().any(|asked| matches!(asked, Asked::Part { parent: p, part: n } if p == parent && *n == part))
    }

    pub fn lines(&self, from: usize, to: usize) -> Lines {
        let levels = self.shown();
        (from..to.min(self.len()))
            .filter_map(|line| {
                let (parent, at, way) = place(levels, line)?;
                let record = record(levels, &parent, at);
                let last = |parent: &Option<Id>, at: usize| {
                    levels.get(parent).and_then(|level| level.total).is_none_or(|total| at + 1 >= total)
                };
                let mut more: Vec<bool> = way.iter().map(|(parent, at)| !last(parent, *at)).collect();
                more.push(!last(&parent, at));
                Some(Line {
                    at: line,
                    depth: way.len(),
                    open: record.as_ref().is_some_and(|record| levels.get(&parent).is_some_and(|level| level.open.get(&at) == Some(&record.id))),
                    path: way.iter().filter_map(|(parent, at)| self::record(levels, parent, *at)).collect(),
                    record,
                    more,
                })
            })
            .collect()
    }

    pub fn line(&self, at: usize) -> Option<Line> {
        self.lines(at, at + 1).pop()
    }

    /// Line of a row that was already read.
    pub fn line_of(&self, id: &Id) -> Option<usize> {
        self.line_in(&None, id)
    }

    fn line_in(&self, parent: &Option<Id>, id: &Id) -> Option<usize> {
        let level = self.shown().get(parent)?;
        for (part, rows) in &level.parts {
            if let Some(at) = rows.iter().position(|record| record.id == *id) {
                let at = part * PART + at;
                let inside: usize = level.open.range(..at).map(|(_, id)| count(self.shown(), &Some(id.clone()))).sum();
                return Some(at + inside);
            }
        }
        let mut before = 0;
        for (at, branch) in &level.open {
            if let Some(line) = self.line_in(&Some(branch.clone()), id) {
                return Some(at + before + 1 + line);
            }
            before += count(self.shown(), &Some(branch.clone()));
        }
        None
    }

    /// Opens or closes a branch; `false` when the row has none.
    pub fn turn(&mut self, line: usize, open: Option<bool>) -> bool {
        if self.is_old() {
            return false;
        }
        let Some((parent, at, _)) = place(&self.levels, line) else { return false };
        let Some(record) = record(&self.levels, &parent, at).filter(|record| record.has_children) else { return false };
        let is_open = self.levels.get(&parent).is_some_and(|level| level.open.contains_key(&at));
        let open = open.unwrap_or(!is_open);
        if open == is_open {
            return false;
        }
        let level = self.levels.get_mut(&parent).expect("the level of the row");
        if open {
            level.open.insert(at, record.id.clone());
            self.open.insert(record.id.clone());
            self.shut.remove(&record.id);
            self.read(&Some(record.id.clone()), 0);
        } else {
            level.open.remove(&at);
            self.open.remove(&record.id);
            self.shut.insert(record.id.clone());
        }
        true
    }

    pub fn close_all(&mut self) {
        self.open.clear();
        self.shut.clear();
        self.again(false);
    }

    /// Keeps the named branches open from the start.
    /// Every branch stays open: the top rows are names of parts, not folders.
    pub fn keep_open(&mut self) {
        self.all_open = true;
        self.again(false);
    }

    pub fn open_at_first(&mut self, ids: impl IntoIterator<Item = Id>) {
        self.open.extend(ids);
        self.again(false);
    }

    /// Counts or the spread of a field; asked for once and then kept.
    pub fn facets(&mut self, field: &str) {
        let known = self.facets.contains_key(field) || self.asked.values().any(|asked| matches!(asked, Asked::Facets { field: f } if &**f == field));
        if known {
            return;
        }
        let ticket = self.ticket();
        let source = self.source.clone();
        match source.facets(field, &self.query(None, 0, 0), ticket) {
            Reply::Now(facets) => {
                self.facets.insert(field.into(), facets);
            }
            Reply::Later => {
                self.asked.insert(ticket, Asked::Facets { field: field.into() });
            }
        }
    }

    pub fn known_facets(&self, field: &str) -> Option<&Facets> {
        self.facets.get(field).or_else(|| self.old_facets.get(field))?.as_ref()
    }

    fn forget_facets(&mut self) {
        self.old_facets.extend(self.facets.drain());
    }

    /// `None`: the answer comes later.
    pub fn apply(&mut self, change: Change) -> Option<Done> {
        let ticket = self.ticket();
        let source = self.source.clone();
        match source.apply(&change, ticket) {
            Reply::Now(result) => Some(self.finish(change, result)),
            Reply::Later => {
                self.asked.insert(ticket, Asked::Change { change });
                None
            }
        }
    }

    fn finish(&mut self, change: Change, result: Result<Vec<Rc<Record>>, Str>) -> Done {
        match result {
            Err(refusal) => Done::Refused(change, refusal),
            Ok(records) => {
                match &change {
                    // The row stays where a person is looking at it, even when its new
                    // value would move it; the next question puts it in its place.
                    Change::Set { .. } if !records.is_empty() => {
                        for record in &records {
                            self.replace(record);
                        }
                        self.forget_facets();
                    }
                    _ => self.again(true),
                }
                Done::Saved(change, records)
            }
        }
    }

    fn replace(&mut self, new: &Rc<Record>) {
        for level in self.before.iter_mut().flat_map(Levels::values_mut).chain(self.levels.values_mut()) {
            for rows in level.parts.values_mut() {
                for record in rows.iter_mut().filter(|record| record.id == new.id) {
                    *record = new.clone();
                }
            }
        }
    }

    /// A late answer. An answer to a question nobody asks any more is dropped.
    pub fn answer(&mut self, ticket: Ticket, answer: Answer) -> Option<Done> {
        if let Answer::Changed = answer {
            self.again(true);
            return None;
        }
        match (self.asked.remove(&ticket)?, answer) {
            (Asked::Part { parent, part }, Answer::Page(page)) => self.keep(parent, part, page),
            (Asked::Part { .. }, Answer::Refused(why)) => self.wrong = Some(why),
            (Asked::Facets { field }, Answer::Facets(facets)) => {
                self.facets.insert(field, facets);
            }
            (Asked::Facets { field }, Answer::Refused(_)) => {
                self.facets.insert(field, None);
            }
            (Asked::Change { change }, Answer::Saved(records)) => return Some(self.finish(change, Ok(records))),
            (Asked::Change { change }, Answer::Refused(refusal)) => return Some(self.finish(change, Err(refusal))),
            _ => {}
        }
        None
    }

    pub fn waits(&self) -> bool {
        !self.asked.is_empty()
    }

    /// Why the rows could not be read; `retry` asks for them once more.
    pub fn wrong(&self) -> Option<&Str> {
        self.wrong.as_ref()
    }

    /// What was read stays, only what is missing is asked for.
    pub fn retry(&mut self) {
        self.wrong = None;
        self.facets.retain(|_, facets| facets.is_some());
    }
}

fn record(levels: &Levels, parent: &Option<Id>, at: usize) -> Option<Rc<Record>> {
    levels.get(parent)?.parts.get(&(at / PART))?.get(at % PART).cloned()
}

/// Lines of the whole branch, open branches included.
fn count(levels: &Levels, parent: &Option<Id>) -> usize {
    match levels.get(parent) {
        Some(level) => level.total.unwrap_or(1) + level.open.values().map(|id| count(levels, &Some(id.clone()))).sum::<usize>(),
        // A branch that was just opened shows one line while it is read.
        None => 1,
    }
}

fn length(levels: &Levels) -> usize {
    match levels.get(&None) {
        Some(level) if level.total.is_some() => count(levels, &None),
        _ => 0,
    }
}

/// Branch and place in it of one line, with the way to it from the top.
fn place(levels: &Levels, line: usize) -> Option<(Option<Id>, usize, Vec<(Option<Id>, usize)>)> {
    let mut parent: Option<Id> = None;
    let mut left = line;
    let mut way = Vec::new();
    'level: loop {
        let level = match levels.get(&parent) {
            Some(level) => level,
            None if left == 0 && parent.is_some() => return Some((parent, 0, way)),
            None => return None,
        };
        let mut before = 0;
        for (at, id) in &level.open {
            // `at + before` is the line of the open row, its branch follows.
            if left <= at + before {
                break;
            }
            let inside = count(levels, &Some(id.clone()));
            if left <= at + before + inside {
                way.push((parent.clone(), *at));
                left -= at + before + 1;
                parent = Some(id.clone());
                continue 'level;
            }
            before += inside;
        }
        let at = left - before;
        return (at < level.total.unwrap_or(1)).then_some((parent, at, way));
    }
}
