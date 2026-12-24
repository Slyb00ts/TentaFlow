// ===== File: dispatch/alerts.rs - what goes wrong on this node, who is told, and the mail server =====
//
// An administrator changes everything here; whoever may read the settings of the
// node sees it. The password of the mail server is never told, and of the web
// address of a program only its server.
//
// An error carries a code the console says in the user's language.

use tentaflow_macros::{handler, observed, policy};
use tentaflow_protocol::alerts::{
    AlertNotSent, AlertRecipient, AlertsPayload as P, MailServer, SystemAlert,
};
use tentaflow_protocol::{MessageBody, ProtocolError};

use super::handlers::{push_shared_secrets, require_user_id, user_id_to_uuid};
use super::{read_rights, HandlerContext, SessionAuthKind};
use crate::auth::ready_roles::right;
use crate::crypto::SettingsCipher;
use crate::db::DbPool;
use crate::services::alerts::recipients::{self, Recipient};
use crate::services::alerts::words::{self, Clock};
use crate::services::alerts::{post, store, About};
use crate::services::mail::{self, Protection};

/// So many alerts the screen shows, the ones that last first.
const SHOWN: u32 = 50;

#[handler(variant = "AlertsBody", since = (1, 0))]
#[policy(UserSession)]
#[observed]
pub async fn alerts_dispatch(
    req: &MessageBody,
    ctx: &HandlerContext,
) -> Result<MessageBody, ProtocolError> {
    let MessageBody::AlertsBody(payload) = req else {
        return Err(ProtocolError::bad_request("expected AlertsBody"));
    };
    let user = user_id_to_uuid(&require_user_id(ctx)?);
    if matches!(payload, P::StateRequest { .. }) {
        read_rights::require(ctx, right::SYSTEM_READ)?;
    } else if !SessionAuthKind::Admin.session_satisfies(&ctx.session) {
        return Err(super::no_right("alerts_admin_only"));
    }
    let node = Node {
        db: ctx.state.db.clone(),
        cipher: ctx.state.settings_cipher.clone(),
        node_id: ctx.state.local_node_id.to_string(),
        user,
    };
    let payload = payload.clone();
    if let P::TrialRequest { address, language } = &payload {
        return node
            .trial(address, language)
            .await
            .map(MessageBody::AlertsBody);
    }
    let work = crate::audit::client::carry(move || node.answer(payload));
    let (answer, secret_changed) = tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ProtocolError::internal(format!("alerts: {e}")))??;
    if secret_changed {
        push_shared_secrets(ctx);
    }
    Ok(MessageBody::AlertsBody(answer))
}

struct Node {
    db: DbPool,
    cipher: std::sync::Arc<SettingsCipher>,
    node_id: String,
    /// Who asks.
    user: String,
}

fn refusal(error: anyhow::Error) -> ProtocolError {
    let theirs = error.is::<mail::Wrong>() || error.is::<recipients::Wrong>();
    if theirs {
        return ProtocolError::bad_request(error.to_string());
    }
    tracing::error!("alerts: {error:#}");
    ProtocolError::internal("internal")
}

impl Node {
    /// The answer, and whether the password of the mail server changed.
    fn answer(&self, payload: P) -> Result<(P, bool), ProtocolError> {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let mut secret_changed = false;
        match payload {
            P::StateRequest { language } => {
                return Ok((self.state(&language).map_err(refusal)?, false));
            }
            P::ServerSetRequest { server, password } => {
                let server = server.map(server_of).transpose()?;
                secret_changed = mail::put(
                    &self.db,
                    &self.cipher,
                    server,
                    password.as_deref(),
                    &self.user,
                    &self.node_id,
                )
                .map_err(refusal)?;
                store::try_again(&self.db, now_ms)
                    .and_then(|()| mail::outbox::try_again(&self.db, now_ms))
                    .map_err(refusal)?;
            }
            P::RecipientSetRequest {
                recipient,
                instead_of,
            } => {
                let recipient = Recipient {
                    about: recipient
                        .about
                        .iter()
                        .filter_map(|name| About::parse(name))
                        .collect(),
                    address: recipient.address,
                    language: recipient.language,
                };
                let instead_of = instead_of.as_deref();
                recipients::put(&self.db, recipient, instead_of, &self.user, &self.node_id)
                    .map_err(refusal)?;
            }
            P::RecipientRemoveRequest { address } => {
                recipients::remove(&self.db, &address, &self.user, &self.node_id)
                    .map_err(refusal)?;
            }
            _ => return Err(ProtocolError::bad_request("expected a request of alerts")),
        }
        Ok((P::ChangedResponse {}, secret_changed))
    }

