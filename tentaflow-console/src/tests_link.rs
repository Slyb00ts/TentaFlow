// The talk with the server: names of the questions, and a line that breaks.

use std::cell::RefCell;
use std::rc::Rc;

use tentaflow_protocol::cbor;
use tentaflow_protocol::documents::DocumentsPayload;
use tentaflow_protocol::image_apps::ImageAppsPayload;
use tentaflow_protocol::message_body::*;
use tentaflow_protocol::stream::{StreamCloseRequest, StreamPayload};

use crate::asks::*;
use crate::link::{Ended, News, Refusal, Server, Why};
use crate::place::{Place, Stir};
use crate::play::Stage;
use crate::session::TOKEN;

fn is_written<Q: Question>(question: Q, body: MessageBody) {
    assert_eq!(cbor::encode(&Written(&question)), cbor::encode(&body), "{:?}", Q::NAME);
}

/// What the question goes out as is what the server reads.
#[test]
fn a_question_goes_under_the_name_the_server_knows() {
    is_written(Greets { client_version: 7 }, MessageBody::MetaSchemaVersionCheck { client_version: 7 });
    is_written(Beats { sent_at_epoch: 9 }, MessageBody::MetaHeartbeat { sent_at_epoch: 9 });
    is_written(Hush { stream_id: "".into() }, MessageBody::StreamBody(StreamPayload::CloseRequest(StreamCloseRequest { stream_id: "".into() })));
    let enters = AuthLoginRequest { username: "anna".into(), password: "x".into(), code: Some("123456".into()) };
    is_written(enters.clone(), MessageBody::AuthLoginRequestBody(enters));
    is_written(ChangePassword { current_password: "a".into(), new_password: "b".into() }, MessageBody::AuthPasswordChangeRequest { current_password: "a".into(), new_password: "b".into() });
    is_written(Me, MessageBody::AuthMeRequest);
    is_written(MePreferencesGetRequest {}, MessageBody::MePreferencesGetRequestBody(MePreferencesGetRequest {}));
    let asks = ChatStreamRequest { model_id: "".into(), messages: vec![ChatMessage { role: "user".into(), content: "Cześć".into(), reasoning_content: None }], temperature: None, max_tokens: None, flow_id: Some("f".into()), session_id: Some("s".into()), attachments: vec![ChatAttachment { name: "a.txt".into(), content: vec![1, 2, 255] }], picture: None, turn_id: Some("t".into()), repeat_of: None };
    is_written(asks.clone(), MessageBody::ChatStreamRequestBody(asks));
    let turns = ChatTurnsRequest { session_id: "s".into(), turn_ids: vec!["t".into()], stop: true, texts: false };
    is_written(turns.clone(), MessageBody::ChatTurnsRequestBody(turns));
    is_written(Flows, MessageBody::FlowListRequest);
    is_written(WhoReads { flow_id: Some("f".into()), model_id: None }, MessageBody::ImageAppsBody(ImageAppsPayload::ModelsRequest { flow_id: Some("f".into()), model_id: None }));
    is_written(Upload { upload_id: "u".into(), seq: 1, total_chunks: 2, bytes: vec![0, 200] }, MessageBody::DocumentsBody(DocumentsPayload::UploadChunkRequest { upload_id: "u".into(), seq: 1, total_chunks: 2, bytes: vec![0, 200] }));
    is_written(DropUpload { upload_id: "u".into() }, MessageBody::DocumentsBody(DocumentsPayload::UploadDiscardRequest { upload_id: "u".into() }));
    is_written(ReadMade { id: "d".into(), offset: 5, length: 6 }, MessageBody::DocumentsBody(DocumentsPayload::GeneratedReadRequest { id: "d".into(), offset: 5, length: 6 }));
    let events = AgentRunEventsSubscribeRequest { scope: AgentRunEventScope::Session { session_id: "s".into() } };
    is_written(events.clone(), MessageBody::AgentsBody(AgentsPayload::RunEventsSubscribeRequest(events)));
    let stops = AgentRunCancelRequest { run_id: "r".into() };
    is_written(stops.clone(), MessageBody::AgentsBody(AgentsPayload::RunCancelRequest(stops)));
    let replies = AgentRunReplyRequest { run_id: "r".into(), question_id: "q".into(), answer: "tak".into() };
    is_written(replies.clone(), MessageBody::AgentsBody(AgentsPayload::RunReplyRequest(replies)));
    let lets = AgentPermissionReplyRequest { run_id: "r".into(), request_id: "q".into(), decision: "deny".into() };
    is_written(lets.clone(), MessageBody::AgentsBody(AgentsPayload::PermissionReplyRequest(lets)));
}

