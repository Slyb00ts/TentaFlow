// =============================================================================
// File: tentaflow-console/src/chat/unsent.rs
// Purpose: What is written and not sent yet, for every conversation of its own:
//          the words, small files that are texts, and one picture. It is kept
//          only as long as the chat is there. A file goes to the message it was
//          picked for, whichever conversation is on the screen once it is read.
// =============================================================================

use tentaflow_view::compose::{Beside, Compose, ComposeMsg, Draft, Says};
use tentaflow_view::data::{Tone, Value};
use tentaflow_view::files::{FilesMsg, Went};
use tentaflow_view::run::Effect;
use tentaflow_view::talk::TalkMsg;
use tentaflow_view::{Cx, Given, Say, Str};

use super::files::{file_refused, is_picture, picture_refused, text_of, Reads, LARGEST, MOST, PICTURE_LARGEST, PICTURE_PIXELS, PREVIEW, UNSENT};
use super::kept::{Attached, Picture};
use super::{Chat, ChatMsg, Flow};
use crate::asks::{Readers, WhoReads};
use crate::link::Refusal;
use crate::place::{named, Opened};

/// Bytes enough to say what a picture is.
const HEAD: f64 = 12.0;

/// A file of a message that is being written.
pub struct Held {
    /// Its number in the list of its own message.
    line: u64,
    pub ticket: u32,
    name: String,
    size: f64,
    /// What stands in it, once it is read.
    text: Option<String>,
}

/// The picture of a message that is being written.
pub struct Pictured {
    pub id: String,
    ticket: u32,
    name: String,
    opened: Option<Opened>,
    reads: Option<Reads>,
    /// Who answers, when the model of the conversation cannot.
    model: String,
}

#[derive(Default)]
pub struct Unsent {
    /// The words and the list of files, while another message is on the screen.
    draft: Draft,
    files: Vec<Held>,
    pub picture: Option<Pictured>,
}

impl Unsent {
    fn is_empty(&self) -> bool {
        self.draft.is_empty() && self.files.is_empty() && self.picture.is_none()
    }

    /// What was sent, as the conversation keeps it. `sent` are the tickets, in the
    /// order they stood.
    pub fn attached(&mut self, sent: impl Iterator<Item = u32>) -> Vec<Attached> {
        let files = std::mem::take(&mut self.files);
        let of = |ticket| files.iter().find(|own| own.ticket == ticket).and_then(|own| Some(Attached { name: own.name.clone(), size: own.size, content: own.text.clone()?, exact: true }));
        sent.filter_map(of).collect()
    }
}

impl Pictured {
    /// As the conversation keeps it.
    pub fn sent(&self) -> Picture {
        let opened = self.opened.as_ref();
        Picture {
            id: self.id.clone(),
            name: self.name.clone(),
            width: opened.map_or(0, |own| own.width),
            height: opened.map_or(0, |own| own.height),
            preview: opened.map_or_else(String::new, |own| own.preview.clone()),
            model: self.model.clone(),
        }
    }
}

impl Chat {
    /// Under this name the message is kept that is on the screen now. What is
    /// written before there is any conversation has the empty one.
    fn name_here(&self) -> String {
        self.here.clone().unwrap_or_default()
    }

    pub(super) fn unsent_here(&mut self) -> &mut Unsent {
        let name = self.name_here();
        self.unsent.entry(name).or_default()
    }

    fn compose(&mut self) -> &mut Compose {
        &mut self.talk.control.compose.control
    }

    pub(super) fn is_unsent(&self, id: &str) -> bool {
        let own = self.unsent.get(id);
        if self.here.as_deref().unwrap_or("") == id && !self.talk.control.compose.control.is_empty() {
            return true;
        }
        own.is_some_and(|own| !own.is_empty())
    }

    /// Puts away what is written, and brings what waits in the conversation that
    /// comes. Called when `here` says already which one it is.
    pub(super) fn turns_message(&mut self, before: &str) {
        let coming = std::mem::take(&mut self.unsent_here().draft);
        let left = self.compose().swap(coming);
        let own = self.unsent.entry(before.to_owned()).or_default();
        own.draft = left;
        if own.is_empty() {
            self.unsent.remove(before);
        }
        self.shows_picture();
    }

    /// The message goes on in the conversation it begins.
    pub(super) fn moves_message(&mut self, id: &str) {
        if let Some(own) = self.unsent.remove("") {
            self.unsent.insert(id.to_owned(), own);
        }
    }