    fn state(&self, language: &str) -> anyhow::Result<P> {
        let has_password = mail::password(&self.db, &self.cipher)?.is_some();
        let server = mail::server(&self.db)?.map(|server| MailServer {
            host: server.host,
            port: server.port,
            protection: server.protection.as_str().into(),
            login: server.login,
            from: server.from,
            authority: server.authority,
            flows_to: server.flows_to,
            has_password,
        });
        let recipients = recipients::list(&self.db)?
            .into_iter()
            .map(|one| AlertRecipient {
                address: recipients::shown(&one.address),
                about: one
                    .about
                    .iter()
                    .map(|about| about.as_str().into())
                    .collect(),
                language: one.language,
            })
            .collect();
        let clock = Clock::of(&self.db);
        let alerts = store::history(&self.db, SHOWN)?
            .into_iter()
            .map(|told| SystemAlert {
                id: told.id,
                about: told.kind.about().as_str().into(),
                text: words::sentence(language, told.kind, &told.params, false, clock),
                detail: told.params.get("detail").cloned().unwrap_or_default(),
                began_at_ms: told.began_at_ms,
                ended_at_ms: told.ended_at_ms,
                event: told.kind.is_event(),
                sent_to: told
                    .sent_to
                    .iter()
                    .map(|to| recipients::shown(to))
                    .collect(),
                not_sent_to: told
                    .not_sent_to
                    .into_iter()
                    .map(|(to, problem)| AlertNotSent {
                        address: recipients::shown(&to),
                        problem,
                    })
                    .collect(),
            })
            .collect();
        Ok(P::StateResponse {
            server,
            recipients,
            alerts,
            node: words::node_name(),
        })
    }

    async fn trial(&self, address: &str, language: &str) -> Result<P, ProtocolError> {
        let address = address.trim();
        let known = recipients::list(&self.db).map_err(refusal)?;
        let known = known
            .iter()
            .find(|one| recipients::shown(&one.address) == address);
        let to = known.map_or(address, |one| one.address.as_str());
        if !recipients::is_web(to) && !mail::is_address(to) {
            return Err(refusal(recipients::Wrong::Address.into()));
        }
        let sent = post::trial(&self.db, &self.cipher, to, language)
            .await
            .map_err(refusal)?;
        let failed = sent.err();
        Ok(P::TrialResponse {
            problem: failed.as_ref().map(|why| why.trouble.code().into()),
            said: failed.map(|why| why.said).unwrap_or_default(),
        })
    }
}

fn server_of(typed: MailServer) -> Result<mail::Server, ProtocolError> {
    let protection = Protection::parse(&typed.protection)
        .ok_or_else(|| ProtocolError::bad_request("unknown protection of the connection"))?;
    Ok(mail::Server {
        host: typed.host.trim().to_string(),
        port: typed.port,
        protection,
        login: typed.login.trim().to_string(),
        from: typed.from.trim().to_string(),
        authority: typed.authority.trim().to_string(),
        flows_to: typed.flows_to.iter().map(|one| domain_of(one)).collect(),
    })
}

/// People write a domain as they see it in an address: `@Szpital.pl`.
fn domain_of(typed: &str) -> String {
    typed.trim().trim_start_matches('@').to_lowercase()
}

/// `dispatch::find` keys the registry by the name of the request inside the
/// family, so each one needs its own entry.
macro_rules! register {
    ($variant:literal, $auth:ident, $metric:literal) => {
        ::inventory::submit! {
            crate::dispatch::HandlerMeta {
                variant_name: $variant,
                since_major: 1,
                since_minor: 0,
                required_auth: SessionAuthKind::$auth,
                metric_name: $metric,
                dispatch_fn: __tentaflow_dispatch_alerts_dispatch,
            }
        }
    };
}

