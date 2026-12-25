// The parts of the chat that need no screen: what is kept, how fast it goes, why
// something stopped, what agents do.

use tentaflow_protocol::message_body::{AgentRunEvent, AuthMeResponse};
use tentaflow_view::agents::Goes;
use tentaflow_view::Locale;

use super::behind::{Behind, Reply};
use super::kept::{key_of, Attached, Conversation, Kept, Kind, Message, Picture};
use super::pace::{Meter, Pace};
use super::stops::{is_fault, stop};
use super::tools::split;
use crate::place::Place;
use crate::play::Stage;
use crate::words::WORDS;

fn locale() -> Locale {
    Locale::new("pl").knows(&WORDS)
}

fn who(byte: u8, org: &str) -> AuthMeResponse {
    AuthMeResponse { user_id: [byte; 16], username: "anna".into(), role: "user".into(), must_change_password: false, org_id: Some(org.into()), org_permissions: Vec::new(), ready_role: None, display_name: String::new() }
}

const CALL: &str = r#"<tool_call> {"agent_name": "general", "task": {"description": "Find </b>", "sources": ["a.txt"]}}</tool_call>"#;

#[test]
fn only_whole_lines_of_calls_at_the_beginning_are_set_apart() {
    for (text, calls, rest) in [
        (format!("{CALL}\n{CALL}\n\nThe office opens at 8."), 2, "\nThe office opens at 8.".to_owned()),
        (format!("\r\n{CALL}\r\nThe answer."), 1, "The answer.".into()),
        (format!("<tool_call>\n{{\"name\": \"search\"}}\n</tool_call>\n{CALL} {CALL}\nThe answer."), 3, "The answer.".into()),
        (CALL.into(), 1, String::new()),
        (format!("{CALL}\nThe format is:\n{CALL}"), 1, format!("The format is:\n{CALL}")),
        (format!("{CALL}\n<tool_call> {{\"name\": \"cut"), 1, "<tool_call> {\"name\": \"cut".into()),
    ] {
        let got = split(&text, false);
        assert_eq!((got.calls, got.rest), (calls, rest.as_str()));
        assert_eq!(format!("{}{}", got.notation, got.rest), text, "nothing is lost");
    }
    let answers = [
        "".into(), "The answer.".into(), format!("The model writes:\n{CALL}"), format!("```\n{CALL}\n```"), format!("`{CALL}`"), format!("> {CALL}"), format!("- {CALL}"), format!("    {CALL}"), format!("\t{CALL}"),
        format!("{CALL} is how a call looks."), "<tool_call> opens a call.".into(), "<tool_call>{\"name\": }</tool_call>\nx".into(), "<tool_call>[]</tool_call>".into(), "<tool_call>{}</tool_call>".into(),
        "<tool_call>null</tool_call>".into(), "<tool_call>{\"name\": \"search\"}".into(), "<TOOL_CALL>{\"name\": \"search\"}</TOOL_CALL>".to_owned(),
    ];
    for text in answers {
        let got = split(&text, false);
        assert_eq!((got.calls, got.notation, got.rest), (0, "", text.as_str()));
    }
    // A line that is still written may go on as a sentence.
    assert_eq!(split(CALL, true).calls, 0);
    assert_eq!(split(&format!("{CALL}\nThe"), true).calls, 1);
}

fn pictured(id: &str, at: i64) -> Conversation {
    let mut own = Conversation::new(id.into(), at);
    let mut message = Message::mine(1, id, at);
    message.picture = Some(Picture { id: id.into(), name: format!("{id}.png"), width: 0, height: 0, preview: "x".repeat(1000), model: String::new() });
    own.messages.push(message);
    own
}

#[test]
fn another_account_another_organization_and_the_old_shared_list_never_mix() {
    let stage = Stage::new();
    let shared = r#"[{"id":"nobody's","messages":[{"id":1,"role":"user","text":"secret"}]}]"#;
    stage.keep("tentaflow_chat_conversations_v1", shared);
    let key = key_of(&who(1, "org-a"));
    // The very name today's chat keeps them under.
    assert_eq!(key, "tentaflow_chat_conversations:org-a:01010101-0101-0101-0101-010101010101");
    let mut mine = Kept::load(&*stage, key.clone());
    mine.all.push(pictured("mine", 1));
    assert!(mine.save(&*stage).is_empty());
    let names = |me| Kept::load(&*stage, key_of(&me)).all.into_iter().map(|own| own.id).collect::<Vec<_>>();
    assert_eq!(names(who(1, "org-a")), ["mine"]);
    assert!(names(who(2, "org-a")).is_empty() && names(who(1, "org-b")).is_empty());
    assert_eq!(stage.kept("tentaflow_chat_conversations_v1").as_deref(), Some(shared));
    assert!(Kept::has_older(&*stage));
}

