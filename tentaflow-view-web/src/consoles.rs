// =============================================================================
// File: tentaflow-view-web/src/consoles.rs
// Purpose: The page of the catalogue with what programs write: a terminal with a
//          shell that is played here, the log of a job that goes on, a long one, and
//          a shell that is gone.
// =============================================================================

use tentaflow_view::data::Value;
use tentaflow_view::ink::{Line, Reader};
use tentaflow_view::node::{boxed, Node, Place};
use tentaflow_view::output::{Output, OutputMsg, Stand};
use tentaflow_view::parts::{self, Button};
use tentaflow_view::terminal::{Grid, Shell, Terminal, TerminalMsg};
use tentaflow_view::{Cx, Locale, Nested, Say};

/// 23 December, 6:00 in Warsaw.
const DAY: i64 = 1_798_002_000_000;
const PLAN: [&str; 4] = ["Pobieranie obrazu", "Sprawdzanie plików modelu", "Uruchamianie na karcie", "Próbne pytanie"];
const PROMPT: &str = "\x1b[1;32moperator@serwer-1\x1b[0m:\x1b[1;34m~/kopie\x1b[0m$ ";
const HELP: &str = "Spróbuj: \x1b[36mls\x1b[0m, \x1b[36mkopia --sprawdz\x1b[0m, \x1b[36mkolory\x1b[0m, \x1b[36mtop\x1b[0m, \x1b[36mclear\x1b[0m, \x1b[36mexit\x1b[0m\r\n";
const WORDS: [&str; 6] = ["ls", "kopia --sprawdz", "kolory", "top", "clear", "exit"];
const FILES: &str = "\x1b[1;34mbazy\x1b[0m  \x1b[1;34mobrazy\x1b[0m  dziennik.txt  \x1b[1;32mkopia\x1b[0m  \x1b[1;31mdawki-2026-12.sql.gz\x1b[0m  \x1b[4mprzeczytaj.md\x1b[0m\r\n";

/// A shell nobody runs: it knows a few words and answers like a real one.
struct Played {
    lines: Vec<Line>,
    reader: Reader,
    /// Lines that went over the top edge already.
    past: usize,
    size: (usize, usize),
    revision: u64,
    typed: String,
    at: usize,
    had: Vec<String>,
    back: usize,
    /// What runs now, and how far it is.
    runs: Option<(&'static str, u32)>,
}

impl Played {
    fn new() -> Played {
        Played { lines: Vec::new(), reader: Reader::default(), past: 0, size: (24, 80), revision: 0, typed: String::new(), at: 0, had: Vec::new(), back: 0, runs: None }
    }

    fn write(&mut self, says: &str) {
        self.reader.read(says, 0, &mut self.lines);
    }

    /// The line where a person writes, from its beginning.
    fn prompt(&mut self) {
        let back = self.typed.chars().count() - self.at;
        let says = format!("\r\x1b[K{PROMPT}{}{}", self.typed, if back > 0 { format!("\x1b[{back}D") } else { String::new() });
        self.write(&says);
    }

    fn begins(&mut self) {
        self.write("Ostatnie logowanie: czwartek, 24 grudnia, 13:58\r\n");
        self.write(HELP);
        self.prompt();
    }

    fn shows(&mut self) -> Vec<TerminalMsg> {
        self.revision += 1;
        let (row, column) = self.reader.place();
        let top = (row + 1).max(self.lines.len()).saturating_sub(self.size.0);
        let mut all = Vec::new();
        if top > self.past {
            all.push(TerminalMsg::Past(self.lines[self.past..top].to_vec()));
            self.past = top;
        }
        let live = matches!(self.runs, Some(("top", _)));
        let cursor = (!live).then_some((row - self.past, column));
        let lines = self.lines[self.past.min(self.lines.len())..].iter().cloned().enumerate().collect();
        all.push(TerminalMsg::Shown(Grid { revision: self.revision, rows: self.size.0, columns: self.size.1, cursor, lines, program: false, knows_paste: false }));
        all
    }

    fn clear(&mut self) {
        self.lines.truncate(self.past);
        self.reader.begin(self.past);
    }

