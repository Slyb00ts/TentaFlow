// =============================================================================
// File: tentaflow-view-web/src/notes.rs
// Purpose: The page of the catalogue where a note is written. Saving, a failure
//          of it and a voice are played here, in the place of the real owner.
// =============================================================================

use tentaflow_view::node::{boxed, text, Node, Place};
use tentaflow_view::parts;
use tentaflow_view::voice::{Hears, VoiceMsg};
use tentaflow_view::writer::{Writer, WriterMsg};
use tentaflow_view::{Cx, Locale, Nested};

const SAVE_MS: u32 = 700;
/// Ticks of the voice until a sentence is there.
const SENTENCE: u32 = 34;
const SAID: [&str; 3] = ["Serwis przyjedzie we wtorek o dziewiątej.", "Do tego czasu badania przejmuje pracownia nr 1.", "Proszę uprzedzić rejestrację."];
const NOTE: &str = "Spotkanie z **serwisem aparatu** i pracownią nr 2. Ustalenia są też w [planie przeglądów](https://intranet.szpital.example/przeglady).

## Co ustaliliśmy

- Aparat w pracowni nr 2 gubi obrazy ==od czwartku, 17 grudnia==
- Przyczyną jest *stara wersja* sterownika, nie sieć
    - na innych aparatach nowa wersja działa od miesiąca
- Do naprawy badania pilne przejmuje pracownia nr 1

## Do zrobienia

- [x] Zamówić wizytę serwisu
- [x] Sprawdzić miejsce na dysku archiwum
- [ ] Przepisać badania z listy oczekujących
- [ ] Potwierdzić termin z ordynatorem

| Pracownia | Badań dziennie | Stan |
| --- | --- | --- |
| nr 1 | 48 | działa |
| nr 2 | 31 | czeka na serwis |
| nr 3 | 22 | działa |

> Do czasu naprawy nie wyłączamy aparatu. Każde zgubione badanie wpisujemy do rejestru.

Zapytanie, które pokazuje zgubione obrazy:

```sql
select badanie, pracownia, data
from archiwum.badania
where obrazow = 0 and data >= '2026-12-17' -- od czwartku
order by data
```
";

pub struct Notes {
    note: Nested<Writer>,
    empty: Nested<Writer>,
    /// Ticks since the voice began, and sentences said.
    heard: Option<(u32, usize)>,
    ticking: bool,
}

#[derive(Clone, Debug)]
pub enum NotesMsg {
    Note(WriterMsg),
    Empty(WriterMsg),
    Tick,
}

impl Notes {
    pub fn new(locale: Locale) -> Notes {
        Notes { note: Nested::new("note", Writer::new(locale.clone(), "Przegląd aparatu w pracowni nr 2", NOTE).spoken()), empty: Nested::new("empty", Writer::new(locale, "", "")), heard: None, ticking: false }
    }

    pub fn view(&self) -> Node<NotesMsg> {
        parts::stack([
            boxed("tv-card-frame is-full").place(Place::H(780.0)).child(self.note.view(NotesMsg::Note)),
            parts::card("Pusta notatka".into(), Some(text("tv-quiet", "Od niej się zaczyna"))).child(boxed("").place(Place::H(300.0)).child(self.empty.view(NotesMsg::Empty))),
        ])
    }

    pub fn update(&mut self, message: NotesMsg, cx: &mut Cx<NotesMsg>) {
        match message {
            NotesMsg::Note(message) => {
                for (name, _) in self.note.update(message, cx, NotesMsg::Note) {
                    match name {
                        "save" => cx.after(SAVE_MS, NotesMsg::Note(WriterMsg::Saved(Ok(())))),
                        "speak" => self.heard = Some((0, 0)),
                        "hush" => self.heard = None,
                        _ => {}
                    }
                }
            }
            NotesMsg::Empty(message) => {
                for (name, _) in self.empty.update(message, cx, NotesMsg::Empty) {
                    if name == "save" {
                        cx.after(SAVE_MS, NotesMsg::Empty(WriterMsg::Saved(Err("Serwer nie odpowiada.".into()))));
                    }
                }
            }
            NotesMsg::Tick => {
                self.ticking = false;
                self.hear(cx);
            }
        }
        if self.heard.is_some() && !self.ticking {
            self.ticking = true;
            cx.after(90, NotesMsg::Tick);
        }
    }

    fn hear(&mut self, cx: &mut Cx<NotesMsg>) {
        let Some((ticks, said)) = &mut self.heard else { return };
        *ticks += 1;
        let at = *ticks % SENTENCE;
        let ms = f64::from(*ticks) * 90.0;
        let level = if at > SENTENCE - 8 { 0.05 } else { 0.35 + 0.5 * ((f64::from(*ticks) * 0.9).sin() * (f64::from(*ticks) * 0.37).cos()).abs() as f32 };
        let mut tell = |message| drop(self.note.update(WriterMsg::Voice(message), cx, NotesMsg::Note));
        if *ticks == 6 {
            tell(VoiceMsg::Now(Hears::Listening));
        }
        tell(VoiceMsg::Heard { level, ms });
        if at == SENTENCE - 6 {
            tell(VoiceMsg::Now(Hears::Recognizing));
        }
        if at == 0 {
            tell(VoiceMsg::Now(Hears::Listening));
            let says = SAID[*said % SAID.len()];
            *said += 1;
            self.note.update(WriterMsg::Said(says.into()), cx, NotesMsg::Note);
        }
    }
}
