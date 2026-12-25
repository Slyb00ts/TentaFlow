// =============================================================================
// File: tentaflow-console/src/asks.rs
// Purpose: What the program asks the server, and what the server says to it.
//          Every question has the name it goes under and the answer that belongs
//          to it, so that `server.ask(question).await` gives the right thing.
//          The names and the fields are those of `MessageBody`; only what is
//          used is read, because the whole of it is several megabytes of code.
// =============================================================================

use ciborium::Value;
use serde::de::DeserializeOwned;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use tentaflow_protocol::documents::GeneratedDocument;
use tentaflow_protocol::environment::{EnvironmentGetKindRequest, EnvironmentGetKindResponse};
use tentaflow_protocol::image_apps::{NoReader, PictureModel};
use tentaflow_protocol::message_body::{
    AgentPermissionReplyRequest, AgentPermissionReplyResponse, AppEntryWire, AgentRunCancelRequest, AgentRunCancelResponse, AgentRunEvent, AgentRunEventsSubscribeRequest, AgentRunReplyRequest, AgentRunReplyResponse, AuthLoginRequest, AuthLoginResponse,
    AuthMeResponse, ChatStreamChunk, ChatStreamEnd, ChatStreamRequest, ChatTurnsRequest, ChatTurnsResponse, FlowInvokeChunk, FlowInvokeEnd, FlowInvokeRequest, FlowSummary, MePreferencesGetRequest, MePreferencesGetResponse, SecondFactorSetup,
};

/// Something the server is asked, or told.
pub trait Question: Serialize {
    /// `MessageBody::AgentsBody(AgentsPayload::RunCancelRequest(…))` goes under
    /// `["AgentsBody", "RunCancelRequest"]`.
    const NAME: &'static [&'static str];
    /// It has a name and nothing more.
    const BARE: bool = false;
    /// The answer, or each piece of an answer that comes in pieces.
    type Answer: Reads;
}

/// An answer that can be read from what came.
pub trait Reads: Sized + 'static {
    fn reads(said: Said) -> Option<Self>;
}

/// What came over the line, not read yet.
#[derive(Clone, Debug)]
pub struct Said(pub Value);

impl Said {
    /// What stands under the name; `None` when something else came.
    pub fn under(self, name: &str) -> Option<Said> {
        match self.0 {
            Value::Map(mut one) if one.len() == 1 => {
                let (own, inside) = one.pop()?;
                (own.as_text() == Some(name)).then_some(Said(inside))
            }
            Value::Text(own) if own == name => Some(Said(Value::Null)),
            _ => None,
        }
    }

    pub fn is(&self, name: &str) -> bool {
        match &self.0 {
            Value::Map(one) if one.len() == 1 => one[0].0.as_text() == Some(name),
            Value::Text(own) => own == name,
            _ => false,
        }
    }

    pub fn read<T: DeserializeOwned>(self, path: &[&str]) -> Option<T> {
        let inside = path.iter().try_fold(self, |said, name| said.under(name))?;
        inside.0.deserialized().ok()
    }
}

/// A question as it goes over the line.
pub struct Written<'a, Q>(pub &'a Q);

struct Under<'a, Q> {
    path: &'static [&'static str],
    question: &'a Q,
}

impl<Q: Question> Serialize for Written<'_, Q> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        Under { path: Q::NAME, question: self.0 }.serialize(to)
    }
}

impl<Q: Question> Serialize for Under<'_, Q> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let (name, rest) = self.path.split_first().expect("a question has a name");
        if rest.is_empty() && Q::BARE {
            return to.serialize_str(name);
        }
        let mut map = to.serialize_map(Some(1))?;
        if rest.is_empty() {
            map.serialize_entry(name, self.question)?;
        } else {
            map.serialize_entry(name, &Under { path: rest, question: self.question })?;
        }
        map.end()
    }
}

