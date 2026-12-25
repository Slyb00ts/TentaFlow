// =============================================================================
// File: tentaflow-view/src/files.rs
// Purpose: Files a person gives: the place to drop or choose them, and the list
//          of what is on its way. The control decides what is taken, in what
//          order it goes and what is said about it; the bytes are carried by the
//          owner, who gets `send` with a ticket and answers with `Went`.
// =============================================================================

use std::rc::Rc;

use crate::data::{Taken, Tone, Value, Wants};
use crate::locale::Locale;
use crate::node::{boxed, icon, text, Kind, Node, On, Phase, Str};
use crate::parts::{self, Button, Weight};
use crate::run::{Control, Cx, Effect};

/// Longer lists show this many, the ones that matter first.
const SHOWN: usize = 60;
/// From this many files on, one line says how all of them are doing.
const SUMMED: usize = 4;
/// How long a line that leaves the list takes to close; `--tf-calm` and a bit.
const LEAVE_MS: u32 = 260;
/// The speed is worked out over at least this time, so it can be read.
const SPEED_MS: f64 = 500.0;

/// The picture of a file, by the end of its name.
pub fn glyph(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("").to_lowercase().as_str() {
        "csv" | "tsv" | "xls" | "xlsx" | "ods" | "parquet" => "table",
        "json" | "xml" | "yaml" | "yml" | "toml" | "py" | "rs" | "js" | "sql" | "sh" => "file-code",
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "tif" | "tiff" | "dcm" => "image",
        "safetensors" | "gguf" | "onnx" | "pt" | "bin" => "model",
        "zip" | "tar" | "gz" | "zst" | "7z" => "package",
        "mp3" | "wav" | "ogg" | "m4a" | "flac" => "speaker",
        "mp4" | "mov" | "mkv" | "webm" => "video",
        "pem" | "crt" | "key" | "p12" => "key",
        "pdf" | "doc" | "docx" | "txt" | "md" | "odt" => "file-text",
        _ => "file",
    }
}

/// The place where files are dropped, or chosen after a press.
pub struct Drop<'a> {
    pub wants: &'a Wants,
    pub label: Str,
    pub about: Str,
    /// Files are held over it right now.
    pub over: bool,
    /// One line, for a form.
    pub small: bool,
    pub wrong: bool,
}

impl Drop<'_> {
    pub fn node<M: 'static>(self, locale: &Locale, held: impl Fn(bool) -> M + 'static, take: impl Fn(Vec<Taken>) -> M + 'static) -> Node<M> {
        let class = format!("tv-drop{}{}{}", if self.small { " is-small" } else { "" }, if self.over { " is-over" } else { "" }, if self.wrong { " is-wrong" } else { "" });
        let words = boxed("tv-drop__words")
            .child(text("tv-drop__title", if self.over { locale.t("files.let").into() } else { self.label }))
            .maybe((!self.about.is_empty()).then(|| text("tv-drop__about", self.about)));
        taking(Node::new(Kind::Button, class), self.wants, held, take).child(icon(if self.wants.pictures { "image" } else if self.wants.folder { "folder" } else { "upload" })).child(words)
    }
}

/// Makes the node take files; a button also opens the window to choose them.
pub fn taking<M: 'static>(node: Node<M>, wants: &Wants, held: impl Fn(bool) -> M + 'static, take: impl Fn(Vec<Taken>) -> M + 'static) -> Node<M> {
    let accept = if wants.offers.is_empty() { wants.ends.iter().map(|end| format!(".{end}")).collect::<Vec<_>>().join(",") } else { wants.offers.to_string() };
    node.attr("accept", accept)
        .attr_if(wants.many, "many", "")
        .attr_if(wants.folder, "folder", "")
        .on(On::Files, move |event| {
            Some(match event.phase {
                Phase::End => take(event.files.clone()),
                phase => held(phase != Phase::Cancel),
            })
        })
}

/// Letters of a name of a file that stay at its end when it is cut.
const TAIL: usize = 9;