fn is_read<A: Reads>(body: &MessageBody) -> A {
    A::reads(Said(cbor::decode(&cbor::encode(body).expect("it can be written")).expect("it can be read"))).expect("the answer that belongs to it")
}

#[test]
fn an_answer_of_the_server_is_read_and_another_is_not() {
    let me = AuthMeResponse { user_id: [7; 16], username: "anna".into(), role: "user".into(), must_change_password: false, org_id: None, org_permissions: vec!["events.read".into()], ready_role: None, display_name: String::new() };
    assert_eq!(is_read::<AuthMeResponse>(&MessageBody::AuthMeResponseBody(me.clone())), me);
    let needs = MessageBody::IamBody(IamPayload::ResSecondFactorNeeded { setup: Some(SecondFactorSetup { secret: "ABC".into(), address: "otpauth://x".into() }) });
    assert!(matches!(is_read::<SignedIn>(&needs), SignedIn::Code(Some(setup)) if setup.secret == "ABC"));
    assert!(matches!(is_read::<Piece>(&MessageBody::ChatStreamChunkBody(ChatStreamChunk { delta: "a".into(), run_id: None })), Piece::More(more) if more.delta == "a"));
    let made: Made = is_read(&MessageBody::DocumentsBody(DocumentsPayload::GeneratedReadResponse { bytes: vec![1, 250], total_size: 2, mime: "application/pdf".into() }));
    assert_eq!((made.bytes, made.total_size), (vec![1, 250], 2));
    let spoken = MessageBody::FlowInvokeChunkBody(FlowInvokeChunk::Audio { choice_index: 0, mime: "audio/pcm".into(), sample_rate: Some(24_000), bytes: vec![3], text: Some("Dzień".into()) });
    assert!(matches!(is_read::<Spoken>(&spoken), Spoken::More(FlowInvokeChunk::Audio { bytes, .. }) if bytes == [3]));
    let other = Said(cbor::decode(&cbor::encode(&MessageBody::AuthMeResponseBody(me)).expect("written")).expect("read"));
    assert!(FlowList::reads(other).is_none(), "an answer to something else is no answer");
}

/// Keeps what a piece of work came to.
fn holds<T: 'static>(stage: &Stage, work: impl std::future::Future<Output = T> + 'static) -> Rc<RefCell<Option<T>>> {
    let kept = Rc::new(RefCell::new(None));
    let to = kept.clone();
    stage.begin(Box::pin(async move { *to.borrow_mut() = Some(work.await) }));
    stage.run();
    kept
}

fn heard(news: &mut futures_channel::mpsc::UnboundedReceiver<News>) -> Vec<News> {
    std::iter::from_fn(|| news.try_recv().ok()).collect()
}

#[test]
fn what_is_asked_before_the_line_is_open_goes_out_once_it_is() {
    let stage = Stage::new();
    let server = Server::new(stage.clone());
    let answer = holds(&stage, server.ask(Me));
    let asked = stage.asked(&["AuthMeRequest"]);
    assert!(answer.borrow().is_none());
    asked.back.answers(&["AuthMeResponseBody"], &AuthMeResponse { user_id: [1; 16], username: "anna".into(), role: "user".into(), must_change_password: false, org_id: None, org_permissions: Vec::new(), ready_role: None, display_name: String::new() });
    stage.run();
    assert_eq!(answer.borrow().as_ref().and_then(|answer| answer.as_ref().ok()).map(|me| me.username.as_str()), Some("anna"));
    // A refusal says why, and one that nobody answers is given up.
    let refused = holds(&stage, server.ask(Me));
    stage.asked(&["AuthMeRequest"]).back.refuses(ProtocolErrorCode::RateLimited, "slow down");
    stage.run();
    assert!(refused.borrow().as_ref().is_some_and(|answer| answer.as_ref().is_err_and(|why| why.is(ProtocolErrorCode::RateLimited) && why.says == "slow down")));
    let late = holds(&stage, server.ask_for(Me, 10_000));
    stage.pass(9_000.0);
    assert!(late.borrow().is_none());
    stage.pass(1_500.0);
    assert!(late.borrow().as_ref().is_some_and(|answer| answer.as_ref().is_err_and(|why| why.why == Why::Late)));
}

