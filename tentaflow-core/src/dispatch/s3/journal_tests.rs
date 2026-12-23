//! What an auditor and an administrator read of the access log of a store that
//! runs.

use tentaflow_protocol::s3::{S3AccessEntry, S3AccessLogFilters};
use tentaflow_protocol::{AuditLogFilters, AuditLogListRequest};
use tentaflow_s3::sign::Unsigned;

use super::live::Live;
use super::tests::ctx_in;
use super::*;
use crate::auth::ready_roles::right;

const B: &str = "badania";
const PATIENT: &str = "wyniki/85010112345.csv";

struct Page {
    records: Vec<S3AccessEntry>,
    next: Option<String>,
    names_hidden: bool,
}

fn read(
    ctx: &HandlerContext,
    filters: S3AccessLogFilters,
    before: Option<String>,
    limit: u32,
) -> Result<Page, ProtocolError> {
    let question = S3Payload::AccessLogRequest {
        filters,
        before,
        limit,
    };
    match super::tests::send(ctx, question)? {
        S3Payload::AccessLogResponse {
            records,
            next,
            names_hidden,
            away,
        } => {
            assert!(away.is_empty());
            Ok(Page {
                records,
                next,
                names_hidden,
            })
        }
        other => panic!("{other:?}"),
    }
}

/// Somebody who only reads the log: no right to the store.
fn auditor(live: &Live) -> HandlerContext {
    let id = live.user("auditor", &[]);
    let mut ctx = live.ctx(&id);
    let org = ctx.org_context.as_mut().unwrap();
    org.permissions.insert(right::AUDIT_READ.to_string());
    ctx
}