register!(
    "AlertsStateRequest",
    UserSession,
    "tentaflow_ws_handler_alerts_state"
);
register!(
    "AlertsServerSetRequest",
    Admin,
    "tentaflow_ws_handler_alerts_server_set"
);
register!(
    "AlertsRecipientSetRequest",
    Admin,
    "tentaflow_ws_handler_alerts_recipient_set"
);
register!(
    "AlertsRecipientRemoveRequest",
    Admin,
    "tentaflow_ws_handler_alerts_recipient_remove"
);
register!(
    "AlertsTrialRequest",
    Admin,
    "tentaflow_ws_handler_alerts_trial"
);

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use tentaflow_protocol::{ProtocolErrorCode, SessionAuth, SettingEntry, SettingsUpdateRequest};

    use super::*;
    use crate::db::repository;
    use crate::dispatch::{dispatch, test_handler_context, AppState};
    use crate::services::mail::tests::{MailHouse, Rules};
    use crate::services::rbac::middleware::SessionOrgContext;

    /// The connection of an account the database begins with, or of a new one.
    fn connection(state: &Arc<AppState>, role: &str) -> HandlerContext {
        let accounts = repository::list_user_accounts(&state.db).unwrap();
        let id = match accounts.into_iter().find(|account| account.is_admin) {
            Some(admin) if role == "admin" => admin.id,
            _ => repository::create_user_account(&state.db, role, "h", role, "").unwrap(),
        };
        let sql = "UPDATE user_accounts SET must_change_password = 0 WHERE id = ?1";
        state.db.write().unwrap().execute(sql, [&id]).unwrap();
        let mut ctx = test_handler_context(state.clone(), None, None);
        ctx.session = SessionAuth::UserSession {
            user_id: uuid::Uuid::parse_str(&id).unwrap().into_bytes(),
            role: Some(role.into()),
        };
        let org = SessionOrgContext::of_user(state.db.clone(), id).current();
        ctx.org_context = org.map(|org| (*org).clone());
        ctx
    }

    async fn ask(ctx: &HandlerContext, payload: P) -> Result<P, ProtocolError> {
        match dispatch(&MessageBody::AlertsBody(payload), ctx).await.0 {
            MessageBody::AlertsBody(answer) => Ok(answer),
            MessageBody::Error(error) => Err(error),
            other => panic!("{other:?}"),
        }
    }

    fn state_request() -> P {
        P::StateRequest {
            language: "pl".into(),
        }
    }

    fn poczta() -> MailServer {
        MailServer {
            host: " poczta.szpital.pl ".into(),
            port: 587,
            protection: "start_tls".into(),
            login: "tentaflow".into(),
            from: "tentaflow@szpital.pl".into(),
            authority: String::new(),
            flows_to: vec!["@Szpital.pl ".into()],
            has_password: false,
        }
    }

    #[tokio::test]
    async fn only_an_administrator_changes_who_is_told_and_nobody_reads_the_secrets() {
        let state = AppState::for_test();
        let (admin, person) = (connection(&state, "admin"), connection(&state, "user"));
        let set = P::ServerSetRequest {
            server: Some(poczta()),
            password: Some("tajne-1".into()),
        };
        for request in [state_request(), set.clone()] {
            let refused = ask(&person, request).await.unwrap_err();
            assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);
        }
        assert_eq!(ask(&admin, set).await, Ok(P::ChangedResponse {}));
        let program = P::RecipientSetRequest {
            recipient: AlertRecipient {
                address: "https://dyzur.example.com/hook/tajne-2".into(),
                about: vec!["security".into(), "of_the_future".into()],
                language: "pl".into(),
            },
            instead_of: None,
        };
        assert_eq!(ask(&admin, program).await, Ok(P::ChangedResponse {}));

        let answer = ask(&admin, state_request()).await.unwrap();
        assert!(!format!("{answer:?}").contains("tajne"), "{answer:?}");
        let P::StateResponse {
            server, recipients, ..
        } = answer
        else {
            panic!("the state")
        };
        let expected = MailServer {
            host: "poczta.szpital.pl".into(),
            flows_to: vec!["szpital.pl".into()],
            has_password: true,
            ..poczta()
        };
        assert_eq!(server, Some(expected));
        assert_eq!(recipients[0].address, "https://dyzur.example.com/…");
        assert_eq!(recipients[0].about, ["security"]);

        let list = dispatch(&MessageBody::SettingsListRequest, &admin).await.0;
        assert!(!format!("{list:?}").contains("tajne"), "{list:?}");

        // The general settings do not go around the checks.
        for key in ["mail.server", "mail.server_password", "alerts.recipients"] {
            let request = MessageBody::SettingsUpdateRequestBody(SettingsUpdateRequest {
                entries: vec![SettingEntry {
                    key: key.into(),
                    value: "[]".into(),
                    is_secret: false,
                }],
            });
            let answer = dispatch(&request, &admin).await.0;
            assert!(matches!(answer, MessageBody::Error(_)), "{key}: {answer:?}");
        }
    }

    #[tokio::test]
    async fn a_trial_letter_says_whether_letters_arrive() {
        let state = AppState::for_test();
        let admin = connection(&state, "admin");
        let try_it = |address: &str| P::TrialRequest {
            address: address.into(),
            language: "pl".into(),
        };
        let problem = |answer: Result<P, ProtocolError>| match answer {
            Ok(P::TrialResponse { problem, .. }) => problem,
            other => panic!("{other:?}"),
        };
        let anna = "anna@szpital.pl";
        assert_eq!(
            problem(ask(&admin, try_it(anna)).await).as_deref(),
            Some("no_server")
        );
        assert_eq!(
            ask(&admin, try_it("anna")).await.unwrap_err().message,
            "alerts_address"
        );
        let inside = ask(&admin, try_it("https://127.0.0.1/hook")).await;
        assert_eq!(problem(inside).as_deref(), Some("web_refused"));

        let house = MailHouse::open(Rules::default()).await;
        let server = MailServer {
            host: "127.0.0.1".into(),
            port: house.port,
            protection: "none".into(),
            login: String::new(),
            ..poczta()
        };
        let set = P::ServerSetRequest {
            server: Some(server),
            password: None,
        };
        ask(&admin, set).await.unwrap();
        assert_eq!(problem(ask(&admin, try_it(anna)).await), None);
        let letters = house.letters();
        assert!(
            letters[0].text.contains("wiadomość próbna"),
            "{}",
            letters[0].text
        );
    }
}