    /// Nobody will come back to it.
    pub(super) fn forgets_message(&mut self, id: &str, cx: &mut Cx<ChatMsg>) {
        let Some(own) = self.unsent.remove(id) else { return };
        cx.effects.extend(own.files.iter().map(|file| Effect::Forget(file.ticket)));
        if let Some(picture) = own.picture.filter(|own| !self.originals.contains_key(&own.id)) {
            cx.effects.push(Effect::Forget(picture.ticket));
        }
    }

    // ---- files ------------------------------------------------------------------

    /// A file was added to the message on the screen.
    pub(super) fn file_comes(&mut self, data: &[(Str, Value)], cx: &mut Cx<ChatMsg>) {
        let (line, ticket, size) = (data.number("id") as u64, data.number("ticket") as u32, data.number("size"));
        let name = data.text("name").to_owned();
        let all: f64 = self.unsent.values().flat_map(|own| &own.files).map(|file| file.size).sum();
        let own = self.unsent_here();
        let why = match () {
            () if own.files.len() >= MOST => Some("limit"),
            () if size > LARGEST => Some("too_big"),
            () if all + size > UNSENT => Some("unsent_limit"),
            () => None,
        };
        if let Some(why) = why {
            self.refuses_file(line, why, &name, cx);
            return;
        }
        // It has its place before it is read, so two quick choices are counted
        // together.
        own.files.push(Held { line, ticket, name, size, text: None });
        let (conv, place) = (self.name_here(), self.server.place().clone());
        let read = place.read(ticket, 0.0, size);
        cx.ask(async move { ChatMsg::Read { conv, ticket, bytes: read.await } }).keep();
    }

    fn refuses_file(&mut self, line: u64, why: &'static str, name: &str, cx: &mut Cx<ChatMsg>) {
        self.tells_files(FilesMsg::Refuse(line), cx);
        cx.say(Say::bad(file_refused(&self.locale, why, name).unwrap_or_default()));
    }

    fn tells_files(&mut self, message: FilesMsg, cx: &mut Cx<ChatMsg>) {
        self.talks(TalkMsg::Compose(ComposeMsg::Files(message)), cx);
    }

    pub(super) fn file_read(&mut self, conv: String, ticket: u32, bytes: Option<Vec<u8>>, cx: &mut Cx<ChatMsg>) {
        let is_here = self.name_here() == conv;
        let Some(own) = self.unsent.get_mut(&conv) else { return };
        // Taken out meanwhile.
        let Some(at) = own.files.iter().position(|file| file.ticket == ticket) else { return };
        let line = own.files[at].line;
        let message = match bytes.ok_or("read_failed").and_then(text_of) {
            Ok(text) => {
                own.files[at].text = Some(text);
                FilesMsg::Went(line, Went::Done("".into()))
            }
            Err(why) => {
                let file = own.files.remove(at);
                cx.say(Say::bad(file_refused(&self.locale, why, &file.name).unwrap_or_default()));
                FilesMsg::Refuse(line)
            }
        };
        if is_here {
            self.tells_files(message, cx);
        } else if let Some(files) = own.draft.files() {
            tentaflow_view::Control::update(files, message, &mut Cx::default());
            cx.effects.push(Effect::Forget(ticket));
        }
        self.lists();
    }

    pub(super) fn file_goes(&mut self, line: u64) {
        self.unsent_here().files.retain(|file| file.line != line);
    }

    // ---- the picture --------------------------------------------------------------

    /// A picture was added to the message on the screen, in place of the one it had.
    pub(super) fn picture_comes(&mut self, data: &[(Str, Value)], cx: &mut Cx<ChatMsg>) {
        if data.is("many") {
            cx.say(Say::new(Tone::Info, self.locale.t("chat.picture.one")));
        }
        self.opens_picture(data.number("ticket") as u32, data.text("name"), data.number("size"), cx);
    }

    /// The same picture as the one of a question before.
    pub(super) fn picture_again(&mut self, picture: &Picture, cx: &mut Cx<ChatMsg>) {
        if let Some((ticket, size)) = self.originals.get(&picture.id).copied() {
            self.opens_picture(ticket, &picture.name, size, cx);
        }
    }