#[test]
fn a_line_that_breaks_is_opened_again_and_nobody_waits_for_nothing() {
    let stage = Stage::new();
    let server = Server::new(stage.clone());
    let mut news = server.news();
    stage.run();
    assert_eq!(heard(&mut news), [News::Here]);
    let answer = holds(&stage, server.ask(Me));
    let asked = stage.asked(&["AuthMeRequest"]);
    let mut pieces = server.follow(ChatTurnsRequest { session_id: "s".into(), turn_ids: Vec::new(), stop: false, texts: false });
    stage.opens.set(false);
    asked.back.breaks(1006);
    stage.run();
    assert!(answer.borrow().as_ref().is_some_and(|answer| answer.as_ref().is_err_and(|why| why.why == Why::Broke)));
    let last = holds(&stage, async move { (pieces.next().await.map(|piece| piece.is_err()), pieces.next().await.is_none()) });
    assert_eq!(*last.borrow(), Some((Some(true), true)), "an answer in pieces ends with the reason");
    assert!(!server.is_here());
    let away = holds(&stage, server.ask(Me));
    assert!(away.borrow().as_ref().is_some_and(|answer| answer.as_ref().is_err_and(|why| why.why == Why::Away)), "between two tries nothing is promised");
    // The time between two tries doubles.
    let waits: Vec<u32> = (0..4).map(|_| {
        let Some(News::Away { again_ms, .. }) = heard(&mut news).pop() else { panic!("it is away") };
        stage.pass(f64::from(again_ms) + 200.0);
        again_ms
    }).collect();
    assert!(waits.windows(2).all(|two| f64::from(two[1]) > f64::from(two[0]) * 1.3), "{waits:?}");
    stage.opens.set(true);
    server.try_now();
    stage.run();
    assert_eq!(heard(&mut news).last(), Some(&News::Here));
    assert!(server.is_here());
}

#[test]
fn nobody_listens_to_the_rest_and_the_server_is_told() {
    let stage = Stage::new();
    let server = Server::new(stage.clone());
    let asks = || ChatTurnsRequest { session_id: "s".into(), turn_ids: Vec::new(), stop: false, texts: false };
    // Dropped before it went out, it never goes out.
    drop(server.follow(asks()));
    stage.run();
    assert!(stage.asked.borrow().is_empty());
    let answer = server.follow(asks());
    let asked = stage.asked(&["ChatTurnsRequestBody"]);
    drop(answer);
    let hush = stage.asked(&["StreamBody", "CloseRequest"]);
    assert_eq!(hush.number(), asked.number(), "the server knows the answer by the number of its question");
}

#[test]
fn a_dead_line_is_noticed_when_the_computer_wakes_up() {
    let stage = Stage::new();
    let server = Server::new(stage.clone());
    stage.run();
    assert_eq!(stage.lines.get(), 1);
    // Nobody answers the beats of this line.
    stage.pass(50_000.0);
    assert!(stage.lines.get() > 1, "a silent line is replaced");
    let lines = stage.lines.get();
    stage.opens.set(false);
    stage.pass(60_000.0);
    assert!(!server.is_here());
    stage.opens.set(true);
    stage.stir(Stir::Awake);
    assert!(server.is_here() && stage.lines.get() > lines, "somebody who looks at it does not wait for the next try");
}

#[test]
fn a_session_ends_in_all_windows_at_once() {
    let stage = Stage::new();
    let server = Server::new(stage.clone());
    let mut news = server.news();
    server.begin_session("token of Anna");
    let answer = holds(&stage, server.ask(Me));
    assert_eq!(stage.asked(&["AuthMeRequest"]).token.as_deref(), Some("token of Anna"));
    stage.forget(TOKEN);
    stage.stir(Stir::Kept);
    assert!(heard(&mut news).contains(&News::Ended(Ended::Elsewhere)));
    assert!(!server.has_session());
    assert_eq!(*answer.borrow(), Some(Err(Refusal::new(Why::Ended, ""))), "what was asked in it is not answered in another");
    let again = holds(&stage, server.ask(Me));
    assert_eq!(stage.asked(&["AuthMeRequest"]).token, None);
    assert!(again.borrow().is_none());
    // The server ends it itself.
    server.begin_session("token of Jan");
    let _ = holds(&stage, server.ask(Me));
    stage.asked(&["AuthMeRequest"]).back.breaks(4011);
    stage.run();
    assert!(heard(&mut news).contains(&News::Ended(Ended::Over)));
    assert_eq!(stage.kept(TOKEN), None);
}

#[test]
fn a_token_nobody_takes_is_given_up_when_the_server_answers_otherwise() {
    let stage = Stage::new();
    stage.keep(TOKEN, "old");
    stage.opens.set(false);
    stage.reaches.set(false);
    let server = Server::new(stage.clone());
    stage.pass(40_000.0);
    assert!(server.has_session(), "a server that is away says nothing about the token");
    stage.reaches.set(true);
    stage.pass(60_000.0);
    assert!(!server.has_session());
}