/// A name of a file that gives way in the middle, so its end is always seen.
pub fn clipped<M: 'static>(name: &str) -> Node<M> {
    let cut = name.char_indices().rev().nth(TAIL - 1).map_or(0, |(at, _)| at);
    boxed("tv-clipped").child(text("tv-clipped__head", &name[..cut])).child(text("tv-clipped__tail", &name[cut..]))
}

/// What stands in a file that is a text, to be read in a window.
pub fn reading<M: 'static>(name: &str, about: String, says: &str) -> Node<M> {
    boxed("tv-reading")
        .attr("tabindex", "0")
        .attr("role", "region")
        .attr("aria-label", name)
        .child(text("tv-reading__name", name))
        .maybe((!about.is_empty()).then(|| text("tv-reading__about", about)))
        .child(text("tv-reading__text", says))
}

/// A small picture of the file itself, or of its kind.
pub fn face<M: 'static>(file: &Taken, tone: Tone) -> Node<M> {
    match &file.picture {
        Some(address) => boxed("tv-tile is-picture").child(Node::new(Kind::Picture, "").attr("src", address.clone()).attr("alt", "")),
        None => parts::tile(glyph(&file.name), tone, ""),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Waiting,
    Sending,
    /// All of it is there; it is being looked at.
    Checking,
    Done,
    /// `again`: it may work the next time.
    Failed { why: Str, again: bool },
}

/// What the owner says about a file on its way.
#[derive(Clone, Debug, PartialEq)]
pub enum Went {
    /// Bytes sent so far.
    Sent(f64),
    Checking,
    /// With a few words about it, `41 208 wierszy`, or without.
    Done(Str),
    Failed(Str),
}

struct Line {
    id: u64,
    file: Rc<Taken>,
    stage: Stage,
    sent: f64,
    speed: f64,
    /// When the speed was worked out, and what was sent by then.
    since: (f64, f64),
    note: Str,
    leaves: bool,
}

#[derive(Clone, Debug)]
pub enum FilesMsg {
    Held(bool),
    Take(Vec<Taken>),
    Went(u64, Went),
    /// The owner does not take it after all, and says why in his own place.
    Refuse(u64),
    /// Out of the list; what is on its way is stopped.
    Drop(u64),
    DropAll,
    Again(u64),
    Left,
}

pub struct Files {
    wants: Wants,
    locale: Locale,
    label: Str,
    about: Str,
    /// How many go at the same time.
    at_once: usize,
    held: bool,
    lines: Vec<Line>,
    next: u64,
    /// Why something was not taken at all.
    refused: Option<Str>,
}

impl Files {
    pub fn new(wants: Wants, locale: Locale) -> Files {
        let label = locale.t(if wants.folder { "files.drop.folder" } else if wants.many { "files.drop.many" } else { "files.drop" });
        let about = locale.wants(&wants);
        Files { label: label.into(), about: about.into(), wants, locale, at_once: 2, held: false, lines: Vec::new(), next: 0, refused: None }
    }

    pub fn label(mut self, label: &str) -> Files {
        self.label = label.into();
        self
    }

    pub fn about(mut self, about: &str) -> Files {
        self.about = about.into();
        self
    }

    pub fn at_once(mut self, many: usize) -> Files {
        self.at_once = many.max(1);
        self
    }

    /// A file that is on the list already, when the screen opens again in the
    /// middle of sending.
    pub fn with(mut self, file: Taken, stage: Stage, sent: f64, note: &str) -> Files {
        self.next += 1;
        let sent = if matches!(stage, Stage::Done | Stage::Checking) { file.size } else { sent };
        self.lines.push(Line { id: self.next, file: Rc::new(file), stage, sent, speed: 0.0, since: (self.locale.present().unwrap_or(0) as f64, sent), note: note.into(), leaves: false });
        self
    }

    /// Files are held over the place for them.
    pub fn is_held(&self) -> bool {
        self.held
    }