#[test]
fn without_room_small_copies_of_older_pictures_go_before_any_conversation() {
    let stage = Stage::new();
    let mut kept = Kept::load(&*stage, "full".into());
    kept.all = vec![pictured("old", 1), pictured("new", 2)];
    stage.room.set(1_700);
    assert!(kept.save(&*stage).is_empty());
    let read = Kept::load(&*stage, "full".into());
    let copy = |id: &str| read.get(id).and_then(|own| own.messages[0].picture.as_ref()).map(|own| own.preview.len());
    assert_eq!((copy("old"), copy("new")), (Some(0), Some(1000)));
    // With still less room the older half goes, and it is told which.
    stage.room.set(1_300);
    assert_eq!(kept.save(&*stage), ["old"]);
    assert_eq!(kept.all.len(), 1);
}

#[test]
fn what_another_version_keeps_is_not_lost() {
    let stage = Stage::new();
    let list = r#"[{"id":"a","updatedAt":2,"mode":"text","audioConfig":{"language":"pl"},"messages":[{"id":7,"role":"assistant","text":"x","ts":1,"streaming":true,"turnId":"t","newer":{"deep":[1]}}]},{"id":"b","updatedAt":"broken"}]"#;
    stage.keep("list", list);
    let mut kept = Kept::load(&*stage, "list".into());
    assert_eq!((kept.all.len(), kept.next()), (1, 8));
    let own = &kept.all[0].messages[0];
    assert_eq!((own.streaming, own.answer.failed.as_ref().map(|own| own.kind)), (false, Some(Kind::Interrupted)), "the window was closed in the middle of it");
    kept.save(&*stage);
    let says = stage.kept("list").expect("a list");
    for part in [r#""audioConfig":{"language":"pl"}"#, r#""newer":{"deep":[1]}"#, r#"{"id":"b","updatedAt":"broken"}"#] {
        assert!(says.contains(part), "{says}");
    }
}

#[test]
fn a_file_is_given_back_only_when_it_is_the_one_that_was_sent() {
    let file = |content: &str, size: f64, exact| Attached { name: "a".into(), size, content: content.into(), exact }.bytes();
    assert_eq!(file("ż", 2.0, true), Some("ż".as_bytes().to_vec()));
    assert_eq!(file("a", 4.0, true), None, "the mark of the encoding was left out");
    assert_eq!(file("\u{fffd}", 3.0, false), None);
    assert_eq!(file("\u{fffd}", 3.0, true), Some("\u{fffd}".as_bytes().to_vec()), "it was in the file itself");
}

#[test]
fn speed_is_measured_over_time_long_enough_to_say_something() {
    let mut meter = Meter::new(0.0);
    assert_eq!((meter.sample(1_000.0), meter.first_ms()), (None, None));
    assert!(meter.comes(500.0));
    assert!(!meter.comes(501.0));
    assert_eq!(meter.first_ms(), Some(500.0));
    assert_eq!((meter.sample(600.0), meter.overall()), (None, None), "two pieces in one moment are no thousand a second");
    for at in 1..=9 {
        meter.comes(500.0 + f64::from(at) * 100.0);
    }
    assert_eq!(meter.sample(1_500.0), Some(11.0));
    assert!(meter.overall().is_some_and(|rate| (rate - 11.1).abs() < 0.1));
    let mut pace = Pace::default();
    assert!(pace.stats().is_none());
    for rate in [10.0, 0.0, f64::NAN, 30.0, 20.0] {
        pace.push(rate);
    }
    let stats = pace.stats().expect("three numbers");
    assert_eq!((stats.now, stats.average, stats.least, stats.most), (20.0, 20.0, 10.0, 30.0));
    pace.forget(2);
    assert_eq!(pace.values, [10.0]);
}

