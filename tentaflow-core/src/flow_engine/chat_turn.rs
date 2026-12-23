// ===== File: flow_engine/chat_turn.rs - the executions of a question asked in the dashboard chat =====
//
// "Generate again" executes a question once more; it does not ask another one.
// The browser therefore names the execution whose answer it wants replaced, and
// Core decides whether it may: nothing is ever taken for a repeat because the
// words or the time are alike.
//
// The browser also names every execution before it sends it, so it can ask what
// became of one whose reply never reached it. That name proves nothing outside
// the conversation it was used in; the run gets an id Core mints.
//
// An execution is stored before its run starts, so one that failed or was
// stopped can be repeated as well. What is running now is known only to this
// process, and it is forgotten with the process, so nothing waits for a run that
// a restart ended.
//
// A stop and a save never race: a stop cancels the token of the execution, and
// every write that ends an execution looks at that token while it holds the
// writer of the database. Whoever reads the state after the stop, through the
// same writer, therefore reads the final one.

use std::collections::HashMap;
use std::sync::LazyLock;

use anyhow::Result;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use tentaflow_protocol::ChatAttachment;
use tokio_util::sync::CancellationToken;

use crate::db::models::ConversationOwner;
use crate::db::{repository, DbPool};
use crate::flow_engine::dispatcher::FlowRequestMeta;

/// One execution of a question. Only [`RunningTurn::ask`] makes one a run may
/// carry, so a run that carries it was allowed to execute that question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatTurn {
    /// The name the browser gave it.
    id: String,
    run_id: String,
    question_id: String,
    /// The conversation it was asked in, as [`ConversationOwner::partition`].
    conversation: String,
}

impl ChatTurn {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn run_id(&self) -> &str {
        &self.run_id
    }

    /// The run that executed the question first.
    pub(crate) fn question_id(&self) -> &str {
        &self.question_id
    }

    /// The question, when this execution is not its first one.
    pub(crate) fn repeats(&self) -> Option<&str> {
        (self.run_id != self.question_id).then_some(&self.question_id)
    }

    /// Whether the question was asked in this conversation. A run started on the
    /// way to the answer carries the question too, but writes a conversation of
    /// its own, which knows nothing of repeats.
    pub(crate) fn asked_in(&self, owner: &ConversationOwner, session_id: &str) -> bool {
        self.conversation == owner.partition(session_id)
    }

    /// Makes `meta` the run of this execution. Before `start_recording`: the
    /// run is recorded under its id.
    pub(crate) fn bind(&self, meta: &mut FlowRequestMeta) {
        meta.request_id = self.run_id.clone();
        meta.settle.lineage.lock().turn = Some(self.clone());
    }

    #[cfg(test)]
    pub(crate) fn for_test(run_id: &str, question_id: &str) -> Self {
        Self {
            id: run_id.into(),
            run_id: run_id.into(),
            question_id: question_id.into(),
            conversation: String::new(),
        }
    }
}

/// Why a question cannot be executed now. The chat screen translates the word in
/// brackets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TurnRefusal {
    /// Not a question of this person in this conversation, not its last one, or
    /// no longer kept. One answer for all of them: which one it is would tell
    /// about a conversation of somebody else.
    #[error("chat repeat refused (unavailable)")]
    Unavailable,
    #[error("chat repeat refused (changed)")]
    Changed,
    #[error("chat repeat refused (running)")]
    Running,
    /// The name of the execution was used before, so asking for its state says
    /// more than running it again would.
    #[error("chat repeat refused (taken)")]
    Taken,
    /// Its reader stopped it before it was stored.
    #[error("chat repeat refused (stopped)")]
    Stopped,
}

/// The run was stopped, so nothing it made is kept.
#[derive(Clone, Copy, Debug, thiserror::Error)]
#[error("cancelled")]
pub(crate) struct Stopped;

/// What a question says: the message as it was written and every file sent with
/// it, each a part of its own. The text Core composes of them would not do: a
/// message can spell the frame of a file, and so can another file.
pub(crate) struct Wording {
    text: String,
    files: Vec<(String, [u8; 32])>,
    picture: Option<[u8; 32]>,
}