    /// Nothing was added, and nothing has to be said about what could not be.
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty() && self.refused.is_none()
    }

    /// An empty one that takes the same files.
    pub fn another(&self) -> Files {
        Files { at_once: self.at_once, label: self.label.clone(), about: self.about.clone(), ..Files::new(self.wants.clone(), self.locale.clone()) }
    }

    pub fn wanted(&self) -> &Wants {
        &self.wants
    }

    /// Nothing is on its way and nothing waits.
    pub fn is_quiet(&self) -> bool {
        !self.lines.iter().any(|line| matches!(line.stage, Stage::Waiting | Stage::Sending | Stage::Checking))
    }

    /// Files that arrived, in the order they stand.
    pub fn arrived(&self) -> impl Iterator<Item = &Rc<Taken>> {
        self.lines.iter().filter(|line| line.stage == Stage::Done && !line.leaves).map(|line| &line.file)
    }

    fn take(&mut self, files: Vec<Taken>, cx: &mut Cx<FilesMsg>) {
        self.held = false;
        self.refused = None;
        let taken = files.len();
        for (at, file) in files.into_iter().enumerate() {
            if !self.wants.many && at > 0 {
                self.refused = Some(self.locale.t("files.only.one").into());
                cx.effects.push(Effect::Forget(file.ticket));
                continue;
            }
            let stage = match self.wants.refuses(&file) {
                // In a folder there is always something else too; it stays out.
                Some(_) if self.wants.folder && taken > 1 => {
                    cx.effects.push(Effect::Forget(file.ticket));
                    continue;
                }
                Some(why) => Stage::Failed { why: self.locale.unwanted(why, &self.wants, &file).into(), again: false },
                None => Stage::Waiting,
            };
            self.next += 1;
            self.lines.push(Line { id: self.next, file: Rc::new(file), stage, sent: 0.0, speed: 0.0, since: (0.0, 0.0), note: "".into(), leaves: false });
        }
        if taken > 0 && self.lines.is_empty() {
            self.refused = Some(self.locale.t("files.none").into());
        }
        self.go_on(cx);
    }

    /// The next ones go as soon as there is room for them.
    fn go_on(&mut self, cx: &mut Cx<FilesMsg>) {
        let mut on_way = self.lines.iter().filter(|line| line.stage == Stage::Sending).count();
        let now = self.locale.present().unwrap_or(0) as f64;
        for line in &mut self.lines {
            if on_way >= self.at_once {
                break;
            }
            if line.stage == Stage::Waiting && !line.leaves {
                line.stage = Stage::Sending;
                line.since = (now, 0.0);
                (line.sent, line.speed) = (0.0, 0.0);
                on_way += 1;
                cx.emit("send", vec![
                    ("id".into(), Value::Number(line.id as f64)),
                    ("ticket".into(), Value::Number(f64::from(line.file.ticket))),
                    ("name".into(), Value::Text(line.file.name.clone())),
                    ("path".into(), Value::Text(line.file.path.clone())),
                    ("size".into(), Value::Number(line.file.size)),
                ]);
            }
        }
    }

    fn went(&mut self, id: u64, went: Went, cx: &mut Cx<FilesMsg>) {
        let now = self.locale.present().unwrap_or(0) as f64;
        let Some(line) = self.lines.iter_mut().find(|line| line.id == id && !line.leaves) else { return };
        match went {
            Went::Sent(bytes) => {
                line.sent = bytes.min(line.file.size);
                let (time, way) = (now - line.since.0, line.sent - line.since.1);
                if time >= SPEED_MS {
                    let speed = way / time * 1000.0;
                    line.speed = if line.speed == 0.0 { speed } else { line.speed * 0.6 + speed * 0.4 };
                    line.since = (now, line.sent);
                }
                return;
            }
            Went::Checking => {
                line.stage = Stage::Checking;
                line.sent = line.file.size;
            }
            Went::Done(note) => {
                line.stage = Stage::Done;
                line.sent = line.file.size;
                line.note = note;
            }
            Went::Failed(why) => line.stage = Stage::Failed { why, again: true },
        }
        self.go_on(cx);
        if self.is_quiet() {
            cx.emit("quiet", Vec::new());
        }
    }

    fn drop(&mut self, which: impl Fn(&Line) -> bool, cx: &mut Cx<FilesMsg>) {
        for line in self.lines.iter_mut().filter(|line| !line.leaves && which(line)) {
            line.leaves = true;
            let name = if matches!(line.stage, Stage::Sending | Stage::Checking) { "stop" } else { "remove" };
            if line.stage != Stage::Waiting && !matches!(line.stage, Stage::Failed { again: false, .. }) {
                cx.emit(name, vec![("id".into(), Value::Number(line.id as f64))]);
            }
            // What was stopped does not keep others waiting.
            line.stage = Stage::Done;
            cx.effects.push(Effect::Forget(line.file.ticket));
        }
        cx.after(LEAVE_MS, FilesMsg::Left);
        self.go_on(cx);
    }

    // ---- view -----------------------------------------------------------------

    fn says(&self, line: &Line) -> (Str, bool) {
        let l = &self.locale;
        let size = l.bytes(line.file.size);
        let says = match &line.stage {
            Stage::Failed { why, .. } => return (why.clone(), true),
            Stage::Waiting => format!("{size} · {}", l.t("files.waiting")),
            Stage::Checking => format!("{size} · {}", l.t("files.checking")),
            Stage::Done if line.note.is_empty() => size,
            Stage::Done => format!("{size} · {}", line.note),
            Stage::Sending => self.on_way(line.sent, line.file.size, line.speed),
        };
        (says.into(), false)
    }

    /// `31 MB z 48 MB · 3,2 MB/s · zostało 5 s`
    fn on_way(&self, sent: f64, size: f64, speed: f64) -> String {
        let l = &self.locale;
        let mut says = l.with("files.of", &[&l.bytes(sent), &l.bytes(size)]);
        if speed > 0.0 {
            // Tenths of a second would only flicker.
            let left = ((size - sent) / speed).ceil().max(1.0) * 1000.0;
            let left = if left < 60_000.0 { format!("{}\u{a0}s", left / 1000.0) } else { l.length(left) };
            says.push_str(&format!(" · {}/s · {}", l.bytes(speed), l.with("files.left", &[&left])));
        }
        says
    }

    fn line(&self, line: &Line) -> Node<FilesMsg> {
        let t = |key| self.locale.t(key);
        let id = line.id;
        let (says, wrong) = self.says(line);
        let tone = match line.stage {
            Stage::Waiting => Tone::Plain,
            Stage::Sending | Stage::Checking => Tone::Accent,
            Stage::Done => Tone::Good,
            Stage::Failed { .. } => Tone::Bad,
        };
        let going = matches!(line.stage, Stage::Sending | Stage::Checking);
        let does = |glyph, says, message| Button::new(says).icon(glyph).bare().small().weight(Weight::Quiet).sends(message);
        let again = matches!(line.stage, Stage::Failed { again: true, .. }).then(|| does("refresh", t("files.again"), FilesMsg::Again(id)));
        let out = if going || line.stage == Stage::Waiting { does("x", t("files.stop"), FilesMsg::Drop(id)) } else { does("trash", t("remove"), FilesMsg::Drop(id)) };
        // The address in the folder says more than the name alone.
        let name = if line.file.path.is_empty() { line.file.name.clone() } else { line.file.path.clone() };
        let bar = boxed(match line.stage {
            Stage::Sending => "tv-upload__bar",
            Stage::Checking => "tv-upload__bar is-busy",
            _ => "tv-upload__bar is-over",
        })
        .child(parts::progress(line.sent / line.file.size.max(1.0), Tone::Accent, name.clone()));
        boxed(if line.leaves { "tv-upload is-gone" } else { "tv-upload" }).key(id).attr("role", "listitem").child(
            boxed("tv-upload__in").child(
                boxed("tv-upload__line")
                    .child(face(&line.file, tone))
                    .child(
                        boxed("tv-upload__words")
                            .child(text("tv-upload__name", name))
                            .child(text(if wrong { "tv-upload__says is-wrong" } else { "tv-upload__says" }, says).attr_if(wrong, "role", "alert"))
                            .child(bar),
                    )
                    .child(boxed("tv-upload__does").maybe(again).child(out)),
            ),
        )
    }

    /// One line for all: how many arrived, how much is left.
    fn sum(&self) -> Option<Node<FilesMsg>> {
        let l = &self.locale;
        let wanted: Vec<&Line> = self.lines.iter().filter(|line| !line.leaves && !matches!(line.stage, Stage::Failed { again: false, .. })).collect();
        if wanted.len() < SUMMED {
            return None;
        }
        let ready = wanted.iter().filter(|line| line.stage == Stage::Done).count();
        let failed = wanted.iter().filter(|line| matches!(line.stage, Stage::Failed { .. })).count();
        let (sent, size) = wanted.iter().fold((0.0, 0.0), |(sent, size), line| (sent + line.sent, size + line.file.size));
        let speed: f64 = wanted.iter().filter(|line| line.stage == Stage::Sending).map(|line| line.speed).sum();
        let quiet = self.is_quiet();
        let many = l.count("files.count", if quiet { ready } else { wanted.len() });
        let mut says = if quiet { l.bytes(wanted.iter().filter(|line| line.stage == Stage::Done).map(|line| line.file.size).sum()) } else { format!("{} · {}", l.with("files.ready", &[&ready.to_string(), &wanted.len().to_string()]), self.on_way(sent, size, speed)) };
        if failed > 0 {
            says.push_str(&format!(" · {}", l.with("files.failed", &[&failed.to_string()])));
        }
        let tone = if !quiet { Tone::Accent } else if failed > 0 { Tone::Warn } else { Tone::Good };
        Some(
            boxed("tv-upload-sum")
                .attr("role", "status")
                .child(parts::tile(if quiet { "check" } else { "upload" }, tone, ""))
                .child(
                    boxed("tv-upload__words")
                        .child(text("tv-upload__name", l.with(if quiet { "files.sent" } else { "files.sending" }, &[&many])))
                        .child(text("tv-upload__says", says))
                        .child(boxed(if quiet { "tv-upload__bar is-over" } else { "tv-upload__bar" }).child(parts::progress(sent / size.max(1.0), Tone::Accent, l.t("files.sending.all").into()))),
                )
                .child(Button::new(l.t(if quiet { "files.clear" } else { "files.stop.all" })).icon("x").bare().small().weight(Weight::Quiet).sends(FilesMsg::DropAll)),
        )
    }

    /// The files as small pieces in a line, for a place where something else is
    /// written: under a message that is not sent yet.
    pub fn pieces(&self) -> Option<Node<FilesMsg>> {
        if self.lines.is_empty() && self.refused.is_none() {
            return None;
        }
        let pieces = self.lines.iter().map(|line| {
            let id = line.id;
            let share = line.sent / line.file.size.max(1.0);
            let (says, wrong) = match &line.stage {
                Stage::Failed { why, .. } => (why.to_string(), true),
                Stage::Sending => (format!("{:.0}%", share * 100.0), false),
                Stage::Waiting => (self.locale.t("files.waiting").to_owned(), false),
                Stage::Checking => (self.locale.t("files.checking").to_owned(), false),
                Stage::Done => (self.locale.bytes(line.file.size), false),
            };
            let name = if line.file.path.is_empty() { line.file.name.clone() } else { line.file.path.clone() };
            let out = Button::new(self.locale.with("files.out", &[&name])).icon("x").bare().small().weight(Weight::Quiet).sends(FilesMsg::Drop(id));
            let bar = (line.stage == Stage::Sending).then(|| boxed("tv-piece__bar").child(parts::progress(share, Tone::Accent, line.file.name.clone())));
            let class = format!("tv-piece{}{}{}", if line.leaves { " is-gone" } else { "" }, if wrong { " is-wrong" } else { "" }, if line.file.picture.is_some() && !wrong { " is-picture" } else { "" });
            let node = boxed(class).key(id).attr("role", "listitem");
            if let Some(address) = line.file.picture.clone().filter(|_| !wrong) {
                return node.child(boxed("tv-pictured").attr("title", format!("{name} · {says}")).child(Node::new(Kind::Picture, "").attr("src", address).attr("alt", name)).child(out).maybe(bar));
            }
            node.child(
                boxed("tv-filed")
                    .attr("title", format!("{name} · {says}"))
                    .child(icon(glyph(&line.file.name)))
                    .child(clipped(&name))
                    .maybe((line.stage != Stage::Done).then(|| text("tv-piece__says", says)))
                    .maybe(matches!(line.stage, Stage::Failed { again: true, .. }).then(|| Button::new(self.locale.t("files.again")).icon("refresh").bare().small().weight(Weight::Quiet).sends(FilesMsg::Again(id))))
                    .child(out)
                    .maybe(bar),
            )
        });
        Some(
            boxed("tv-pieces")
                .attr("role", "list")
                .all(pieces)
                .maybe(self.refused.clone().map(|says| text("tv-hint is-wrong", says).attr("role", "alert"))),
        )
    }

    /// Gives away what arrived and empties the list: it was sent on.
    pub fn give(&mut self) -> Vec<(u64, Rc<Taken>)> {
        self.refused = None;
        std::mem::take(&mut self.lines).into_iter().filter(|line| line.stage == Stage::Done && !line.leaves).map(|line| (line.id, line.file)).collect()
    }

    /// The ones to look at first when there are too many to show.
    fn shown(&self) -> (Vec<&Line>, usize) {
        if self.lines.len() <= SHOWN {
            return (self.lines.iter().collect(), 0);
        }
        let turn = |line: &Line| match line.stage {
            Stage::Failed { .. } => 0,
            Stage::Sending | Stage::Checking => 1,
            Stage::Waiting => 2,
            Stage::Done => 3,
        };
        let mut order: Vec<usize> = (0..self.lines.len()).collect();
        order.sort_by_key(|at| turn(&self.lines[*at]));
        order.truncate(SHOWN);
        order.sort_unstable();
        (order.into_iter().map(|at| &self.lines[at]).collect(), self.lines.len() - SHOWN)
    }
}