async fn put(live: &Live, key: &(String, String), object: &str) {
    let call = Unsigned {
        method: "PUT",
        bucket: B,
        key: Some(object),
        ..Default::default()
    };
    let got = live.s3(key, call, b"dane").await;
    assert!(got.ok(), "{got:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_auditor_reads_who_did_what_with_the_files_but_not_their_names() {
    let live = Live::start("journal-names");
    let anna = live.user("anna", &["s3.read", "s3.write"]);
    live.bucket(B, &anna, false).await;
    let key = live.key(&anna);
    put(&live, &key, PATIENT).await;
    put(&live, &key, PATIENT).await;
    put(&live, &key, "wyniki/85010112346.csv").await;

    let everything = S3AccessLogFilters::default;
    let puts = |page: Page| -> Vec<S3AccessEntry> {
        let put = |r: &S3AccessEntry| r.operation.as_deref() == Some("PutObject");
        page.records.into_iter().filter(put).collect()
    };
    let refused = read(&live.ctx(&anna), everything(), None, 50);
    let refused = refused.map(|_| ()).unwrap_err();
    assert_eq!(refused.code, ProtocolErrorCode::PolicyDenied);

    let page = read(&auditor(&live), everything(), None, 50).unwrap();
    assert!(page.names_hidden);
    let seen = puts(page);
    assert_eq!(seen.len(), 3);
    let [other, second, first] = &seen[..] else {
        unreachable!()
    };
    assert_eq!(first.object, second.object);
    assert_ne!(first.object, other.object);
    let mark = first.object.as_deref().unwrap();
    assert!(
        mark.ends_with(".csv") && !mark.contains("85010112345"),
        "{mark}"
    );
    assert_eq!(first.who.as_deref(), Some("anna"));
    assert_eq!(first.bucket.as_deref(), Some(B));
    assert_eq!((first.status, first.bytes_in), (200, 4));
    assert!(first.from.is_some());

    let admin = ctx_in(&live.state, &live.admin, true, "org-1", Some("admin"));
    let page = read(&admin, everything(), None, 50).unwrap();
    assert!(!page.names_hidden);
    assert_eq!(puts(page)[2].object.as_deref(), Some(PATIENT));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_log_is_read_by_page_and_by_person_and_by_result() {
    let live = Live::start("journal-pages");
    let anna = live.user("anna", &["s3.read", "s3.write"]);
    let marek = live.user("marek", &["s3.read", "s3.write"]);
    live.bucket(B, &anna, false).await;
    let key = live.key(&anna);
    for i in 0..5 {
        put(&live, &key, &format!("plik-{i}.csv")).await;
    }
    let call = Unsigned {
        method: "GET",
        bucket: B,
        key: Some("plik-0.csv"),
        ..Default::default()
    };
    assert_eq!(live.s3(&live.key(&marek), call, b"").await.status, 403);

    let auditor = auditor(&live);
    let all = read(&auditor, S3AccessLogFilters::default(), None, 50).unwrap();
    assert_eq!(all.next, None);
    let (mut paged, mut before) = (Vec::new(), None);
    loop {
        let page = read(&auditor, S3AccessLogFilters::default(), before, 2).unwrap();
        assert!(page.records.len() <= 2);
        paged.extend(page.records);
        before = page.next;
        if before.is_none() {
            break;
        }
    }
    assert_eq!(paged, all.records);

    let of = |filters: S3AccessLogFilters| read(&auditor, filters, None, 50).unwrap().records;
    let marek_did = of(S3AccessLogFilters {
        person: Some("MAR".into()),
        ..Default::default()
    });
    assert_eq!(marek_did.len(), 1);
    assert_eq!(marek_did[0].error_code.as_deref(), Some("AccessDenied"));
    let refused = of(S3AccessLogFilters {
        refused: true,
        ..Default::default()
    });
    assert_eq!(refused, marek_did);
    assert!(of(S3AccessLogFilters {
        bucket: Some("inny".into()),
        ..Default::default()
    })
    .is_empty());
}

/// The audit log names objects too, and a search in it would confirm a guess.
#[tokio::test(flavor = "multi_thread")]
async fn the_audit_log_gives_an_auditor_no_name_of_an_object() {
    let live = Live::start("journal-audit");
    let entry = |action: &str, resource: &str, details: serde_json::Value| {
        repository::log_audit(
            &live.state.db,
            Some(&live.admin),
            Some(&live.inst),
            action,
            Some(resource),
            Some(&details.to_string()),
            None,
            None,
        )
        .unwrap();
    };
    entry(
        "s3.retention.change",
        &format!("s3_object:{B}/{PATIENT}"),
        serde_json::json!({"principal": "user:x", "details": {"copied_from": PATIENT}}),
    );
    entry(
        "s3.object.purge",
        &format!("s3_bucket:{B}"),
        serde_json::json!({"keys": [PATIENT]}),
    );
    let ask = |ctx: &HandlerContext, search: Option<&str>| {
        let request = MessageBody::AuditLogListRequestBody(AuditLogListRequest {
            filters: AuditLogFilters {
                search: search.map(str::to_string),
                addon_id: Some(live.inst.clone()),
                ..Default::default()
            },
            offset: 0,
            limit: 50,
        });
        match crate::dispatch::handlers::audit_log_list(&request, ctx).unwrap() {
            MessageBody::AuditLogListResponseBody(answer) => answer.entries,
            other => panic!("{other:?}"),
        }
    };
    let auditor = auditor(&live);
    let seen = ask(&auditor, None);
    let text = format!("{seen:?}");
    assert!(!text.contains("85010112345"), "{text}");
    let changed = seen.iter().find(|e| e.action == "s3.retention.change");
    let resource = changed.unwrap().resource.as_deref().unwrap();
    assert!(
        resource.starts_with("s3_object:badania/") && resource.ends_with(".csv"),
        "{resource}"
    );
    assert!(ask(&auditor, Some("85010112345")).is_empty());

    let admin = ctx_in(&live.state, &live.admin, true, "org-1", Some("admin"));
    assert_eq!(ask(&admin, Some("85010112345")).len(), 2);
}