    /// `true` when the shell is over.
    fn keys(&mut self, says: &str) -> bool {
        let mut left = says;
        while let Some(letter) = left.chars().next() {
            let rest = &left[letter.len_utf8()..];
            if let Some((name, _)) = self.runs {
                if letter == '\x03' || letter == 'q' && name == "top" {
                    self.runs = None;
                    if name == "top" { self.clear() } else { self.write("^C\r\n") }
                    self.prompt();
                }
                left = rest;
                continue;
            }
            let many = self.typed.chars().count();
            let byte = |own: &str, at: usize| own.char_indices().nth(at).map_or(own.len(), |own| own.0);
            left = rest;
            match letter {
                '\r' => {
                    self.at = many;
                    let typed = std::mem::take(&mut self.typed);
                    self.at = 0;
                    self.write("\r\n");
                    if !typed.trim().is_empty() {
                        self.had.push(typed.clone());
                    }
                    self.back = self.had.len();
                    if self.does(typed.trim()) {
                        return true;
                    }
                }
                '\x7f' | '\x08' if self.at > 0 => {
                    let at = byte(&self.typed, self.at - 1);
                    self.typed.remove(at);
                    self.at -= 1;
                }
                '\x03' => {
                    (self.typed, self.at) = (String::new(), 0);
                    self.write("^C\r\n");
                }
                '\x0c' => {
                    let typed = std::mem::take(&mut self.typed);
                    self.clear();
                    self.typed = typed;
                }
                '\x01' => self.at = 0,
                '\x05' => self.at = many,
                '\x15' => (self.typed, self.at) = (String::new(), 0),
                '\t' => {
                    if let Some(own) = WORDS.iter().find(|own| own.starts_with(&*self.typed) && !self.typed.is_empty()) {
                        (self.typed, self.at) = ((*own).into(), own.chars().count());
                    }
                }
                '\x1b' => {
                    let end = rest.find(|own: char| own.is_ascii_alphabetic() && own != 'O' || own == '~').map_or(rest.len(), |at| at + 1);
                    match rest[..end].chars().last() {
                        Some('A') if self.back > 0 => self.back -= 1,
                        Some('B') if self.back < self.had.len() => self.back += 1,
                        Some('C') => self.at = (self.at + 1).min(many),
                        Some('D') => self.at = self.at.saturating_sub(1),
                        Some('H') => self.at = 0,
                        Some('F') => self.at = many,
                        _ => {}
                    }
                    if matches!(rest[..end].chars().last(), Some('A' | 'B')) {
                        self.typed = self.had.get(self.back).cloned().unwrap_or_default();
                        self.at = self.typed.chars().count();
                    }
                    left = &rest[end..];
                }
                own if !own.is_control() => {
                    let at = byte(&self.typed, self.at);
                    self.typed.insert(at, own);
                    self.at += 1;
                }
                _ => {}
            }
            if self.runs.is_none() {
                self.prompt();
            }
        }
        false
    }

    fn does(&mut self, typed: &str) -> bool {
        match typed {
            "" => {}
            "ls" => self.write(FILES),
            "clear" => self.clear(),
            "exit" => {
                self.write("wylogowano\r\n");
                return true;
            }
            "kolory" => {
                let blocks = |from: u32, to: u32| (from..to).map(|nth| format!("\x1b[48;5;{nth}m  ")).collect::<String>() + "\x1b[0m\r\n";
                self.write(&(blocks(0, 8) + &blocks(8, 16)));
                for row in 0..6 {
                    self.write(&blocks(16 + row * 36, 52 + row * 36));
                }
                self.write(&blocks(232, 256));
                self.write("\x1b[1mgrube\x1b[0m \x1b[2msłabe\x1b[0m \x1b[3mpochyłe\x1b[0m \x1b[4mpodkreślone\x1b[0m \x1b[7modwrócone\x1b[0m \x1b[9mskreślone\x1b[0m 漢字 ąęź\r\n");
            }
            "kopia --sprawdz" => self.runs = Some(("kopia", 0)),
            "top" => {
                self.clear();
                self.runs = Some(("top", 0));
            }
            other => {
                let says = format!("{}: nie znam takiego polecenia\r\n", other.split(' ').next().unwrap_or(other));
                self.write(&says);
            }
        }
        false
    }