impl Wording {
    pub(crate) fn new(text: &str, files: &[ChatAttachment]) -> Self {
        Self {
            text: text.to_owned(),
            files: files
                .iter()
                .map(|file| (file.name.clone(), Sha256::digest(&file.content).into()))
                .collect(),
            picture: None,
        }
    }

    pub(crate) fn with_picture(mut self, picture: &[u8]) -> Self {
        self.picture = Some(Sha256::digest(picture).into());
        self
    }

    /// Salted with the question, so equal questions leave different digests and a
    /// short one is not given away by a list of known texts.
    pub(crate) fn digest(&self, question_id: &str) -> String {
        let mut hasher = Sha256::new();
        let files = self
            .files
            .iter()
            .flat_map(|(name, content)| [name.as_bytes(), content.as_slice()]);
        // A question without a picture keeps the digest it was stored with before
        // pictures were taken. Files come in pairs, so an odd part is the picture.
        for part in [question_id.as_bytes(), self.text.as_bytes()]
            .into_iter()
            .chain(files)
            .chain(self.picture.as_ref().map(|digest| digest.as_slice()))
        {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
        hex::encode(hasher.finalize())
    }
}

struct Running {
    turn_id: String,
    run_id: String,
    repeat: bool,
    /// Cancelled when the reader stopped the answer or went away. Such a run may
    /// still be closing, but it no longer stands in anybody's way.
    stopped: CancellationToken,
}

/// The executions this process is working on, by conversation. The lock is never
/// held across a database call or an await.
static RUNNING: LazyLock<Mutex<HashMap<String, Vec<Running>>>> = LazyLock::new(Default::default);

/// Stops the named executions of a conversation, as their reader asked.
pub(crate) fn stop(owner: &ConversationOwner, session_id: &str, turn_ids: &[String]) {
    let tokens: Vec<_> = RUNNING
        .lock()
        .get(&owner.partition(session_id))
        .into_iter()
        .flatten()
        .filter(|turn| turn_ids.contains(&turn.turn_id))
        .map(|turn| turn.stopped.clone())
        .collect();
    // Outside the lock: a cancel wakes whoever waits for the token.
    tokens.iter().for_each(CancellationToken::cancel);
}

/// The executions of a conversation that are still working on an answer.
pub(crate) fn running(owner: &ConversationOwner, session_id: &str) -> Vec<String> {
    RUNNING
        .lock()
        .get(&owner.partition(session_id))
        .into_iter()
        .flatten()
        .filter(|turn| !turn.stopped.is_cancelled())
        .map(|turn| turn.turn_id.clone())
        .collect()
}

/// An execution that is running until this is dropped.
pub(crate) struct RunningTurn {
    turn: ChatTurn,
    owner: ConversationOwner,
    session_id: String,
    repeat_of: Option<String>,
    stopped: CancellationToken,
}

impl RunningTurn {
    /// Takes the place of an execution in its conversation: of a new question, or
    /// of the one that the execution `repeat_of` executed. A repeat replaces an
    /// answer, so nothing else may be adding to the conversation meanwhile.
    ///
    /// Called where the request is read, before anything is awaited: a stop can
    /// arrive with the very next frame and has to find what it stops.
    pub(crate) fn claim(
        owner: ConversationOwner,
        session_id: &str,
        turn_id: &str,
        repeat_of: Option<&str>,
        stopped: &CancellationToken,
    ) -> std::result::Result<Self, TurnRefusal> {
        // Minted by the browser, so its form is all that can be checked here.
        if uuid::Uuid::try_parse(turn_id).is_err() {
            return Err(TurnRefusal::Unavailable);
        }
        let run_id = uuid::Uuid::new_v4().to_string();
        let conversation = owner.partition(session_id);
        let mut running = RUNNING.lock();
        let others = running.entry(conversation.clone()).or_default();
        if others
            .iter()
            .any(|other| (repeat_of.is_some() || other.repeat) && !other.stopped.is_cancelled())
        {
            return Err(TurnRefusal::Running);
        }
        others.push(Running {
            turn_id: turn_id.to_owned(),
            run_id: run_id.clone(),
            repeat: repeat_of.is_some(),
            stopped: stopped.clone(),
        });
        Ok(Self {
            turn: ChatTurn {
                id: turn_id.to_owned(),
                question_id: run_id.clone(),
                run_id,
                conversation,
            },
            owner,
            session_id: session_id.to_owned(),
            repeat_of: repeat_of.map(str::to_owned),
            stopped: stopped.clone(),
        })
    }