    fn opens_picture(&mut self, ticket: u32, name: &str, size: f64, cx: &mut Cx<ChatMsg>) {
        let id = named(self.server.place().random());
        let picture = Pictured { id: id.clone(), ticket, name: name.to_owned(), opened: None, reads: None, model: String::new() };
        // The one before comes back when this turns out to be no picture.
        let before = self.unsent_here().picture.replace(picture).filter(|own| own.reads.is_some());
        self.before = before.map(|before| (id.clone(), before));
        self.shows_picture();
        let (conv, place) = (self.name_here(), self.server.place().clone());
        cx.ask(async move {
            let opened = async {
                if size > PICTURE_LARGEST {
                    return Err("size");
                }
                let head = place.read(ticket, 0.0, HEAD).await.ok_or("read_failed")?;
                if !is_picture(&head) {
                    return Err("format");
                }
                let opened = place.picture(ticket, PREVIEW).await.ok_or("format")?;
                if u64::from(opened.width) * u64::from(opened.height) > PICTURE_PIXELS {
                    return Err("pixels");
                }
                Ok(opened)
            };
            ChatMsg::Opened { conv, id, size, opened: opened.await }
        })
        .keep();
    }

    /// The picture with this name, in the message it was picked for.
    fn pictured(&mut self, conv: &str, id: &str) -> Option<&mut Pictured> {
        self.unsent.get_mut(conv)?.picture.as_mut().filter(|own| own.id == id)
    }

    pub(super) fn picture_opened(&mut self, conv: String, id: String, size: f64, opened: Result<Opened, &'static str>, cx: &mut Cx<ChatMsg>) {
        let before = self.before.take_if(|(own, _)| *own == id).map(|(_, before)| before);
        let Some(own) = self.pictured(&conv, &id) else { return };
        match opened {
            Ok(opened) => {
                let ticket = own.ticket;
                own.opened = Some(opened);
                self.originals.insert(id.clone(), (ticket, size));
                let flow_id = match &self.flow {
                    Flow::Is(flow) => Some(flow.clone()),
                    _ => None,
                };
                let readers = self.server.ask(WhoReads { flow_id, model_id: None });
                cx.ask(async move { ChatMsg::Readers { conv, id, readers: readers.await } }).keep();
            }
            Err(why) => {
                self.unsent.entry(conv).or_default().picture = before;
                cx.say(Say::bad(picture_refused(&self.locale, why)));
            }
        }
        self.shows_picture();
        self.lists();
    }

    pub(super) fn picture_read_by(&mut self, conv: String, id: String, readers: Result<Readers, Refusal>, cx: &mut Cx<ChatMsg>) {
        let reads = readers.map(|readers| Reads::of(&self.locale, readers));
        let Some(own) = self.pictured(&conv, &id) else { return };
        match reads {
            Ok(reads) => {
                if let Reads::Others(models) = &reads {
                    own.model = models.first().cloned().unwrap_or_default();
                }
                own.reads = Some(reads);
            }
            Err(_) => {
                self.unsent.entry(conv).or_default().picture = None;
                cx.say(Say::bad(self.locale.t("chat.picture.unknown")));
                self.lists();
            }
        }
        self.shows_picture();
    }

    pub(super) fn picture_goes(&mut self) {
        self.unsent_here().picture = None;
        self.shows_picture();
    }

    pub(super) fn picture_model(&mut self, model: &str) {
        if let Some(own) = &mut self.unsent_here().picture {
            own.model = model.to_owned();
        }
        self.shows_picture();
    }

    /// Why the picture keeps the message from going.
    pub(super) fn picture_keeps(&mut self) -> Option<Say<ChatMsg>> {
        let wait = self.locale.t("chat.picture.wait");
        match &self.unsent_here().picture.as_ref()?.reads {
            None => Some(Say::new(Tone::Info, wait)),
            Some(Reads::Nobody(why)) => Some(Say::bad(why.as_str())),
            Some(_) => None,
        }
    }

    /// Puts the picture of the message over the place where it is written.
    pub(super) fn shows_picture(&mut self) {
        let t = |key| Str::from(self.locale.t(key));
        let name = self.here.as_deref().unwrap_or("");
        let beside = self.unsent.get(name).and_then(|own| own.picture.as_ref()).map(|own| Beside {
            name: own.name.as_str().into(),
            picture: own.opened.as_ref().map(|opened| opened.preview.as_str().into()),
            says: match &own.reads {
                None => Says::Waits(t(if own.opened.is_some() { "chat.picture.checking" } else { "picture.reading" })),
                Some(Reads::Own) => Says::Nothing,
                Some(Reads::Nobody(why)) => Says::No(why.as_str().into()),
                Some(Reads::Others(models)) => Says::Choose { says: t("chat.picture.other"), label: t("chat.picture.model"), of: models.iter().map(|model| model.as_str().into()).collect(), now: own.model.as_str().into() },
            },
        });
        self.compose().beside = beside;
    }
}