    /// Something that runs goes on.
    fn goes(&mut self) -> bool {
        let Some((name, tick)) = self.runs else { return false };
        if name == "kopia" {
            let share = (tick * 3).min(100);
            let full = (share * 30 / 100) as usize;
            let says = format!("\r\x1b[K[\x1b[32m{}\x1b[0m{}] {share:>3}%  {} obiektów", "█".repeat(full), "·".repeat(30 - full), 412 * share);
            self.write(&says);
            if share == 100 {
                self.write("\r\n\x1b[1;32m41 200 obiektów, wszystkie zgodne\x1b[0m\r\n\x1b[90mczas: 4 min 12 s\x1b[0m\r\n");
                self.runs = None;
                self.prompt();
                return true;
            }
        } else {
            let wave = |by: f64| (50.0 + 40.0 * (f64::from(tick) / 5.0 + by).sin()).round();
            self.clear();
            let mut says = format!("\x1b[1mserwer-1\x1b[0m   obciążenie {:.2}   pamięć 41 z 64 GB   (q kończy)\r\n\r\n", 1.0 + wave(0.0) / 60.0);
            for nth in 0..4 {
                let own = wave(f64::from(nth) * 1.3);
                let full = (own / 100.0 * 40.0) as usize;
                says += &format!("  rdzeń {nth} [\x1b[3{}m{}\x1b[0m{}] {own:>3}%\r\n", if own > 75.0 { 1 } else { 2 }, "|".repeat(full), " ".repeat(40 - full));
            }
            says += "\r\n\x1b[7m   PID  KTO         PROC  PAMIĘĆ  CO ROBI                 \x1b[0m\r\n";
            for (pid, who, what) in [(2217, "tentaflow", "serwer programu"), (2240, "postgres", "baza danych"), (3108, "tentaflow", "model asystenta"), (3391, "kopie", "kopia nocna")] {
                says += &format!("{pid:>6}  {who:<10} {:>4}%  {:>4} MB  {what}\r\n", wave(f64::from(pid)) as u32 / 2, pid / 3);
            }
            self.write(&says);
        }
        self.runs = Some((name, tick + 1));
        true
    }
}

/// What the played job does, and how long it waits before that.
enum Act {
    Step(usize),
    Says(String),
    Over(Stand),
}

fn script(fails: bool) -> Vec<(u32, Act)> {
    let mut all = vec![(300, Act::Step(0)), (100, Act::Says("Źródło: \x1b[36mrejestr.szpital.lan/ocena-biopsji:3\x1b[0m\n".into()))];
    let parts = [("warstwa 1/3", 120), ("warstwa 2/3", 860), ("warstwa 3/3", 2300)];
    let says = |share: usize| {
        parts.iter().enumerate().map(|(nth, (name, size))| {
            let own = (share * (4 - nth)).min(100);
            if own == 100 { format!("\x1b[2K{name}  \x1b[32mgotowe\x1b[0m\n") } else { format!("\x1b[2K{name}  \x1b[34m{:<20}\x1b[0m {:>4} z {size} MB\n", "█".repeat(own / 5), size * own / 100) }
        }).collect::<String>()
    };
    all.push((200, Act::Says(says(0))));
    all.extend((1..=25).map(|nth| (90, Act::Says(format!("\x1b[3A{}", says(nth * 2))))));
    all.push((200, Act::Says("Suma kontrolna zgodna\n".into())));
    all.push((300, Act::Step(1)));
    all.extend(["config.json", "tokenizer.json", "model-00001-of-00004.safetensors", "model-00002-of-00004.safetensors", "model-00003-of-00004.safetensors", "model-00004-of-00004.safetensors"].map(|name| (170, Act::Says(format!("{name:<36} \x1b[32mzgodny\x1b[0m\n")))));
    all.push((200, Act::Says("\x1b[33mUwaga: brak pliku README.md, opis modelu będzie pusty\x1b[0m\n".into())));
    all.push((400, Act::Step(2)));
    all.extend((1..=24).map(|nth| (110, Act::Says(format!("INFO  wczytano {nth} z 24 części, zajęte {} MB z 24576 MB\n", 800 + nth * 610)))));
    if fails {
        all.push((500, Act::Says("\x1b[1;31merror: na karcie zabrakło pamięci, potrzeba jeszcze 1 920 MB\x1b[0m\n".into())));
        all.push((250, Act::Over(Stand::Failed("Za mało pamięci na karcie GPU 0".into()))));
        return all;
    }
    all.push((400, Act::Step(3)));
    all.push((300, Act::Says("Pytanie: Czy wycinek zawiera komórki nowotworowe?\n".into())));
    all.push((900, Act::Says("Odpowiedź po \x1b[1m412 ms\x1b[0m, 38 słów\n".into())));
    all.push((500, Act::Over(Stand::Done)));
    all
}

/// Forty thousand lines, a hundred at once.
fn long() -> Vec<String> {
    let line = |nth: u32| match nth % 997 {
            13 => format!("ERROR pracownia {}: nie zapisano obrazu {nth}, ponawiam\n", nth % 7),
            501 => format!("WARN  kolejka ma {} badań\n", nth % 90 + 10),
            _ => format!("INFO  pracownia {}: obraz {nth} zapisany w {} ms\n", nth % 7, 20 + nth * 7 % 130),
    };
    (0..400).map(|part| (part * 100..part * 100 + 100).map(line).collect()).collect()
}

pub struct Consoles {
    shell: Nested<Terminal>,
    played: Played,
    ticks: bool,
    lost: Nested<Terminal>,
    job: Nested<Output>,
    /// What the job still does, the next one last.
    script: Vec<(u32, Act)>,
    fails: bool,
    nth: u32,
    long: Nested<Output>,
    began: bool,
}

#[derive(Clone, Debug)]
pub enum ConsolesMsg {
    Shell(TerminalMsg),
    Lost(TerminalMsg),
    Job(OutputMsg),
    Long(OutputMsg),
    /// The shell answers.
    Opened,
    Tick,
    Next(u32),
    Play { fails: bool },
}

impl Consoles {
    pub fn new(locale: Locale) -> Consoles {
        Consoles {
            shell: Nested::new("shell", Terminal::new(locale.clone(), "serwer-1").says("sesja operatora, zapisywana w dzienniku")),
            played: Played::new(),
            ticks: false,
            lost: Nested::new("lost", Terminal::new(locale.clone(), "serwer-2")),
            job: Nested::new("job", Output::new(locale.clone()).named("Wdrożenie: ocena-biopsji").planned(PLAN)),
            script: Vec::new(),
            fails: false,
            nth: 0,
            long: Nested::new("long", Output::new(locale).named("Zapis obrazów, ostatnia doba")),
            began: false,
        }
    }