    /// Stores the execution, so its run may start. `wording` is `None` while Core
    /// has only heard the question.
    pub(crate) fn ask(&mut self, db: &DbPool, wording: Option<&Wording>) -> Result<()> {
        self.turn.question_id = repository::start_conversation_turn(
            db,
            &self.owner,
            &self.session_id,
            &self.turn,
            wording,
            self.repeat_of.as_deref(),
            &self.stopped,
        )??;
        Ok(())
    }

    /// Ends an execution whose answer was given whole. Returns whether the answer
    /// is in the conversation: a flow without a block that stores the turn answers
    /// without leaving anything for the next question to read.
    pub(crate) fn conclude(&self, db: &DbPool) -> Result<bool> {
        repository::conclude_conversation_turn(
            db,
            &self.owner,
            &self.session_id,
            &self.turn,
            &self.stopped,
        )
    }

    pub(crate) fn turn(&self) -> &ChatTurn {
        &self.turn
    }
}

impl Drop for RunningTurn {
    fn drop(&mut self) {
        let mut running = RUNNING.lock();
        if let Some(turns) = running.get_mut(&self.turn.conversation) {
            turns.retain(|turn| turn.run_id != self.turn.run_id);
            if turns.is_empty() {
                running.remove(&self.turn.conversation);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::models::{NewAgentMailboxEntry, NewConversationMessage};
    use crate::db::repository::TurnRecord;

    fn database() -> DbPool {
        crate::db::init(std::path::Path::new(":memory:")).unwrap()
    }

    fn id(turn: u128) -> String {
        uuid::Uuid::from_u128(turn).to_string()
    }

    fn begin(
        db: &DbPool,
        owner: &ConversationOwner,
        session: &str,
        turn: u128,
        text: Option<&str>,
        repeat_of: Option<u128>,
        stopped: &CancellationToken,
    ) -> std::result::Result<RunningTurn, TurnRefusal> {
        let repeat_of = repeat_of.map(id);
        let mut running = RunningTurn::claim(
            owner.clone(),
            session,
            &id(turn),
            repeat_of.as_deref(),
            stopped,
        )?;
        let wording = text.map(|text| Wording::new(text, &[]));
        match running.ask(db, wording.as_ref()) {
            Ok(()) => Ok(running),
            Err(error) => Err(error.downcast().unwrap()),
        }
    }

    #[test]
    fn only_the_last_question_of_its_author_is_repeated_and_only_as_it_was_asked() {
        let db = database();
        let anna = ConversationOwner::user("org", "anna");
        let ask = |owner: &ConversationOwner, session: &str, turn, text, of| {
            let reader = CancellationToken::new();
            let ended = begin(&db, owner, session, turn, text, of, &reader);
            ended.map(|running| running.turn().clone())
        };
        let first = ask(&anna, "chat", 1, Some("question"), None).unwrap();
        assert_eq!(first.repeats(), None);

        for (owner, session, of) in [
            (&ConversationOwner::user("org", "bartek"), "chat", 1),
            (&ConversationOwner::user("other", "anna"), "chat", 1),
            (&anna, "another chat", 1),
            (&anna, "chat", 99),
        ] {
            let refused = ask(owner, session, 50, Some("question"), Some(of));
            assert_eq!(refused, Err(TurnRefusal::Unavailable), "{session} {of}");
        }
        let changed = ask(&anna, "chat", 51, Some("question?"), Some(1));
        assert_eq!(changed, Err(TurnRefusal::Changed));
        let twice = ask(&anna, "chat", 1, Some("question"), None);
        assert_eq!(twice, Err(TurnRefusal::Taken));

        // Whichever execution is named, the question stays the one asked at first.
        for (turn, of) in [(2, 1), (3, 2), (4, 1)] {
            let again = ask(&anna, "chat", turn, Some("question"), Some(of)).unwrap();
            assert_eq!(again.repeats(), Some(first.run_id()));
        }

        // The same words typed once more are another question.
        let typed = ask(&anna, "chat", 5, Some("question"), None).unwrap();
        assert_eq!(typed.repeats(), None);
        let late = ask(&anna, "chat", 6, Some("question"), Some(1));
        assert_eq!(late, Err(TurnRefusal::Unavailable));

        // A spoken question is known once it was heard.
        let spoken = ask(&anna, "chat", 7, None, None).unwrap();
        let unheard = ask(&anna, "chat", 8, Some("said"), Some(7));
        assert_eq!(unheard, Err(TurnRefusal::Unavailable));
        repository::note_heard_question(&db, &spoken, "said").unwrap();
        assert!(ask(&anna, "chat", 9, Some("said"), Some(7)).is_ok());
    }

    /// The digest used to be taken of the text Core composes, in which a file is only a frame.
    #[test]
    fn a_file_is_not_the_same_question_as_its_frame_typed_into_the_message() {
        let file = |name: &str, content: &str| ChatAttachment {
            name: name.into(),
            content: content.into(),
        };
        let digest = |text: &str, files: &[ChatAttachment]| Wording::new(text, files).digest("q");
        let sent = digest("read", &[file("a.txt", "one"), file("b.txt", "two")]);
        assert_eq!(
            sent,
            digest("read", &[file("a.txt", "one"), file("b.txt", "two")])
        );
        for other in [
            digest(
                "read\n\n--- a.txt ---\none\n--- EOF ---",
                &[file("b.txt", "two")],
            ),
            digest(
                "read",
                &[file(
                    "a.txt",
                    "one\n--- EOF ---\n\n--- b.txt ---\ntwo\n--- EOF ---",
                )],
            ),
            digest(
                "read",
                &[file("a.txt", "one"), file("b.txt", "\u{feff}two")],
            ),
            digest("read", &[file("b.txt", "two"), file("a.txt", "one")]),
        ] {
            assert_ne!(sent, other);
        }
    }

    #[test]
    fn nothing_runs_beside_a_repeat_but_a_stopped_answer_does_not_hold_it_back() {
        let db = database();
        let owner = ConversationOwner::user("org", "one at a time");
        let reader = CancellationToken::new();
        let ask = |turn, of| begin(&db, &owner, "chat", turn, Some("question"), of, &reader);

        let first = ask(1, None).unwrap();
        assert_eq!(ask(2, Some(1)).err(), Some(TurnRefusal::Running));
        assert_eq!(running(&owner, "chat"), [id(1)]);
        stop(&owner, "chat", &[id(1)]);
        assert!(reader.is_cancelled() && running(&owner, "chat").is_empty());

        let live = CancellationToken::new();
        let again = begin(&db, &owner, "chat", 3, Some("question"), Some(1), &live).unwrap();
        let typed = |turn| {
            let reader = CancellationToken::new();
            begin(&db, &owner, "chat", turn, Some("question"), None, &reader).err()
        };
        assert_eq!(typed(4), Some(TurnRefusal::Running));
        // The end of the stopped execution does not free the place of the repeat.
        drop(first);
        assert_eq!(typed(4), Some(TurnRefusal::Running));
        drop(again);
        assert_eq!(typed(4), None);
        // One stopped before it was stored never becomes a question.
        assert_eq!(ask(5, None).err(), Some(TurnRefusal::Stopped));
    }

    struct Conversation {
        db: DbPool,
        owner: ConversationOwner,
    }

    impl Conversation {
        fn of(user: &str) -> Self {
            Self {
                db: database(),
                owner: ConversationOwner::user("org", user),
            }
        }

        /// Starts an execution. It stays in its place until it is dropped.
        fn ask(&self, turn: u128, text: &str, repeat_of: Option<u128>) -> RunningTurn {
            let reader = CancellationToken::new();
            begin(
                &self.db,
                &self.owner,
                "chat",
                turn,
                Some(text),
                repeat_of,
                &reader,
            )
            .unwrap()
        }

        fn store(&self, running: &RunningTurn, text: [&str; 2]) -> Result<usize> {
            fn row<'a>(role: &'a str, content: &'a str) -> NewConversationMessage<'a> {
                NewConversationMessage {
                    role,
                    content: Some(content),
                    reasoning_content: None,
                    tool_calls: None,
                    tool_call_id: None,
                    name: None,
                    payload_ref: None,
                    payload_kind: None,
                    node_id: None,
                    document_access: None,
                }
            }
            repository::insert_conversation_messages(
                &self.db,
                &self.owner,
                "chat",
                &[row("user", text[0]), row("assistant", text[1])],
                Some(running.turn()),
                &running.stopped,
            )
        }

        fn read(&self, turn: Option<&ChatTurn>) -> Vec<String> {
            let (db, owner) = (&self.db, &self.owner);
            let recent =
                repository::recent_conversation_messages(db, owner, "chat", 10, turn).unwrap();
            let whole =
                repository::conversation_messages_with_first(db, owner, "chat", 10, turn).unwrap();
            let count = repository::count_conversation_messages(db, owner, "chat", turn).unwrap();
            assert_eq!(recent.len() as u64, count);
            // A hole in the numbers would tell the reader that messages were left out.
            assert!(whole.iter().map(|row| row.seq).eq(0..count as i64));
            let texts: Vec<_> = recent.into_iter().filter_map(|row| row.content).collect();
            assert!(whole
                .into_iter()
                .filter_map(|row| row.content)
                .eq(texts.iter().cloned()));
            texts
        }

        /// What the browser is told of an execution: the one that answered and its last text.
        fn state(&self, turn: u128) -> Option<Option<(String, Option<String>)>> {
            let record = repository::conversation_turn_records(
                &self.db,
                &self.owner,
                "chat",
                &[id(turn)],
                true,
                true,
            )
            .unwrap()
            .remove(0)?;
            Some(match record {
                TurnRecord::Answered(mut answer) => {
                    let text = answer.messages.pop().and_then(|row| row.content);
                    Some((answer.turn_id, text))
                }
                _ => None,
            })
        }
    }

    /// Asked twice, a question used to reach the model with its own earlier answer and once
    /// more, and the model copied that answer.
    #[test]
    fn a_repeat_reads_neither_the_question_nor_its_answer_and_replaces_them_only_when_it_answers() {
        let chat = Conversation::of("history");
        chat.store(&chat.ask(1, "q1", None), ["q1", "a1"]).unwrap();
        chat.store(&chat.ask(2, "q2", None), ["q2", "wrong"])
            .unwrap();

        let failed = chat.ask(3, "q2", Some(2)).turn().clone();
        assert_eq!(chat.read(Some(&failed)), ["q1", "a1"]);
        assert_eq!(chat.read(None), ["q1", "a1", "q2", "wrong"]);
        let wrong = Some(Some((id(2), Some("wrong".to_string()))));
        assert_eq!((chat.state(2), chat.state(3)), (wrong.clone(), wrong));

        let repeat = chat.ask(4, "q2", Some(2));
        assert_eq!(chat.store(&repeat, ["q2", "right"]).unwrap(), 2);
        assert_eq!(chat.read(None), ["q1", "a1", "q2", "right"]);
        for turn in [2, 3, 4] {
            let right = Some(Some((id(4), Some("right".to_string()))));
            assert_eq!(chat.state(turn), right, "{turn}");
        }
        assert_eq!(chat.state(5), None);

        // The Events log forgets the run sooner than the conversation its answer.
        repository::purge_conversation_turns(&chat.db, &[], i64::MAX).unwrap();
        let right = Some(Some((id(4), Some("right".to_string()))));
        assert_eq!((chat.state(2), chat.state(4)), (right.clone(), right));
        assert_eq!(chat.state(3), None);
    }

    /// An answer stopped by its reader used to be stored late, over the one that stood, or
    /// behind a question asked in the meantime.
    #[test]
    fn a_stop_leaves_either_the_whole_answer_or_nothing_whatever_comes_next() {
        let chat = Conversation::of("stopped");
        chat.store(&chat.ask(1, "q1", None), ["q1", "kept"])
            .unwrap();

        let late = chat.ask(2, "q1", Some(1));
        stop(&chat.owner, "chat", &[id(2)]);
        let refused = chat.store(&late, ["q1", "late"]).unwrap_err();
        assert!(refused.is::<Stopped>());
        assert!(!late.conclude(&chat.db).unwrap());
        assert_eq!(chat.state(2), Some(Some((id(1), Some("kept".to_string())))));

        let next = chat.ask(3, "q2", None);
        assert!(chat.store(&late, ["q1", "late"]).is_err());
        chat.store(&next, ["q2", "a2"]).unwrap();
        assert!(chat.store(&late, ["q1", "late"]).is_err());
        assert_eq!(chat.read(None), ["q1", "kept", "q2", "a2"]);

        // Stored first, an answer stands although its reader stopped it.
        stop(&chat.owner, "chat", &[id(3)]);
        assert_eq!(chat.state(3), Some(Some((id(3), Some("a2".to_string())))));
        let cut = chat.ask(4, "q3", None);
        stop(&chat.owner, "chat", &[id(4)]);
        assert!(chat.store(&cut, ["q3", "piece"]).is_err());
        assert_eq!(chat.state(4), Some(None));
    }

    #[test]
    fn an_answer_no_block_stored_still_replaces_the_one_it_repeats() {
        let chat = Conversation::of("own flow");
        let first = chat.ask(1, "q", None);
        chat.store(&first, ["q", "old"]).unwrap();
        assert!(first.conclude(&chat.db).unwrap());
        drop(first);
        assert!(!chat.ask(2, "q", Some(1)).conclude(&chat.db).unwrap());
        assert!(chat.read(None).is_empty());
        assert_eq!(chat.state(1), Some(Some((id(2), None))));
    }

    #[test]
    fn a_delegated_result_is_read_again_only_after_an_execution_that_did_not_answer() {
        let chat = Conversation::of("delegated");
        let entry = NewAgentMailboxEntry {
            id: "result",
            run_id: "child",
            target_session_id: Some("chat"),
            target_agent_id: None,
            payload: "found",
        };
        repository::enqueue_mailbox(&chat.db, &entry).unwrap();
        let waiting = |turn: Option<&ChatTurn>| {
            repository::list_undelivered_mailbox_for_session(&chat.db, "chat", turn)
                .unwrap()
                .len()
        };
        let give = |turn: &ChatTurn| {
            assert_eq!(waiting(Some(turn)), 1);
            repository::mark_mailbox_delivered(&chat.db, "result", turn.run_id()).unwrap();
            assert_eq!((waiting(Some(turn)), waiting(None)), (0, 0));
        };

        give(chat.ask(1, "q1", None).turn());
        let second = chat.ask(2, "q2", None);
        give(second.turn());
        chat.store(&second, ["q2", "a2"]).unwrap();
        drop(second);
        // A repeat replaces an answer that was made of the result.
        give(chat.ask(3, "q2", Some(2)).turn());
        let repeat = chat.ask(4, "q2", Some(2));
        give(repeat.turn());
        chat.store(&repeat, ["q2", "again"]).unwrap();
        drop(repeat);
        assert_eq!(waiting(Some(chat.ask(5, "q3", None).turn())), 0);
        let stranger = begin(
            &chat.db,
            &ConversationOwner::user("org", "somebody"),
            "chat",
            6,
            Some("q"),
            None,
            &CancellationToken::new(),
        );
        assert_eq!(waiting(Some(stranger.unwrap().turn())), 0);
    }
}