macro_rules! asks {
    ($($(#[$note:meta])* $question:ty: $($name:literal)/+ $(($bare:ident))? => $answer:ty;)*) => {
        $($(#[$note])* impl Question for $question {
            const NAME: &'static [&'static str] = &[$($name),+];
            $(const BARE: bool = asks!(@$bare);)?
            type Answer = $answer;
        })*
    };
    (@bare) => { true };
}

macro_rules! reads {
    ($($answer:ty: $($name:literal)/+;)*) => {
        $(impl Reads for $answer {
            fn reads(said: Said) -> Option<Self> {
                said.read(&[$($name),+])
            }
        })*
    };
}

/// It was done, and there is nothing more to say.
#[derive(Clone, Copy, Debug)]
pub struct Done;

impl Reads for Done {
    fn reads(_: Said) -> Option<Self> {
        Some(Done)
    }
}

// ---- the line itself --------------------------------------------------------

#[derive(Serialize)]
pub struct Greets {
    pub client_version: u16,
}

#[derive(Debug, Deserialize)]
pub struct Greeted {
    pub server_version: u16,
    pub accepted: bool,
}

#[derive(Serialize)]
pub struct Beats {
    pub sent_at_epoch: u64,
}

/// No more of an answer that comes in pieces; it goes under the number of the
/// question that began it.
#[derive(Serialize)]
pub struct Hush {
    pub stream_id: String,
}

// ---- signing in -------------------------------------------------------------

#[derive(Serialize)]
pub struct ChangePassword {
    pub current_password: String,
    pub new_password: String,
}

/// What a name and a password bring.
#[derive(Clone, Debug)]
pub enum SignedIn {
    In(AuthLoginResponse),
    /// A code from the phone is needed too; with a setup the phone is added first.
    Code(Option<SecondFactorSetup>),
}

impl Reads for SignedIn {
    fn reads(said: Said) -> Option<Self> {
        #[derive(Deserialize)]
        struct Needed {
            setup: Option<SecondFactorSetup>,
        }
        if said.is("AuthLoginResponseBody") {
            return said.read(&["AuthLoginResponseBody"]).map(SignedIn::In);
        }
        said.read(&["IamBody", "ResSecondFactorNeeded"]).map(|needed: Needed| SignedIn::Code(needed.setup))
    }
}

/// Who is signed in here.
#[derive(Serialize)]
pub struct Me;

/// The person signs out. The server writes it down.
#[derive(Serialize)]
pub struct Leaves;

/// For how long nobody has touched any window of the session.
#[derive(Serialize)]
pub struct Touched {
    pub idle_ms: u64,
}

/// After how long the session ends (0 for never), and for how long nobody was
/// there as far as the server knows: it sees other browsers and meetings too.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Presence {
    pub limit_ms: u64,
    pub idle_ms: u64,
}

// ---- the program around the screens -----------------------------------------

/// The applications this person can open.
#[derive(Serialize)]
pub struct Apps;

#[derive(Clone, Debug, Deserialize)]
pub struct AppList {
    pub apps: Vec<AppEntryWire>,
}

/// What the server calls itself.
#[derive(Serialize)]
pub struct Name;

#[derive(Clone, Debug, Deserialize)]
pub struct Named {
    pub hostname: String,
}

/// Tasks of processes that wait for this person. Only their number is wanted.
#[derive(Serialize)]
pub struct Tasks {
    scope: &'static str,
    offset: u32,
    limit: u32,
}

