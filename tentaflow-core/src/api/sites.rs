// =============================================================================
// File: api/sites.rs - the sites whose pages may use the API from a browser
//
// A browser lets a page of another site read an answer of this server only when
// the answer names that site (CORS). It is named when an administrator has put
// it on the list; the list starts empty. No answer names every site, and none
// allows cookies: a page signs in with an API key like any other program.
// Programs do not look at any of this.
// =============================================================================

use anyhow::Result;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use rusqlite::{OptionalExtension, Transaction};
use serde::{Deserialize, Serialize};

use super::{no_body, AnswerBody};
use crate::db::{repository, DbPool};

/// The list, as JSON; one for all nodes.
pub const KEY: &str = "api.allowed_sites";
const MOST: usize = 200;
/// How long a browser may go without asking again: a site taken off the list
/// loses the API within it.
const ASK_AGAIN_SECS: &str = "600";
const METHODS: &str = "GET, POST, PUT, DELETE";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Site {
    pub address: String,
    pub added_at: i64,
    /// The id of the account.
    pub added_by: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SiteError {
    #[error("this is not the address of a site: write it like https://portal.example.org")]
    NotASite,
    #[error("the list is full: remove a site that no longer needs the API")]
    TooMany,
}

/// The site an address belongs to, the way a browser names it.
fn site_of(address: &str) -> Option<String> {
    let url = url::Url::parse(address.trim()).ok()?;
    let host = url.host_str()?;
    let fits = matches!(url.scheme(), "http" | "https") && !host.contains('*');
    fits.then(|| url.origin().ascii_serialization())
}

pub fn list(db: &DbPool) -> Result<Vec<Site>> {
    read(repository::get_setting(db, KEY)?)
}

fn read(stored: Option<String>) -> Result<Vec<Site>> {
    match stored.filter(|text| !text.is_empty()) {
        Some(text) => Ok(serde_json::from_str(&text)?),
        None => Ok(Vec::new()),
    }
}

/// Puts the site on the list, once.
pub fn add(db: &DbPool, address: &str, by: &str, node_id: &str) -> Result<Vec<Site>> {
    let site = site_of(address).ok_or(SiteError::NotASite)?;
    change(db, "api.site.add", &site, by, node_id, |sites| {
        if sites.iter().any(|known| known.address == site) {
            return Ok(false);
        }
        if sites.len() >= MOST {
            return Err(SiteError::TooMany.into());
        }
        sites.push(Site {
            address: site.clone(),
            added_at: chrono::Utc::now().timestamp_millis(),
            added_by: by.to_string(),
        });
        sites.sort_by(|a, b| a.address.cmp(&b.address));
        Ok(true)
    })
}

pub fn remove(db: &DbPool, address: &str, by: &str, node_id: &str) -> Result<Vec<Site>> {
    change(db, "api.site.remove", address, by, node_id, |sites| {
        let before = sites.len();
        sites.retain(|site| site.address != address);
        Ok(sites.len() != before)
    })
}

/// The list and the entry in the audit log change together, and only when
/// `edit` says that something changed.
fn change(
    db: &DbPool,
    action: &str,
    site: &str,
    by: &str,
    node_id: &str,
    edit: impl FnOnce(&mut Vec<Site>) -> Result<bool>,
) -> Result<Vec<Site>> {
    repository::with_writer_tx(db, |tx| {
        let mut sites = read(stored(tx)?)?;
        if edit(&mut sites)? {
            repository::set_setting_tx(tx, KEY, &serde_json::to_string(&sites)?)?;
            let resource = format!("site:{site}");
            repository::log_audit_tx(
                tx,
                Some(by),
                None,
                action,
                Some(&resource),
                None,
                None,
                Some(node_id),
            )?;
        }
        Ok(sites)
    })
}

fn stored(tx: &Transaction<'_>) -> Result<Option<String>> {
    let sql = "SELECT value FROM settings WHERE key = ?1";
    Ok(tx.query_row(sql, [KEY], |row| row.get(0)).optional()?)
}

/// A request to the API that a page of some site has sent.
pub struct FromPage {
    site: HeaderValue,
    /// The browser asks, before the request itself, whether it may send it.
    may_i: Option<MayI>,
}

struct MayI {
    headers: Option<HeaderValue>,
}

impl FromPage {
    /// `None` for a program, and for what is not the API.
    pub fn of<B>(req: &Request<B>) -> Option<Self> {
        let headers = req.headers();
        let site = headers.get(header::ORIGIN)?.clone();
        if !super::unified_server::is_openai_path(req.uri().path()) {
            return None;
        }
        let asks = req.method() == Method::OPTIONS
            && headers.contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
        let may_i = asks.then(|| MayI {
            headers: headers.get(header::ACCESS_CONTROL_REQUEST_HEADERS).cloned(),
        });
        Some(Self { site, may_i })
    }

    fn is_allowed(&self, db: &DbPool) -> bool {
        let Ok(site) = self.site.to_str() else {
            return false;
        };
        match list(db) {
            Ok(sites) => sites.iter().any(|known| known.address == site),
            Err(e) => {
                tracing::warn!("the sites that may use the API were not read: {e:#}");
                false
            }
        }
    }
}

/// Answers a page: whether it may ask at all, and what `served` says with the
/// name of its site when it may read it.
pub async fn answer_page<E>(
    page: Option<FromPage>,
    db: DbPool,
    served: impl std::future::Future<Output = Result<Response<AnswerBody>, E>>,
) -> Result<Response<AnswerBody>, E> {
    let Some(page) = page else {
        return served.await;
    };
    let allowed = page.is_allowed(&db);
    let mut answer = match &page.may_i {
        Some(may_i) => yes_or_no(allowed, may_i),
        None => served.await?,
    };
    // One address answers differently to different sites, also from a cache.
    let headers = answer.headers_mut();
    headers.append(header::VARY, HeaderValue::from_static("Origin"));
    if allowed {
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, page.site);
    }
    Ok(answer)
}