    pub fn begin(&mut self, cx: &mut Cx<ConsolesMsg>) {
        if std::mem::replace(&mut self.began, true) {
            cx.draw = false;
            return;
        }
        cx.after(500, ConsolesMsg::Opened);
        let mut gone = Played::new();
        gone.write(&format!("{PROMPT}kopia --sprawdz\r\n[\x1b[32m{}\x1b[0m{}]  60%  24720 obiektów", "█".repeat(18), "·".repeat(12)));
        for message in [TerminalMsg::Shell(Shell::Runs)].into_iter().chain(gone.shows()).chain([TerminalMsg::Shell(Shell::Lost)]) {
            self.lost.update(message, cx, ConsolesMsg::Lost);
        }
        // A line every two seconds and a bit, for a whole day.
        for (nth, says) in long().into_iter().enumerate() {
            self.long.update(OutputMsg::Came { says, at: Some(DAY + nth as i64 * 216_000) }, cx, ConsolesMsg::Long);
        }
        self.long.update(OutputMsg::Over { how: Stand::Done, at: Some(DAY + 86_400_000) }, cx, ConsolesMsg::Long);
        self.update(ConsolesMsg::Play { fails: false }, cx);
    }

    pub fn view(&self) -> Node<ConsolesMsg> {
        let high = |high: f64, node: Node<ConsolesMsg>| boxed("").place(Place::H(high)).child(node);
        let plays = !self.script.is_empty();
        parts::stack([
            high(430.0, self.shell.view(ConsolesMsg::Shell)),
            parts::line([
                Button::new("Uruchom wdrożenie jeszcze raz").icon("play").small().off(plays).sends(ConsolesMsg::Play { fails: false }),
                Button::new("Pokaż takie, które się nie uda").icon("alert").small().off(plays).sends(ConsolesMsg::Play { fails: true }),
            ]),
            high(460.0, self.job.view(ConsolesMsg::Job)),
            parts::split(true, high(320.0, self.long.view(ConsolesMsg::Long)), high(320.0, self.lost.view(ConsolesMsg::Lost))),
        ])
    }