#[test]
fn a_refusal_of_the_server_becomes_a_sentence_for_a_person() {
    let l = locale();
    let names = ["raport.pdf".to_owned(), "b.txt".into()];
    let says = |raw: &str| stop(&l, raw, &names);
    let own = says("chat attachment 1 refused (binary)");
    assert!(own.reason.is_some_and(|why| why.contains("„raport.pdf”")) && own.last && !own.past);
    assert!(says("chat attachments refused (limit)").reason.is_some_and(|why| why.contains("najwyżej")));
    assert!(says("chat picture refused (gone)").reason.is_some() && !says("chat picture refused (gone)").last);
    let own = says("chat repeat refused (changed)");
    assert!(own.past && own.reason.is_some());
    assert!(!says("chat repeat refused (running)").past);
    assert_eq!(says("No model is available").kind, Kind::Unavailable);
    assert_eq!((says("backend at 10.0.0.1 is gone").reason, says("x").kind), (None, Kind::Fault), "what names a server is not shown");
    let own = says("data protection blocked the operation (personal_data_in_address)");
    assert_eq!(own.reason.as_deref(), Some(l.t("stop.address")));
    assert_eq!(says("privacy review required (something_new)").reason.as_deref(), Some(l.t("stop.other")));
    assert!(is_fault(" [routing error] no route") && !is_fault("[routing error]s are common") && !is_fault("It said [stream error] once"));
}

#[test]
fn agents_are_followed_from_their_task_to_its_end() {
    let l = locale();
    let event = |kind: &str, run: &str| AgentRunEvent { scope: "main".into(), kind: kind.into(), run_id: run.into(), ..AgentRunEvent::default() };
    let mut behind = Behind::default();
    let then = behind.hears(&l, &AgentRunEvent { n: 1, max: 5, ..event("iteration_started", "main") }, 0, Some(9));
    assert_eq!(then.status.as_deref(), Some("myśli…"));
    assert!(behind.shown().is_empty(), "the one that writes the answer is told of beside it");
    assert!(behind.hears(&l, &AgentRunEvent { agent: "szukacz".into(), ..event("child_spawned", "a") }, 1, Some(9)).plan);
    behind.hears(&l, &AgentRunEvent { name: "core.fs_read".into(), ..event("tool_call_started", "a") }, 2, Some(9));
    let shown = behind.shown();
    assert_eq!((shown.len(), &*shown[0].who, &*shown[0].doing), (1, "szukacz", "narzędzie · Odczyt pliku"));
    assert_eq!(shown[0].steps.len(), 2);
    // Its end comes while the answer that gave the task is written: that answer
    // reads the result itself.
    let ended = AgentRunEvent { status: "completed".into(), ..event("child_finished", "a") };
    assert_eq!(behind.hears(&l, &ended, 3, Some(9)).ready.as_deref(), Some("szukacz"));
    assert!(!behind.is_ready());
    assert_eq!(behind.hears(&l, &ended, 4, None).ready, None, "it is said once");
    // Another one ends when nobody writes.
    behind.hears(&l, &event("child_spawned", "b"), 5, Some(9));
    behind.hears(&l, &event("mailbox_ready", ""), 6, None);
    assert!(!behind.is_ready(), "somebody still works");
    behind.hears(&l, &AgentRunEvent { status: "failed".into(), ..event("child_finished", "b") }, 7, None);
    assert!(behind.is_ready());
    behind.is_read();
    assert!(!behind.is_ready());
}

#[test]
fn whoever_waits_gets_the_answer_in_the_words_of_the_server() {
    let l = locale();
    let mut behind = Behind::default();
    let asks = |kind: &str, id: &str| AgentRunEvent { scope: "main".into(), run_id: "r".into(), kind: kind.into(), interaction_id: id.into(), tool_name: "kontakty-0a1b2c3d.find".into(), addon_id: "kontakty-0a1b2c3d".into(), ..AgentRunEvent::default() };
    behind.hears(&l, &asks("permission_request", "p"), 0, None);
    behind.hears(&l, &asks("user_question", "q"), 0, None);
    let ask = behind.asks().expect("somebody waits");
    assert_eq!(ask.leave.as_deref(), Some("kontakty.find"), "the mark of the installation says nothing to anybody");
    assert_eq!(behind.answers("p", "run"), Some(Reply::Leave { run: "r".into(), request: "p".into(), decision: "allow_for_run" }));
    assert_eq!(behind.answers("p", "run"), None);
    assert_eq!(behind.answers("q", "tak"), Some(Reply::Words { run: "r".into(), question: "q".into(), answer: "tak".into() }));
    assert!(behind.asks().is_none());
    behind.hears(&l, &asks("user_question", "z"), 0, None);
    behind.hears(&l, &AgentRunEvent { status: "cancelled".into(), ..asks("run_finished", "") }, 0, None);
    assert!(behind.asks().is_none(), "nobody waits any more");
    behind.stopped("r", 1);
    assert!(behind.shown().iter().all(|run| run.goes == Goes::Stopped));
}