fn yes_or_no(allowed: bool, may_i: &MayI) -> Response<AnswerBody> {
    let mut answer = Response::new(no_body());
    if !allowed {
        *answer.status_mut() = StatusCode::FORBIDDEN;
        return answer;
    }
    *answer.status_mut() = StatusCode::NO_CONTENT;
    let headers: &mut HeaderMap = answer.headers_mut();
    let mut say = |name: HeaderName, value: &'static str| {
        headers.insert(name, HeaderValue::from_static(value));
    };
    say(header::ACCESS_CONTROL_ALLOW_METHODS, METHODS);
    say(header::ACCESS_CONTROL_MAX_AGE, ASK_AGAIN_SECS);
    // A site on the list may send any header; the libraries add their own.
    if let Some(asked) = &may_i.headers {
        headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, asked.clone());
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    const PORTAL: &str = "https://portal.example.org";

    fn node() -> (DbPool, String) {
        let db = crate::db::init(std::path::Path::new(":memory:")).unwrap();
        let who = repository::create_user_account(&db, "szefowa", "h", "Szefowa", "").unwrap();
        (db, who)
    }

    fn request(method: &str, path: &str, headers: &[(&str, &str)]) -> Request<()> {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        request.body(()).unwrap()
    }

    async fn answered(db: &DbPool, request: &Request<()>) -> Response<AnswerBody> {
        let served =
            async { Ok::<_, ()>(Response::builder().status(401).body(no_body()).unwrap()) };
        answer_page(FromPage::of(request), db.clone(), served)
            .await
            .unwrap()
    }

    fn said<'a>(answer: &'a Response<AnswerBody>, name: &str) -> Option<&'a str> {
        answer.headers().get(name).map(|v| v.to_str().unwrap())
    }

    #[tokio::test]
    async fn only_a_site_on_the_list_may_ask_from_a_browser_and_read_the_answer() {
        let (db, who) = node();
        let may_i = |site: &str| {
            request(
                "OPTIONS",
                "/v1/chat/completions",
                &[
                    ("origin", site),
                    ("access-control-request-method", "POST"),
                    (
                        "access-control-request-headers",
                        "authorization, x-stainless-os",
                    ),
                ],
            )
        };
        let asks = |site: &str| request("GET", "/v1/models", &[("origin", site)]);

        // The list starts empty.
        let no = answered(&db, &may_i(PORTAL)).await;
        assert_eq!(no.status(), 403);
        assert_eq!(said(&no, "access-control-allow-origin"), None);

        add(&db, "https://Portal.example.org:443/start?x=1", &who, "").unwrap();
        let yes = answered(&db, &may_i(PORTAL)).await;
        assert_eq!(yes.status(), 204, "before the API key is asked for");
        assert_eq!(said(&yes, "access-control-allow-origin"), Some(PORTAL));
        assert_eq!(said(&yes, "vary"), Some("Origin"));
        let headers = said(&yes, "access-control-allow-headers");
        assert_eq!(headers, Some("authorization, x-stainless-os"));
        assert!(said(&yes, "access-control-allow-methods")
            .unwrap()
            .contains("POST"));

        // The page reads also a refusal, to say what is wrong.
        let refused = answered(&db, &asks(PORTAL)).await;
        assert_eq!(refused.status(), 401);
        assert_eq!(said(&refused, "access-control-allow-origin"), Some(PORTAL));

        for site in [
            "http://portal.example.org",
            "https://portal.example.org:8443",
            "https://portal.example.org.evil.example",
            "null",
        ] {
            assert_eq!(answered(&db, &may_i(site)).await.status(), 403, "{site}");
            let other = answered(&db, &asks(site)).await;
            assert_eq!(said(&other, "access-control-allow-origin"), None, "{site}");
        }
        for answer in [&yes, &refused] {
            assert_eq!(said(answer, "access-control-allow-credentials"), None);
        }

        // A program sends no site, and the console is not the API.
        let program = answered(&db, &request("GET", "/v1/models", &[])).await;
        assert_eq!(said(&program, "vary"), None);
        let console = request("GET", "/api/sso/callback", &[("origin", PORTAL)]);
        let console = answered(&db, &console).await;
        assert_eq!(said(&console, "access-control-allow-origin"), None);

        remove(&db, PORTAL, &who, "").unwrap();
        assert_eq!(answered(&db, &may_i(PORTAL)).await.status(), 403);
    }

    #[test]
    fn the_list_takes_addresses_of_sites_and_the_log_says_who_changed_it() {
        let (db, who) = node();
        for wrong in [
            "",
            "*",
            "https://*.example.org",
            "portal",
            "file:///etc/passwd",
        ] {
            let refused = add(&db, wrong, &who, "").unwrap_err();
            assert!(refused.is::<SiteError>(), "{wrong}");
        }
        let sites = add(&db, PORTAL, &who, "").unwrap();
        assert_eq!(
            (sites[0].address.as_str(), &sites[0].added_by),
            (PORTAL, &who)
        );
        assert_eq!(add(&db, PORTAL, &who, "").unwrap(), sites, "once");
        assert_eq!(
            remove(&db, "https://other.example.org", &who, "").unwrap(),
            sites
        );
        assert_eq!(remove(&db, PORTAL, &who, "").unwrap(), []);

        let conn = db.read().unwrap();
        let mut entries = conn
            .prepare("SELECT action, resource FROM audit_log WHERE action LIKE 'api.site.%'")
            .unwrap();
        let entries: Vec<(String, String)> = entries
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let entry = |action: &str| (action.to_string(), format!("site:{PORTAL}"));
        assert_eq!(entries, [entry("api.site.add"), entry("api.site.remove")]);
    }
}