impl Tasks {
    pub fn mine() -> Tasks {
        Tasks { scope: "Mine", offset: 0, limit: 1 }
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct TaskCount {
    pub total: u32,
}

#[derive(Serialize)]
pub struct Services {
    engine_id_filter: Option<String>,
    category_filter: Option<String>,
}

impl Services {
    pub fn all() -> Services {
        Services { engine_id_filter: None, category_filter: None }
    }
}

#[derive(Serialize)]
pub struct Nodes;

#[derive(Serialize)]
pub struct Clusters;

#[derive(Serialize)]
pub struct Addons;

#[derive(Serialize)]
pub struct Users;

/// How many there are in the list that came. What they are is not read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Many(pub u32);

impl Reads for Many {
    fn reads(said: Said) -> Option<Self> {
        fn first_list(value: &Value) -> Option<usize> {
            match value {
                Value::Array(all) => Some(all.len()),
                Value::Map(own) => own.iter().find_map(|(_, inside)| first_list(inside)),
                _ => None,
            }
        }
        first_list(&said.0).map(|many| Many(many as u32))
    }
}

// ---- the chat ---------------------------------------------------------------

/// A piece of an answer in words.
#[derive(Debug)]
pub enum Piece {
    More(ChatStreamChunk),
    End(ChatStreamEnd),
}

impl Reads for Piece {
    fn reads(said: Said) -> Option<Self> {
        if said.is("ChatStreamEndBody") {
            return said.read(&["ChatStreamEndBody"]).map(Piece::End);
        }
        said.read(&["ChatStreamChunkBody"]).map(Piece::More)
    }
}

/// A piece of an answer that is also spoken.
#[derive(Debug)]
pub enum Spoken {
    More(FlowInvokeChunk),
    End(FlowInvokeEnd),
}

impl Reads for Spoken {
    fn reads(said: Said) -> Option<Self> {
        if said.is("FlowInvokeEndBody") {
            return said.read(&["FlowInvokeEndBody"]).map(Spoken::End);
        }
        said.read(&["FlowInvokeChunkBody"]).map(Spoken::More)
    }
}

#[derive(Serialize)]
pub struct Flows;

#[derive(Clone, Debug, Deserialize)]
pub struct FlowList {
    pub flows: Vec<FlowSummary>,
}

/// Which model answers a question about a picture.
#[derive(Serialize)]
pub struct WhoReads {
    pub flow_id: Option<String>,
    pub model_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Readers {
    pub reads: bool,
    pub models: Vec<PictureModel>,
    pub refusal: Option<NoReader>,
}

/// A part of a file that a question will name by `upload_id`.
#[derive(Serialize)]
pub struct Upload {
    pub upload_id: String,
    pub seq: u32,
    pub total_chunks: u32,
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
}

#[derive(Serialize)]
pub struct DropUpload {
    pub upload_id: String,
}

/// A part of a file an answer made.
#[derive(Serialize)]
pub struct ReadMade {
    pub id: String,
    pub offset: u64,
    pub length: u32,
}

#[derive(Debug, Deserialize)]
pub struct Made {
    #[serde(with = "serde_bytes")]
    pub bytes: Vec<u8>,
    pub total_size: u64,
    pub mime: String,
}

asks! {
    Greets: "MetaSchemaVersionCheck" => Greeted;
    Beats: "MetaHeartbeat" => Done;
    Hush: "StreamBody"/"CloseRequest" => Done;

    AuthLoginRequest: "AuthLoginRequestBody" => SignedIn;
    ChangePassword: "AuthPasswordChangeRequest" => Done;
    Me: "AuthMeRequest" (bare) => AuthMeResponse;
    MePreferencesGetRequest: "MePreferencesGetRequestBody" => MePreferencesGetResponse;
    Leaves: "IamBody"/"ReqLogout" (bare) => Done;
    Touched: "IamBody"/"ReqSessionActivity" => Presence;

    Apps: "AddonUiBody"/"ReqAppsList" (bare) => AppList;
    EnvironmentGetKindRequest: "EnvironmentPromotionBody"/"GetKindRequest" => EnvironmentGetKindResponse;
    Name: "MeshIdentityRequest" (bare) => Named;
    Tasks: "ProcessBody"/"TaskListRequest" => TaskCount;
    Services: "ServiceBody"/"ReqList" => Many;
    Nodes: "MeshNodeListRequest" (bare) => Many;
    Clusters: "ClusterListRequest" (bare) => Many;
    Addons: "AddonsListRequest" (bare) => Many;
    Users: "IamBody"/"ReqListUsers" (bare) => Many;

    ChatStreamRequest: "ChatStreamRequestBody" => Piece;
    ChatTurnsRequest: "ChatTurnsRequestBody" => ChatTurnsResponse;
    FlowInvokeRequest: "FlowInvokeRequestBody" => Spoken;
    Flows: "FlowListRequest" (bare) => FlowList;
    WhoReads: "ImageAppsBody"/"ModelsRequest" => Readers;
    Upload: "DocumentsBody"/"UploadChunkRequest" => Done;
    DropUpload: "DocumentsBody"/"UploadDiscardRequest" => Done;
    ReadMade: "DocumentsBody"/"GeneratedReadRequest" => Made;

    AgentRunEventsSubscribeRequest: "AgentsBody"/"RunEventsSubscribeRequest" => AgentRunEvent;
    AgentRunReplyRequest: "AgentsBody"/"RunReplyRequest" => AgentRunReplyResponse;
    AgentPermissionReplyRequest: "AgentsBody"/"PermissionReplyRequest" => AgentPermissionReplyResponse;
    AgentRunCancelRequest: "AgentsBody"/"RunCancelRequest" => AgentRunCancelResponse;
}

reads! {
    Greeted: "MetaSchemaVersionAck";
    AuthMeResponse: "AuthMeResponseBody";
    MePreferencesGetResponse: "MePreferencesGetResponseBody";
    Presence: "IamBody"/"ResSessionActivity";
    AppList: "AddonUiBody"/"ResAppsList";
    EnvironmentGetKindResponse: "EnvironmentPromotionBody"/"GetKindResponse";
    Named: "MeshIdentityResponseBody";
    TaskCount: "ProcessBody"/"TaskListResponse";
    ChatTurnsResponse: "ChatTurnsResponseBody";
    FlowList: "FlowListResponse";
    Readers: "ImageAppsBody"/"ModelsResponse";
    Made: "DocumentsBody"/"GeneratedReadResponse";
    AgentRunEvent: "AgentsBody"/"RunEvent";
    AgentRunReplyResponse: "AgentsBody"/"RunReplyResponse";
    AgentPermissionReplyResponse: "AgentsBody"/"PermissionReplyResponse";
    AgentRunCancelResponse: "AgentsBody"/"RunCancelResponse";
}

pub type MadeFile = GeneratedDocument;
