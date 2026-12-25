// =============================================================================
// File: tentaflow-view/src/writer/doc.rs
// Purpose: What is written: blocks one under another, and everything a hand can
//          do to them. A block that did not change stays the same `Rc`, so an
//          older state of a long note costs next to nothing.
// =============================================================================

use std::ops::RangeInclusive;
use std::rc::Rc;

use super::text::{Look, Text};
use crate::node::{Caret, Str};

/// Lists do not go deeper.
const DEEPEST: u8 = 5;

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    Plain,
    Head(u8),
    Dot,
    Count,
    Task(bool),
    Quote,
    /// Code in a language.
    Code(Str),
    Rule,
    /// Cells row after row, `wide` in each.
    Table { wide: usize, head: bool },
    /// Its text is what stands under it.
    Picture { src: Str, name: Str },
}

impl Shape {
    pub fn is_list(&self) -> bool {
        matches!(self, Shape::Dot | Shape::Count | Shape::Task(_))
    }

    /// It has one text that can be joined with the text of another.
    pub fn flows(&self) -> bool {
        !matches!(self, Shape::Rule | Shape::Table { .. } | Shape::Picture { .. })
    }

    /// The same thing, whatever its state is.
    pub fn is_like(&self, other: &Shape) -> bool {
        match (self, other) {
            (Shape::Head(a), Shape::Head(b)) => a == b,
            _ => std::mem::discriminant(self) == std::mem::discriminant(other),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub id: u64,
    pub shape: Shape,
    /// How far a list is moved in.
    pub deep: u8,
    /// The lines that can be written in: none in a rule, all cells of a table.
    pub texts: Vec<Text>,
}

impl Block {
    pub fn new(shape: Shape, text: Text) -> Block {
        Block { id: 0, texts: if shape == Shape::Rule { Vec::new() } else { vec![text] }, shape, deep: 0 }
    }

    pub fn table(wide: usize, rows: usize) -> Block {
        Block { id: 0, shape: Shape::Table { wide, head: true }, deep: 0, texts: vec![Text::default(); wide * rows] }
    }

    pub fn is_empty(&self) -> bool {
        self.shape.flows() && self.texts[0].is_empty()
    }
}

/// A state of what is written. Always ends with a line one can write in.
#[derive(Clone, Debug, PartialEq)]
pub struct Doc {
    blocks: Vec<Rc<Block>>,
    next: u64,
}

impl Default for Doc {
    fn default() -> Doc {
        Doc::new(Vec::new())
    }
}

impl Doc {
    pub fn new(blocks: Vec<Block>) -> Doc {
        let mut doc = Doc { blocks: Vec::new(), next: 1 };
        doc.blocks = blocks.into_iter().map(|block| doc.fresh(block)).collect();
        doc.close();
        doc
    }

    pub fn blocks(&self) -> &[Rc<Block>] {
        &self.blocks
    }

    fn fresh(&mut self, block: Block) -> Rc<Block> {
        let id = self.next;
        self.next += 1;
        Rc::new(Block { id, ..block })
    }

    fn close(&mut self) {
        // There is a way out of a code too.
        if self.blocks.last().is_none_or(|last| !last.shape.flows() || matches!(last.shape, Shape::Code(_))) {
            let last = self.fresh(Block::new(Shape::Plain, Text::default()));
            self.blocks.push(last);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.len() == 1 && self.blocks[0].is_empty() && self.blocks[0].shape == Shape::Plain
    }

    // ---- places ---------------------------------------------------------------

    /// The block of a line, and which of its texts the line is.
    pub fn at(&self, line: usize) -> Option<(usize, usize)> {
        let mut first = 0;
        self.blocks.iter().enumerate().find_map(|(nth, block)| {
            let own = line.checked_sub(first).filter(|part| *part < block.texts.len());
            first += block.texts.len();
            own.map(|part| (nth, part))
        })
    }

    pub fn first_line(&self, nth: usize) -> usize {
        self.blocks[..nth].iter().map(|block| block.texts.len()).sum()
    }

    pub fn lines(&self) -> usize {
        self.first_line(self.blocks.len())
    }

    pub fn text(&self, line: usize) -> Option<&Text> {
        self.at(line).map(|(nth, part)| &self.blocks[nth].texts[part])
    }

    pub fn block_at(&self, line: usize) -> Option<&Rc<Block>> {
        self.at(line).map(|(nth, _)| &self.blocks[nth])
    }

    pub fn nth(&self, id: u64) -> Option<usize> {
        self.blocks.iter().position(|block| block.id == id)
    }

    pub fn end(&self) -> Caret {
        let line = self.lines() - 1;
        Caret { line, at: self.text(line).map_or(0, Text::len) }
    }

    /// The nearest place that is there.
    pub fn inside(&self, spot: Caret) -> Caret {
        match self.text(spot.line) {
            Some(text) => Caret { at: spot.at.min(text.len()), ..spot },
            None => self.end(),
        }
    }

    fn change(&mut self, nth: usize) -> &mut Block {
        Rc::make_mut(&mut self.blocks[nth])
    }

    fn text_mut(&mut self, line: usize) -> Option<&mut Text> {
        let (nth, part) = self.at(line)?;
        Some(&mut self.change(nth).texts[part])
    }

    fn part(&self, line: usize, from: usize, to: usize) -> Text {
        self.text(line).map(|text| text.part(from, to)).unwrap_or_default()
    }

    fn blocks_of(&self, from: Caret, to: Caret) -> RangeInclusive<usize> {
        let nth = |line| self.at(line).map_or(self.blocks.len() - 1, |(nth, _)| nth);
        nth(from.line)..=nth(to.line)
    }

    // ---- writing ----------------------------------------------------------------

    pub fn put(&mut self, from: Caret, to: Caret, with: Text) -> Caret {
        let spot = self.erase(from, to);
        let long = with.len();
        if let Some(text) = self.text_mut(spot.line) {
            text.splice(spot.at, spot.at, with);
        }
        Caret { at: spot.at + long, ..spot }
    }

    /// Takes away what is between, and joins the two ends when they can be joined.
    pub fn erase(&mut self, from: Caret, to: Caret) -> Caret {
        if from >= to {
            return from;
        }
        if from.line == to.line {
            if let Some(text) = self.text_mut(from.line) {
                text.splice(from.at, to.at, Text::default());
            }
            return from;
        }
        let (Some((first, first_part)), Some((last, last_part))) = (self.at(from.line), self.at(to.line)) else { return from };
        let tail = self.part(to.line, to.at, usize::MAX);
        let part = self.part(from.line, 0, from.at);
        if first == last {
            // Cells of a table lose what is in them; the table stays.
            let texts = &mut self.change(first).texts;
            texts[first_part] = part;
            texts[last_part] = tail;
            texts[first_part + 1..last_part].fill(Text::default());
            return from;
        }
        let joins = self.blocks[first].shape.flows() && self.blocks[last].shape.flows();
        let own = &mut self.change(first).texts;
        own[first_part] = part;
        own[first_part + 1..].fill(Text::default());
        if joins {
            own[first_part].join(tail);
        } else {
            let own = &mut self.change(last).texts;
            own[last_part] = tail;
            own[..last_part].fill(Text::default());
        }
        self.blocks.drain(first + 1..if joins { last + 1 } else { last });
        self.close();
        from
    }

    /// Enter.
    pub fn split(&mut self, at: Caret) -> Caret {
        let Some((nth, part)) = self.at(at.line) else { return at };
        let block = self.blocks[nth].clone();
        let text = &block.texts[part];
        let after = |doc: &mut Doc, new: Block| {
            let new = doc.fresh(new);
            doc.blocks.insert(nth + 1, new);
            Caret { line: at.line + block.texts.len() - part, at: 0 }
        };
        match &block.shape {
            Shape::Table { .. } => self.put(at, at, Text::plain("\n")),
            Shape::Picture { .. } => after(self, Block::new(Shape::Plain, Text::default())),
            Shape::Code(_) => {
                let says = text.says();
                if at.at == text.len() && (says.ends_with("\n\n") || says == "\n") {
                    // A second empty line leaves the code.
                    let long = text.len();
                    self.change(nth).texts[0].splice(long - 1, long, Text::default());
                    if self.blocks.get(nth + 1).is_some_and(|next| next.is_empty()) {
                        return Caret { line: at.line + 1, at: 0 };
                    }
                    return after(self, Block::new(Shape::Plain, Text::default()));
                }
                let before: String = says.chars().take(at.at).collect();
                let line = before.rsplit('\n').next().unwrap_or("");
                let margin: String = line.chars().take_while(|letter| matches!(letter, ' ' | '\t')).collect();
                self.put(at, at, Text::plain(&format!("\n{margin}")))
            }
            shape if text.is_empty() && *shape != Shape::Plain => {
                self.out(nth);
                at
            }
            shape => {
                let shape = if let Shape::Task(_) = shape { Shape::Task(false) } else { shape.clone() };
                let is_head = matches!(shape, Shape::Head(_));
                if at.at == 0 && !text.is_empty() {
                    // The letters go down with everything that is theirs.
                    let new = Block { deep: block.deep, ..Block::new(if is_head { Shape::Plain } else { shape }, Text::default()) };
                    let new = self.fresh(new);
                    self.blocks.insert(nth, new);
                    return Caret { line: at.line + 1, at: 0 };
                }
                let right = text.part(at.at, usize::MAX);
                let shape = if is_head && right.is_empty() { Shape::Plain } else { shape };
                let long = text.len();
                self.change(nth).texts[0].splice(at.at, long, Text::default());
                after(self, Block { deep: block.deep, ..Block::new(shape, right) })
            }
        }
    }

    /// One step out of a list, or of whatever the line is.
    fn out(&mut self, nth: usize) {
        let block = self.change(nth);
        if block.shape.is_list() && block.deep > 0 {
            block.deep -= 1;
        } else {
            block.shape = Shape::Plain;
            block.deep = 0;
        }
    }

    /// Backspace at the beginning of a line.
    pub fn back(&mut self, line: usize) -> Caret {
        let here = Caret { line, at: 0 };
        let Some((nth, part)) = self.at(line) else { return here };
        let block = self.blocks[nth].clone();
        match block.shape {
            Shape::Table { .. } if part > 0 => return self.inside(Caret { line: line - 1, at: usize::MAX }),
            Shape::Picture { .. } if block.texts[0].is_empty() => {
                self.blocks.remove(nth);
                self.close();
                return self.inside(here);
            }
            Shape::Plain => {}
            _ if block.shape.flows() => {
                self.out(nth);
                return here;
            }
            _ => {}
        }
        let Some(before) = nth.checked_sub(1) else { return here };
        match &self.blocks[before].shape {
            Shape::Rule => {
                self.blocks.remove(before);
                here
            }
            Shape::Table { .. } | Shape::Picture { .. } => {
                if block.is_empty() && nth + 1 < self.blocks.len() {
                    self.blocks.remove(nth);
                }
                self.inside(Caret { line: line - 1, at: usize::MAX })
            }
            _ if block.shape.flows() => {
                let to = Caret { line: line - 1, at: self.blocks[before].texts[0].len() };
                self.change(before).texts[0].join(block.texts[0].clone());
                self.blocks.remove(nth);
                self.close();
                to
            }
            _ => self.inside(Caret { line: line - 1, at: usize::MAX }),
        }
    }

    /// Delete at the end of a line.
    pub fn ahead(&mut self, line: usize) {
        let Some((nth, _)) = self.at(line) else { return };
        let Some(next) = self.blocks.get(nth + 1).cloned() else { return };
        match next.shape {
            Shape::Rule | Shape::Picture { .. } => {
                self.blocks.remove(nth + 1);
                self.close();
            }
            _ if next.shape.flows() && self.blocks[nth].shape.flows() => {
                self.change(nth).texts[0].join(next.texts[0].clone());
                self.blocks.remove(nth + 1);
                self.close();
            }
            _ => {}
        }
    }

    /// Blocks put into the text; the cursor stands behind the last one.
    pub fn insert(&mut self, at: Caret, blocks: Vec<Block>) -> Caret {
        let Some((nth, _)) = self.at(at.line).filter(|_| !blocks.is_empty()) else { return at };
        let own = self.blocks[nth].clone();
        let one_line = blocks.len() == 1 && blocks[0].shape == Shape::Plain;
        if !own.shape.flows() || matches!(own.shape, Shape::Code(_)) || one_line {
            // A cell and a piece of code take letters only.
            let mut text = Text::default();
            for (nth, block) in blocks.into_iter().enumerate() {
                if nth > 0 {
                    text.join(Text::plain("\n"));
                }
                let says: Vec<Text> = block.texts;
                for (nth, own_text) in says.into_iter().enumerate() {
                    if nth > 0 {
                        text.join(Text::plain("\t"));
                    }
                    text.join(if matches!(own.shape, Shape::Code(_)) { Text::plain(&own_text.says()) } else { own_text });
                }
            }
            return self.put(at, at, text);
        }
        let mut blocks: std::collections::VecDeque<Block> = blocks.into();
        let tail = own.texts[0].part(at.at, usize::MAX);
        let long = own.texts[0].len();
        self.change(nth).texts[0].splice(at.at, long, Text::default());
        let mut to = nth + 1;
        if at.at == 0 {
            self.blocks.remove(nth);
            to = nth;
        } else if blocks.front().is_some_and(|first| first.shape == Shape::Plain) {
            let first = blocks.pop_front().expect("it was there");
            self.change(nth).texts[0].join(first.texts.into_iter().next().unwrap_or_default());
        }
        for block in blocks {
            let block = self.fresh(block);
            self.blocks.insert(to, block);
            to += 1;
        }
        // What stood behind the cursor stands behind what was put in.
        let last = to - 1;
        if self.blocks[last].shape.flows() && !matches!(self.blocks[last].shape, Shape::Code(_)) {
            let spot = Caret { line: self.first_line(last), at: self.blocks[last].texts[0].len() };
            self.change(last).texts[0].join(tail);
            return spot;
        }
        if !tail.is_empty() || to == self.blocks.len() || !self.blocks[to].shape.flows() {
            let tail = self.fresh(Block::new(Shape::Plain, tail));
            self.blocks.insert(to, tail);
        }
        Caret { line: self.first_line(to), at: 0 }
    }

    // ---- looks --------------------------------------------------------------------

    /// The letters between, line by line.
    fn spans(&self, from: Caret, to: Caret) -> Vec<(usize, usize, usize)> {
        (from.line..=to.line)
            .filter_map(|line| {
                let long = self.text(line)?.len();
                let (a, b) = (if line == from.line { from.at.min(long) } else { 0 }, if line == to.line { to.at.min(long) } else { long });
                (a < b).then_some((line, a, b))
            })
            .collect()
    }

    pub fn every(&self, from: Caret, to: Caret, look: Look) -> bool {
        let spans = self.spans(from, to);
        !spans.is_empty() && spans.iter().all(|(line, a, b)| self.text(*line).is_some_and(|text| text.every(*a, *b, look)))
    }

    /// Everything gets the look, unless everything has it: then it goes.
    pub fn paint(&mut self, from: Caret, to: Caret, look: Look) {
        let on = !self.every(from, to, look);
        for (line, a, b) in self.spans(from, to) {
            if self.block_at(line).is_some_and(|block| matches!(block.shape, Shape::Code(_))) {
                continue;
            }
            if let Some(text) = self.text_mut(line) {
                text.paint(a, b, |piece| piece.look = piece.look.with(look, on));
            }
        }
    }

    pub fn link(&mut self, from: Caret, to: Caret, address: Option<Str>) {
        for (line, a, b) in self.spans(from, to) {
            if let Some(text) = self.text_mut(line) {
                text.paint(a, b, |piece| piece.link = address.clone());
            }
        }
    }

    // ---- shapes -------------------------------------------------------------------

    /// All lines between become this; when they all are this already, plain ones.
    /// The two places go with their letters.
    pub fn shape(&mut self, from: Caret, to: Caret, shape: &Shape) -> (Caret, Caret) {
        let all = self.blocks_of(from, to);
        let flowing: Vec<usize> = all.clone().filter(|nth| self.blocks[*nth].shape.flows()).collect();
        let (Some(first), Some(last)) = (flowing.first().copied(), flowing.last().copied()) else { return (from, to) };
        let is_all = flowing.iter().all(|nth| self.blocks[*nth].shape.is_like(shape));
        let shape = if is_all { Shape::Plain } else { shape.clone() };
        let was_code = flowing.iter().any(|nth| matches!(self.blocks[*nth].shape, Shape::Code(_)));
        let to_code = matches!(shape, Shape::Code(_));
        if !(was_code || (to_code && flowing.len() == all.clone().count())) {
            for nth in flowing {
                let block = self.change(nth);
                block.deep = if shape.is_list() && block.shape.is_list() { block.deep } else { 0 };
                block.shape = shape.clone();
                if to_code {
                    block.texts[0] = Text::plain(&block.texts[0].says());
                }
            }
            return (from, to);
        }
        // Lines of code are blocks outside of it, and the other way round.
        let first_line = self.first_line(first);
        let lines: Vec<Text> = self.blocks[first..=last]
            .iter()
            .flat_map(|block| {
                let text = block.texts[0].clone();
                let says = text.says();
                let mut begin = 0;
                says.split('\n')
                    .map(|line| {
                        let long = line.chars().count();
                        let part = text.part(begin, begin + long);
                        begin += long + 1;
                        part
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        // Places as letters from the beginning of it all; an end of a line is one.
        let before = |spot: Caret| (first_line..spot.line).map(|line| self.text(line).map_or(0, Text::len) + 1).sum::<usize>() + spot.at;
        let (a, b) = (before(from), before(to));
        let id = self.blocks[first].id;
        let blocks: Vec<Block> = if to_code {
            vec![Block::new(shape, Text::plain(&lines.iter().map(Text::says).collect::<Vec<_>>().join("\n")))]
        } else {
            lines.into_iter().map(|line| Block::new(shape.clone(), line)).collect()
        };
        let many = blocks.len();
        let blocks: Vec<Rc<Block>> = blocks.into_iter().enumerate().map(|(nth, block)| if nth == 0 { Rc::new(Block { id, ..block }) } else { self.fresh(block) }).collect();
        self.blocks.splice(first..=last, blocks);
        let place = |mut letters: usize| {
            for line in first_line..first_line + many {
                let long = self.text(line).map_or(0, Text::len);
                if letters <= long {
                    return Caret { line, at: letters };
                }
                letters -= long + 1;
            }
            self.inside(Caret { line: first_line + many - 1, at: usize::MAX })
        };
        let places = (place(a), place(b));
        self.close();
        places
    }

    /// The line is this now, and loses the letters that said so.
    pub fn become_shape(&mut self, line: usize, shape: Shape, letters: usize) {
        if let Some((nth, _)) = self.at(line) {
            let block = self.change(nth);
            block.shape = shape;
            block.texts[0].splice(0, letters, Text::default());
        }
        self.close();
    }

    /// Puts a block that is not a line after this one, or in the place of an empty
    /// one. Says where to write next.
    pub fn place(&mut self, line: usize, block: Block) -> Caret {
        let Some((nth, _)) = self.at(line) else { return self.end() };
        let writes = matches!(block.shape, Shape::Table { .. });
        let block = self.fresh(block);
        let at = if self.blocks[nth].is_empty() { nth } else { nth + 1 };
        if at == nth {
            self.blocks[nth] = block;
        } else {
            self.blocks.insert(at, block);
        }
        self.close();
        if !writes && !self.blocks.get(at + 1).is_some_and(|next| next.shape.flows()) {
            let line = self.fresh(Block::new(Shape::Plain, Text::default()));
            self.blocks.insert(at + 1, line);
        }
        Caret { line: self.first_line(if writes { at } else { at + 1 }), at: 0 }
    }

    pub fn indent(&mut self, from: Caret, to: Caret, deeper: bool) -> bool {
        let mut moved = false;
        for nth in self.blocks_of(from, to) {
            if !self.blocks[nth].shape.is_list() {
                continue;
            }
            let deep = self.blocks[nth].deep;
            // A list goes one step deeper than what it hangs on.
            let most = nth.checked_sub(1).map(|before| &self.blocks[before]).filter(|before| before.shape.is_list()).map_or(0, |before| before.deep + 1).min(DEEPEST);
            let new = if deeper { (deep + 1).min(most).max(deep) } else { deep.saturating_sub(1) };
            if new != deep {
                self.change(nth).deep = new;
                moved = true;
            }
        }
        moved
    }

    pub fn tick(&mut self, id: u64) {
        if let Some(nth) = self.nth(id) {
            if let Shape::Task(done) = &mut self.change(nth).shape {
                *done = !*done;
            }
        }
    }

    /// The numbers of counted lines; nothing for the others.
    pub fn numbers(&self) -> Vec<Option<u32>> {
        let mut counts = [0u32; DEEPEST as usize + 1];
        self.blocks
            .iter()
            .map(|block| {
                let deep = usize::from(block.deep);
                let keeps = if block.shape.is_list() { deep + 1 } else { 0 };
                counts[keeps..].fill(0);
                if block.shape != Shape::Count {
                    counts[deep] = 0;
                    return None;
                }
                counts[deep] += 1;
                Some(counts[deep])
            })
            .collect()
    }

    // ---- whole blocks ---------------------------------------------------------------

    /// Takes the block to another place; `to` counts the blocks without it.
    pub fn carry(&mut self, id: u64, to: usize) {
        if let Some(nth) = self.nth(id) {
            let block = self.blocks.remove(nth);
            self.blocks.insert(to.min(self.blocks.len()), block);
            self.close();
        }
    }

    pub fn double(&mut self, id: u64) {
        if let Some(nth) = self.nth(id) {
            let twin = Block::clone(&self.blocks[nth]);
            let twin = self.fresh(twin);
            self.blocks.insert(nth + 1, twin);
        }
    }

    pub fn remove(&mut self, id: u64) -> Caret {
        let nth = self.nth(id).unwrap_or(0);
        self.blocks.remove(nth);
        self.close();
        let line = self.first_line(nth.min(self.blocks.len() - 1));
        self.inside(Caret { line, at: 0 })
    }

    // ---- tables ---------------------------------------------------------------------

    /// A picture has another address now.
    pub fn readdress(&mut self, had: &str, now: &Str) {
        for nth in 0..self.blocks.len() {
            if matches!(&self.blocks[nth].shape, Shape::Picture { src, .. } if &**src == had) {
                if let Shape::Picture { src, .. } = &mut self.change(nth).shape {
                    *src = now.clone();
                }
            }
        }
    }

    /// Which row and column the line is in.
    pub fn cell(&self, line: usize) -> Option<(usize, usize, usize)> {
        let (nth, part) = self.at(line)?;
        match self.blocks[nth].shape {
            Shape::Table { wide, .. } => Some((nth, part / wide, part % wide)),
            _ => None,
        }
    }

    /// The table changes, and the cursor stays in the cell nearest to where it was.
    pub fn table(&mut self, line: usize, change: Cells) -> Caret {
        let here = Caret { line, at: 0 };
        let Some((nth, row, col)) = self.cell(line) else { return here };
        let first = self.first_line(nth);
        let block = self.change(nth);
        let Shape::Table { wide, head } = &mut block.shape else { return here };
        let rows = block.texts.len() / *wide;
        let (mut row, mut col) = (row, col);
        match change {
            Cells::AddRow => {
                let at = (row + 1) * *wide;
                block.texts.splice(at..at, vec![Text::default(); *wide]);
                row += 1;
                col = 0;
            }
            Cells::AddColumn => {
                for own in (0..rows).rev() {
                    block.texts.insert(own * *wide + col + 1, Text::default());
                }
                *wide += 1;
                col += 1;
            }
            Cells::Head => *head = !*head,
            Cells::DropRow if rows > 1 => {
                block.texts.drain(row * *wide..(row + 1) * *wide);
                row = row.min(rows - 2);
            }
            Cells::DropColumn if *wide > 1 => {
                for own in (0..rows).rev() {
                    block.texts.remove(own * *wide + col);
                }
                *wide -= 1;
                col = col.min(*wide - 1);
            }
            Cells::DropRow | Cells::DropColumn => {
                let id = block.id;
                return self.remove(id);
            }
        }
        let wide = *wide;
        Caret { line: first + row * wide + col, at: 0 }
    }

    // ---- reading --------------------------------------------------------------------

    pub fn words(&self) -> usize {
        self.blocks.iter().flat_map(|block| &block.texts).map(|text| text.says().split(char::is_whitespace).filter(|word| word.contains(char::is_alphanumeric)).count()).sum()
    }

    /// What is between, as blocks of its own.
    pub fn taken(&self, from: Caret, to: Caret) -> Vec<Block> {
        if from.line == to.line {
            return vec![Block::new(if self.block_at(from.line).is_some_and(|own| matches!(own.shape, Shape::Code(_))) { self.block_at(from.line).expect("it is there").shape.clone() } else { Shape::Plain }, self.part(from.line, from.at, to.at))];
        }
        self.blocks_of(from, to)
            .map(|nth| {
                let block = &self.blocks[nth];
                let first = self.first_line(nth);
                let texts = (0..block.texts.len()).map(|part| {
                    let line = first + part;
                    let (a, b) = (if line == from.line { from.at } else { 0 }, if line == to.line { to.at } else { usize::MAX });
                    if line < from.line || line > to.line { Text::default() } else { block.texts[part].part(a, b) }
                });
                Block { texts: texts.collect(), ..Block::clone(block) }
            })
            .collect()
    }
}

/// What can be done to a table around one of its cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cells {
    AddRow,
    AddColumn,
    DropRow,
    DropColumn,
    Head,
}
