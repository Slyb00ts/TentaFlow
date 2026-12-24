// ===== File: alerts.rs - what goes wrong on this node, who is told and the mail server =====

use serde::{Deserialize, Serialize};

/// The mail server the letters go through, for all nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailServer {
    pub host: String,
    pub port: u16,
    /// `tls`, `start_tls` or `none`.
    pub protection: String,
    /// Empty when the server asks nobody to sign in.
    pub login: String,
    /// The address the letters come from.
    pub from: String,
    /// The certificate of the authority of the server, in PEM; may be empty.
    pub authority: String,
    /// The domains the flows may write to, `*` for all; empty: they send no letters.
    pub flows_to: Vec<String>,
    /// Whether a password is stored. It never travels back.
    pub has_password: bool,
}

/// Somebody who is told when something goes wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertRecipient {
    /// An e-mail address, or the web address of a program. Of a web address only
    /// the server is told back: the rest is often a secret.
    pub address: String,
    /// `services`, `nodes`, `storage`, `flows`, `security`.
    pub about: Vec<String>,
    /// The language of the letters.
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertNotSent {
    pub address: String,
    /// A code: `no_server`, `unreachable`, `certificate`, `protection`, `sign_in`,
    /// `refused`, `web_refused`.
    pub problem: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemAlert {
    pub id: i64,
    pub about: String,
    /// What happened, in the language asked for.
    pub text: String,
    /// What the program itself said; may be empty.
    pub detail: String,
    pub began_at_ms: i64,
    /// `None` while it lasts.
    pub ended_at_ms: Option<i64>,
    /// Something that happened once and has no end.
    pub event: bool,
    pub sent_to: Vec<String>,
    pub not_sent_to: Vec<AlertNotSent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertsPayload {
    StateRequest {
        language: String,
    },
    StateResponse {
        server: Option<MailServer>,
        recipients: Vec<AlertRecipient>,
        alerts: Vec<SystemAlert>,
        /// The name of the server the alerts are from.
        node: String,
    },
    /// `None` for `server`: no letters are sent. `password`: `None` leaves the one
    /// that is stored.
    ServerSetRequest {
        server: Option<MailServer>,
        password: Option<String>,
    },
    /// `instead_of`: the address the recipient had, as it was told, when one is
    /// changed.
    RecipientSetRequest {
        recipient: AlertRecipient,
        instead_of: Option<String>,
    },
    RecipientRemoveRequest {
        address: String,
    },
    ChangedResponse {},
    /// A trial letter to an address, or to a recipient as it was told.
    TrialRequest {
        address: String,
        language: String,
    },
    /// `problem`: a code as in `AlertNotSent`; `said`: what the server answered.
    TrialResponse {
        problem: Option<String>,
        said: String,
    },
}