impl Control for Files {
    type Msg = FilesMsg;

    fn view(&self) -> Node<FilesMsg> {
        let l = &self.locale;
        let drop = Drop { wants: &self.wants, label: self.label.clone(), about: self.about.clone(), over: self.held, small: false, wrong: false };
        let (lines, more) = self.shown();
        // Files may be dropped on the list as well.
        taking(boxed("tv-files"), &self.wants, FilesMsg::Held, FilesMsg::Take)
            .child(drop.node(l, FilesMsg::Held, FilesMsg::Take))
            .maybe(self.refused.clone().map(|says| text("tv-hint is-wrong", says).attr("role", "alert")))
            .maybe(self.sum())
            .maybe((!lines.is_empty()).then(|| boxed("tv-uploads").attr("role", "list").all(lines.into_iter().map(|line| self.line(line)))))
            .maybe((more > 0).then(|| text("tv-hint", l.with("files.more", &[&l.count("files.count", more)]))))
    }

    fn update(&mut self, message: FilesMsg, cx: &mut Cx<FilesMsg>) {
        match message {
            FilesMsg::Held(held) => self.held = held,
            FilesMsg::Take(files) => self.take(files, cx),
            FilesMsg::Went(id, went) => self.went(id, went, cx),
            FilesMsg::Drop(id) => self.drop(|line| line.id == id, cx),
            FilesMsg::Refuse(id) => {
                let out = self.lines.iter().position(|line| line.id == id).map(|at| self.lines.remove(at));
                cx.effects.extend(out.map(|line| Effect::Forget(line.file.ticket)));
                self.go_on(cx);
            }
            FilesMsg::DropAll => self.drop(|_| true, cx),
            FilesMsg::Again(id) => {
                if let Some(line) = self.lines.iter_mut().find(|line| line.id == id) {
                    line.stage = Stage::Waiting;
                    line.sent = 0.0;
                }
                self.go_on(cx);
            }
            FilesMsg::Left => self.lines.retain(|line| !line.leaves),
        }
    }
}
