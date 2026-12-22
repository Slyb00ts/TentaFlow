// ============ File: privacy_tests.rs - Enforce the final broker boundary, including failed writes and rerouted records. ============

use super::*;
use crate::auth::actor::ActorKind;
use tentaflow_protocol::compliance::ReleaseProfile;

const TOPIC: &str = "payments.anonymous";
const AUTHOR: &str = "5f0c6f3e-2a7b-4c1d-9e84-7b1d2c3a4f50";
// Minted by the broker for a real publish and once masked as if it were personal data.
const RUN: &str = "01a29cd7-15ec-7310-8d45-78ea782269b0";

fn stored(svc: &BusService, ctx: &BusCallContext, topic: &str) -> Vec<FetchedRecordMeta> {
    svc.peek(ctx, topic, 0, 0, 10, 4096).unwrap().records
}

fn header<'a>(record: &'a FetchedRecordMeta, name: &str) -> Option<&'a str> {
    record
        .headers
        .iter()
        .find(|(key, _)| key.as_ref() == name.as_bytes())
        .map(|(_, value)| std::str::from_utf8(value).unwrap())
}

/// What the catalogue says about the raw batches of the topic, oldest first.
fn input_decisions(svc: &BusService) -> Vec<(String, String, String)> {
    let conn = svc.db.read().unwrap();
    let mut query = conn
        .prepare(
            "SELECT s.status,s.reason,s.categories FROM data_assessments s
             JOIN data_assets a USING(org_id,asset_id)
             WHERE a.kind='bus_input' AND a.name=?1 ORDER BY s.rowid",
        )
        .unwrap();
    let rows = query
        .query_map([TOPIC], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    rows.collect::<Result<_, _>>().unwrap()
}

fn protected_topic(enabled: bool) -> (tempfile::TempDir, BusService, BusCallContext) {
    let (dir, svc) = test_service();
    let mut ctx = test_ctx_as(test_instance_id(), "org-default", AUTHOR);
    ctx.actor_kind = ActorKind::User;
    ctx.correlation_id = Some(RUN.into());
    {
        let conn = svc.db.write().unwrap();
        conn.execute(
            "INSERT INTO user_accounts(id,username,password_hash) VALUES (?1,'sender','x')",
            [AUTHOR],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO org_memberships(org_id,user_id,role_id,granted_at,granted_by)
             SELECT ?1,?2,role_id,datetime('now'),'test' FROM roles WHERE name='org_viewer'",
            [ctx.org_id.as_str(), AUTHOR],
        )
        .unwrap();
    }
    svc.create_topic(
        &ctx,
        TOPIC,
        topics::TopicOptions {
            partitions: Some(1),
            max_delivery_attempts: Some(1),
            content_type: Some("application/json".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    let profile = ReleaseProfile {
        destination: "bus".into(),
        scope: svc.instance_id().into(),
        target: TOPIC.into(),
        format: "json".into(),
        private_fields: vec!["/payer".into()],
        public_fields: vec!["/state".into()],
        purpose: "status-only".into(),
        recipient: "quality".into(),
        risk_assessment: "closed payment states".into(),
        enabled,
    };
    svc.db.write().unwrap().execute(
        "INSERT INTO compliance_releases(org_id,destination,scope,target,profile,revision,actor_id,updated_at)
         VALUES (?1,'bus',?2,?3,?4,1,'tester',datetime('now'))",
        rusqlite::params![ctx.org_id,svc.instance_id(),TOPIC,serde_json::to_string(&profile).unwrap()],
    ).unwrap();
    (dir, svc, ctx)
}

#[test]
fn disabling_a_release_cannot_open_an_unfiltered_topic_or_dead_letter() {
    let (_dir, svc, ctx) = protected_topic(false);
    let mut message = record_with_key(r#"{"payer":"sensitive","state":"paid"}"#, "sensitive");
    message
        .headers
        .push(("person".to_owned(), Bytes::from_static(b"sensitive")));
    let mut batch = PublishBatch {
        records: vec![message],
        ..Default::default()
    };
    assert!(matches!(svc.publish(&ctx,TOPIC,batch.clone()),
        Err(BusServiceError::InvalidArgument(ref msg)) if msg.contains("profile_disabled")));
    assert!(stored(&svc, &ctx, TOPIC).is_empty());
    let mut cfg = topics::get_topic(&svc.db, svc.instance_id(), &ctx.org_id, TOPIC)
        .unwrap()
        .unwrap();
    cfg.name = format!("{}{TOPIC}", dlq::DLQ_TOPIC_PREFIX);
    assert!(svc.protect_batch(&ctx, &cfg, &mut batch, false).is_err());
    assert!(svc
        .protect_batch(&ctx, &cfg, &mut batch, true)
        .unwrap()
        .is_some());
    assert!(batch.records[0].payload.is_empty());
    assert!(batch.records[0].key.is_none());
    assert_eq!(
        batch.records[0]
            .headers
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        ["dlq.error_message", "correlation-id"]
    );
    assert!(!format!("{batch:?}").contains("sensitive"));
}

#[test]
fn a_stored_dead_letter_of_a_protected_topic_names_nobody() {
    let (_dir, svc, mut ctx) = protected_topic(false);
    let mut fail = |offset, run: String, headers: &[(&'static str, &'static str)]| {
        ctx.correlation_id = Some(run);
        let failed = FetchedRecordMeta {
            topic: TOPIC.into(),
            partition: 0,
            offset,
            timestamp_ms: now_ms(),
            key: Some(Bytes::from_static(b"sensitive")),
            headers: headers
                .iter()
                .map(|(name, value)| {
                    (
                        Bytes::from_static(name.as_bytes()),
                        Bytes::from_static(value.as_bytes()),
                    )
                })
                .collect(),
            payload: Bytes::from_static(br#"{"payer":"sensitive","state":"paid"}"#),
            schema_id: 0,
        };
        svc.note_delivery_failure(
            &ctx,
            "readers",
            TOPIC,
            0,
            offset,
            &failed,
            dlq::DlqReason::ConsumerError,
            "sensitive",
        )
        .unwrap();
    };
    fail(
        0,
        "consumer-run".into(),
        &[
            ("person", "sensitive"),
            ("tf.actor", AUTHOR),
            ("tf.correlation_id", RUN),
        ],
    );
    fail(1, format!("run:{AUTHOR}"), &[]);
    let letters = stored(&svc, &ctx, &dlq::dlq_topic_name(TOPIC));
    assert_eq!(letters.len(), 2);
    for letter in &letters {
        assert!(letter.payload.is_empty() && letter.key.is_none());
        assert_eq!(header(letter, "tf.actor"), None);
        for (_, value) in &letter.headers {
            let value = std::str::from_utf8(value).unwrap();
            assert!(
                !value.contains(AUTHOR) && !value.contains("sensitive"),
                "{value}"
            );
        }
    }
    assert_eq!(header(&letters[0], "tf.correlation_id"), Some(RUN));
    assert_eq!(header(&letters[1], "tf.correlation_id"), None);
    let audited: i64 = svc
        .db
        .read()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM audit_log WHERE action='bus.dlq.sent' AND user_id=?1",
            [AUTHOR],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        audited, 2,
        "the audit log still names who failed the delivery"
    );
}

#[test]
#[ignore = "requires the pinned local classifier and ONNX Runtime"]
fn protected_publish_is_atomic_across_payload_headers_and_key() {
    let (_dir, svc, ctx) = protected_topic(true);
    let coord = FakeCoordinator::leader(1);
    coord.set_local_node_id("publisher");
    svc.set_replication(coord);
    open_leader_writes(&svc, &ctx, TOPIC, 0);
    let mut payment = record_with_key(
        r#"{ "payer" : "Søren Åström", "state":"paid" }"#,
        "probe@example.org",
    );
    payment
        .headers
        .push(("phone".into(), Bytes::from_static(b"+48 500 123 403")));
    let publish = |run: &str, records| {
        let mut ctx = ctx.clone();
        ctx.correlation_id = Some(run.into());
        svc.publish(
            &ctx,
            TOPIC,
            PublishBatch {
                records,
                ..Default::default()
            },
        )
    };
    let malformed = record(r#"{"payer":"Other","extra":"unapproved"}"#);
    let err = publish(RUN, vec![payment.clone(), malformed]).unwrap_err();
    assert!(
        matches!(err, BusServiceError::InvalidArgument(ref msg) if msg.contains("schema_mismatch")),
        "{err:?}"
    );
    // The whole refusal: neither the field nor what was found in it.
    let leaking = record(r#"{"payer":"Other","state":"paid, write to probe@example.org"}"#);
    let err = publish(RUN, vec![payment.clone(), leaking]).unwrap_err();
    assert!(
        matches!(err, BusServiceError::InvalidArgument(ref msg)
            if msg == "protected topic: personal_data_in_public_field"),
        "{err:?}"
    );
    let person = "pesel:85010112345";
    let mut linked = payment.clone();
    linked.headers.push((
        "correlation-id".into(),
        Bytes::from_static(person.as_bytes()),
    ));
    for (run, message) in [
        (person, &payment),
        (AUTHOR, &payment),
        (&*format!("run:{AUTHOR}"), &payment),
        (RUN, &linked),
    ] {
        let err = publish(run, vec![message.clone()]).unwrap_err();
        assert!(
            matches!(err, BusServiceError::InvalidArgument(ref msg) if msg.contains("protected_correlation_id")),
            "{run}: {err:?}"
        );
    }
    assert!(stored(&svc, &ctx, TOPIC).is_empty());
    // An entry point leaves the id it minted in the record's own header.
    let mut minted = payment.clone();
    correlation::settle_records(std::slice::from_mut(&mut minted), None);
    let own = std::str::from_utf8(&minted.headers.last().unwrap().1)
        .unwrap()
        .to_owned();
    publish(RUN, vec![payment.clone(), minted]).unwrap();
    let records = stored(&svc, &ctx, TOPIC);
    assert_eq!(records.len(), 2);
    assert_eq!(header(&records[1], "correlation-id"), Some(&*own));
    assert_eq!(header(&records[1], "tf.correlation_id"), Some(&*own));
    let saved = &records[0];
    assert_eq!(
        saved.key.as_deref(),
        Some(tentaflow_privacy::MASK.as_bytes())
    );
    assert_eq!(
        saved.payload.as_ref(),
        br#"{ "payer" : "[ukryto]", "state":"paid" }"#
    );
    assert_eq!(header(saved, "phone"), Some(tentaflow_privacy::MASK));
    assert_eq!(header(saved, "tf.correlation_id"), Some(RUN));
    assert_eq!(header(saved, "tf.actor_kind"), Some("user"));
    assert_eq!(header(saved, "tf.actor"), None);
    assert!(saved
        .headers
        .iter()
        .all(|(_, value)| !std::str::from_utf8(value).unwrap().contains(AUTHOR)));
    let conn = svc.db.read().unwrap();
    let attempts:i64=conn.query_row(
        "SELECT count(*) FROM ml_job_attempts JOIN ml_job_operations USING(org_id,task_id,operation_id)
         WHERE kind='bus.anonymize' AND status='completed'",[],|r|r.get(0)).unwrap();
    assert_eq!(attempts, 1);
    let authored: i64 = conn
        .query_row(
            "SELECT count(*) FROM ml_jobs WHERE actor_kind='user' AND actor_id=?1 AND status='completed'",
            [AUTHOR],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        authored, 1,
        "the evidence of the check still names the author"
    );
    drop(conn);

    let clean = record(r#"{"payer":"","state":"paid"}"#);
    publish(RUN, vec![payment]).unwrap();
    publish(RUN, vec![clean.clone()]).unwrap();
    publish(RUN, vec![record(r#"{"extra":"unapproved"}"#)]).unwrap_err();
    let found = input_decisions(&svc);
    assert_eq!(
        found
            .iter()
            .map(|(status, reason, _)| (status.as_str(), reason.as_str()))
            .collect::<Vec<_>>(),
        [
            ("detected", "input_incomplete"),
            ("detected", "input_incomplete"),
            ("detected", "input_incomplete"),
            ("detected", "input_incomplete"),
            ("detected", "input_scanned"),
            ("detected", "input_scanned"),
            ("not_detected", "input_scanned"),
            ("partial", "input_incomplete"),
        ]
    );
    assert!(found[5].2.contains("PHONE_NUMBER"));
    assert!(!format!("{found:?}").contains("probe@"));
    svc.db
        .write()
        .unwrap()
        .execute(
            "INSERT INTO data_assessments
             SELECT org_id,asset_id,version_id,'manual','confirmed','[]','checked by hand',NULL,NULL,
                    actor_id,'3000-01-01T00:00:00Z'
             FROM data_assessments WHERE status='not_detected'",
            [],
        )
        .unwrap();
    publish(RUN, vec![clean]).unwrap();
    assert_eq!(
        input_decisions(&svc).len(),
        9,
        "a repeated publish neither overrides a person nor repeats the decision"
    );
}