    fn shows(&mut self, cx: &mut Cx<ConsolesMsg>) {
        for message in self.played.shows() {
            self.shell.update(message, cx, ConsolesMsg::Shell);
        }
        if self.played.runs.is_some() && !std::mem::replace(&mut self.ticks, true) {
            cx.after(120, ConsolesMsg::Tick);
        }
    }

    pub fn update(&mut self, message: ConsolesMsg, cx: &mut Cx<ConsolesMsg>) {
        match message {
            ConsolesMsg::Shell(message) => {
                for (name, data) in self.shell.update(message, cx, ConsolesMsg::Shell) {
                    match name {
                        "keys" => {
                            let over = matches!(&data[0].1, Value::Text(says) if self.played.keys(says));
                            self.shows(cx);
                            if over {
                                self.shell.update(TerminalMsg::Shell(Shell::Ended(0)), cx, ConsolesMsg::Shell);
                            }
                            cx.draw = true;
                        }
                        "size" => {
                            let part = |nth: usize| if let Value::Number(own) = data[nth].1 { own as usize } else { 0 };
                            self.played.size = (part(0), part(1));
                            if self.played.revision > 0 {
                                self.shows(cx);
                            }
                            cx.draw = true;
                        }
                        "again" => {
                            let size = self.played.size;
                            self.played = Played { size, ..Played::new() };
                            self.shell.update(TerminalMsg::Shell(Shell::Opens), cx, ConsolesMsg::Shell);
                            cx.after(500, ConsolesMsg::Opened);
                        }
                        _ => {}
                    }
                }
            }
            ConsolesMsg::Opened => {
                self.played.begins();
                self.shell.update(TerminalMsg::Shell(Shell::Runs), cx, ConsolesMsg::Shell);
                self.shows(cx);
                cx.draw = true;
            }
            ConsolesMsg::Tick => {
                self.ticks = false;
                cx.draw = self.played.goes();
                if cx.draw {
                    self.shows(cx);
                    cx.draw = true;
                }
            }
            ConsolesMsg::Lost(message) => drop(self.lost.update(message, cx, ConsolesMsg::Lost)),
            ConsolesMsg::Long(message) => self.logs(true, message, cx),
            ConsolesMsg::Job(message) => self.logs(false, message, cx),
            ConsolesMsg::Play { fails } => {
                self.fails = fails;
                self.nth += 1;
                self.script = script(fails);
                self.script.reverse();
                self.job.update(OutputMsg::Fresh, cx, ConsolesMsg::Job);
                cx.after(300, ConsolesMsg::Next(self.nth));
                cx.draw = true;
            }
            ConsolesMsg::Next(nth) => {
                let Some((_, act)) = self.script.pop_if(|_| nth == self.nth) else {
                    cx.draw = false;
                    return;
                };
                let message = match act {
                    Act::Step(nth) => OutputMsg::Step { name: PLAN[nth].into(), at: None },
                    Act::Says(says) => OutputMsg::Came { says, at: None },
                    Act::Over(how) => OutputMsg::Over { how, at: None },
                };
                self.job.update(message, cx, ConsolesMsg::Job);
                if let Some((ms, _)) = self.script.last() {
                    cx.after(*ms, ConsolesMsg::Next(nth));
                }
                cx.draw = true;
            }
        }
    }

    fn logs(&mut self, long: bool, message: OutputMsg, cx: &mut Cx<ConsolesMsg>) {
        let (own, wrap): (_, fn(OutputMsg) -> ConsolesMsg) = if long { (&mut self.long, ConsolesMsg::Long) } else { (&mut self.job, ConsolesMsg::Job) };
        if own.update(message, cx, wrap).iter().any(|own| own.0 == "save") {
            cx.say(Say::good("Tu zacznie się pobieranie pliku"));
        }
    }
}
