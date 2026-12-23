//! Turning the store on a node on and off, as the console does it.

use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;

use tentaflow_protocol::message_body::ErrorReason;
use tentaflow_protocol::s3::{S3HostInfo, S3NodeSettings};

use super::live::{why, Live};
use super::tests::{ctx, instance, send};
use super::*;

/// The administrator of the store who is one of the organization too.
fn manager(l: &Live) -> HandlerContext {
    ctx(&l.state, &l.admin, true)
}

fn check(c: &HandlerContext, inst: &str, s: &S3NodeSettings) -> Result<S3Payload, ProtocolError> {
    send(
        c,
        S3Payload::NodeCheckRequest {
            instance_id: inst.into(),
            settings: Some(s.clone()),
        },
    )
}

fn set(c: &HandlerContext, inst: &str, s: &S3NodeSettings) -> Result<S3Payload, ProtocolError> {
    send(
        c,
        S3Payload::NodeSettingsSetRequest {
            instance_id: inst.into(),
            settings: s.clone(),
        },
    )
}

fn switch(c: &HandlerContext, inst: &str, on: bool) -> Result<S3Payload, ProtocolError> {
    send(
        c,
        S3Payload::HostSwitchRequest {
            instance_id: inst.into(),
            on,
        },
    )
}

fn this_host(c: &HandlerContext, inst: &str) -> S3HostInfo {
    let asked = S3Payload::HostListRequest {
        instance_id: inst.into(),
    };
    match send(c, asked).unwrap() {
        S3Payload::HostListResponse { hosts, .. } => {
            hosts.into_iter().find(|h| h.local).expect("this node")
        }
        other => panic!("{other:?}"),
    }
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Settings with a certificate of their own, so that no test makes one for
/// the node.
fn settings_in(dir: &Path, folder: &str) -> S3NodeSettings {
    use crate::api::tls_identity::{desired_sans, generate};
    let (cert, key) = generate("localhost", &desired_sans("localhost", &[])).unwrap();
    std::fs::write(dir.join("cert.pem"), cert).unwrap();
    std::fs::write(dir.join("key.pem"), key).unwrap();
    let path = |name: &str| dir.join(name).display().to_string();
    S3NodeSettings {
        bind: format!("127.0.0.1:{}", free_port()),
        tls_cert_path: Some(path("cert.pem")),
        tls_key_path: Some(path("key.pem")),
        durability: "relaxed".into(),
        ..app::default_settings(path(folder))
    }
}

/// The first turning on: a folder that is not there yet is looked at without
/// touching the disk, and made when the store starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_store_is_turned_on_in_a_folder_that_is_made_for_it() {
    let (state, inst, admin) = instance();
    let cipher = Arc::new(crate::crypto::SettingsCipher::new(&[0u8; 32]));
    crate::addon::native_apps::set_global_settings_cipher(&cipher);
    let c = ctx(&state, &admin, true);
    let dir = tempfile::tempdir().unwrap();
    let wanted = settings_in(dir.path(), "disk/files");
    let folder = dir.path().join("disk/files");

    let S3Payload::NodeCheckResponse {
        problem,
        folder_exists,
        free_bytes,
        total_bytes,
        settings,
        ..
    } = check(&c, &inst, &wanted).unwrap()
    else {
        panic!()
    };
    assert_eq!((problem, folder_exists), (None, false));
    assert_eq!(settings, wanted);
    assert!(free_bytes.unwrap() > 0 && total_bytes >= free_bytes);
    assert!(!dir.path().join("disk").exists(), "a look makes nothing");

    let S3Payload::NodeSettingsSetResponse {
        running, problem, ..
    } = set(&c, &inst, &wanted).unwrap()
    else {
        panic!()
    };
    assert_eq!((running, problem), (true, None));
    assert!(folder.join(".tfs3").is_dir());
    let host = this_host(&c, &inst);
    assert_eq!((host.enabled, host.running), (true, Some(true)));
    assert_eq!(host.volume_path, wanted.volume_path);
    assert!(host.total_bytes.unwrap() >= host.free_bytes.unwrap());

    // The same settings are no obstacle to themselves: the port is the
    // store's own.
    let again = check(&c, &inst, &wanted).unwrap();
    assert!(matches!(
        again,
        S3Payload::NodeCheckResponse { problem: None, .. }
    ));
    crate::dispatch::run_sync_handler(|| app::stop(&inst));
}

/// Everything that would keep the store from starting is found before the
/// settings are stored, and named with a code of its own.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_the_store_cannot_work_with_are_refused_and_not_stored() {
    use std::os::unix::fs::PermissionsExt;
    let (state, inst, admin) = instance();
    let c = ctx(&state, &admin, true);
    let dir = tempfile::tempdir().unwrap();
    let good = settings_in(dir.path(), "files");
    let at = |name: &str| dir.path().join(name).display().to_string();

    std::fs::write(at("a-file"), "x").unwrap();
    std::fs::create_dir(at("locked")).unwrap();
    std::fs::set_permissions(at("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let other = dir.path().join("other/.tfs3");
    std::fs::create_dir_all(&other).unwrap();
    let identity = tentaflow_s3::store::volume::FormatFile {
        format: tentaflow_s3::store::volume::FORMAT_VERSION,
        instance_id: "s3-other000".into(),
        node_id: "node-x".into(),
        created_ms: 1,
    };
    let identity = serde_json::to_string(&identity).unwrap();
    std::fs::write(other.join("format.json"), identity).unwrap();
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = taken.local_addr().map(|a| (taken, a)).unwrap();
    let home = crate::paths::tentaflow_home().join("files");

    let folder = |path: String| S3NodeSettings {
        volume_path: path,
        ..good.clone()
    };
    let bind = |bind: &str| S3NodeSettings {
        bind: bind.into(),
        ..good.clone()
    };
    let mut cases = vec![
        ("folder_path", folder("files".into())),
        ("folder_path", folder(at("files/../elsewhere"))),
        ("folder_is_file", folder(at("a-file"))),
        ("folder_is_file", folder(at("a-file/inside"))),
        ("folder_other_store", folder(at("other"))),
        ("folder_reserved", folder(home.display().to_string())),
        ("port_taken", bind(&taken.1.to_string())),
        // A documentation address (RFC 5737): no machine has it.
        ("address_wrong", bind("192.0.2.1:9000")),
        ("address_wrong", bind("somewhere")),
        (
            "certificate_pair",
            S3NodeSettings {
                tls_key_path: None,
                ..good.clone()
            },
        ),
        (
            "certificate_unreadable",
            S3NodeSettings {
                tls_cert_path: Some(at("a-file")),
                ..good.clone()
            },
        ),
        (
            "public_address",
            S3NodeSettings {
                public_url: Some("magazyn".into()),
                ..good.clone()
            },
        ),
    ];
    // The administrator of the machine may write anywhere.
    if std::fs::write(at("locked/probe"), "x").is_err() {
        cases.push(("folder_no_access", folder(at("locked"))));
        cases.push(("folder_no_access", folder(at("locked/new"))));
    }
    for (code, settings) in cases {
        let what = format!("{code}: {} {}", settings.volume_path, settings.bind);
        let S3Payload::NodeCheckResponse { problem, .. } = check(&c, &inst, &settings).unwrap()
        else {
            panic!()
        };
        assert_eq!(problem.map(|p| p.code).as_deref(), Some(code), "{what}");
        assert_eq!(why(set(&c, &inst, &settings)), code, "{what}");
        let stored = app::node_settings(&state.db, &inst, &app::local_node_id()).unwrap();
        assert!(stored.is_none(), "{what} was stored");
    }
    assert!(!dir.path().join("files").exists());
}

/// Turned off, the store serves nobody and stays so over a restart, keeps
/// its settings and files, and the list names the buckets that went with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_is_turned_off_and_on_again_with_its_buckets() {
    let l = Live::start("onoff");
    let c = manager(&l);
    let owner = l.user("owner", &["s3.read"]);
    l.bucket("wyniki", &owner, false).await;
    let address = |inst: &str| {
        let asked = S3Payload::InstanceOverviewRequest {
            instance_id: inst.into(),
        };
        match l.ask(&owner, asked).unwrap() {
            S3Payload::InstanceOverviewResponse { addresses, .. } => addresses[0].running,
            other => panic!("{other:?}"),
        }
    };
    let port = l.settings.bind.clone();
    // Whoever is told to ask for the list of nodes gets it.
    let told = S3Payload::InstanceOverviewRequest {
        instance_id: l.inst.clone(),
    };
    assert!(matches!(
        send(&c, told).unwrap(),
        S3Payload::InstanceOverviewResponse {
            administers: true,
            ..
        }
    ));
    assert_eq!(this_host(&c, &l.inst).buckets, ["wyniki"]);
    assert!(address(&l.inst));

    let off = switch(&c, &l.inst, false).unwrap();
    assert!(matches!(
        off,
        S3Payload::HostSwitchResponse {
            running: false,
            problem: None,
            ..
        }
    ));
    assert!(TcpListener::bind(&port).is_ok(), "the port is free");
    let host = this_host(&c, &l.inst);
    assert_eq!((host.enabled, host.running), (false, Some(false)));
    assert_eq!(host.problem, None, "it does not work on purpose");
    assert_eq!(host.buckets, ["wyniki"]);
    assert!(!address(&l.inst));
    // What a restart of the program does.
    let data = tempfile::tempdir().unwrap();
    assert!(!app::start(&l.state.db, &l.inst, data.path()).unwrap());
    assert!(app::running(&l.inst).is_none());

    let on = switch(&c, &l.inst, true).unwrap();
    assert!(matches!(
        on,
        S3Payload::HostSwitchResponse { running: true, .. }
    ));
    let kept = app::node_settings(&l.state.db, &l.inst, &app::local_node_id())
        .unwrap()
        .unwrap();
    assert_eq!(kept, l.settings);
    assert!(l.run().engine.head_bucket("wyniki").await.is_ok());
    let audited: Vec<String> = l
        .audit("s3.instance.")
        .into_iter()
        .map(|(action, resource, _)| {
            assert_eq!(resource, format!("s3_instance:{}", l.inst));
            action
        })
        .collect();
    assert_eq!(audited, ["s3.instance.host_off", "s3.instance.host_on"]);
}

/// The settings of another host arrive a moment after it was turned off, and
/// the list is read at once: it says what the host says, not a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_just_turned_off_elsewhere_is_not_shown_as_broken() {
    let l = Live::start("believe");
    let stored = this_host(&manager(&l), &l.inst);
    let mut shown = stored.clone();
    let said = S3HostInfo {
        enabled: false,
        running: Some(false),
        volume_path: "/mnt/new".into(),
        ..stored.clone()
    };
    hosts::believe(&mut shown, said);
    assert_eq!((shown.enabled, shown.running), (false, Some(false)));
    assert_eq!(shown.volume_path, "/mnt/new");
    let older = S3HostInfo {
        volume_path: String::new(),
        ..stored.clone()
    };
    hosts::believe(&mut shown, older);
    assert_eq!(shown.volume_path, "/mnt/new");
}

/// A host whose disk is not there says so, and is not turned on over an
/// empty folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_host_without_its_disk_says_what_is_wrong() {
    let l = Live::start("nodisk");
    let c = manager(&l);
    let owner = l.user("owner", &["s3.read"]);
    l.bucket("wyniki", &owner, false).await;
    crate::dispatch::run_sync_handler(|| app::stop(&l.inst));
    let volume = Path::new(&l.settings.volume_path);
    let away = volume.with_extension("away");
    std::fs::rename(volume, &away).unwrap();
    std::fs::create_dir(volume).unwrap();
    let data = tempfile::tempdir().unwrap();
    assert!(app::start(&l.state.db, &l.inst, data.path()).is_err());
    let host = this_host(&c, &l.inst);
    assert_eq!((host.enabled, host.running), (true, Some(false)));
    let ErrorReason { code, params } = host.problem.unwrap();
    assert_eq!(code, "folder_without_store");
    assert_eq!(params["folder"], l.settings.volume_path);
    assert_eq!(why(switch(&c, &l.inst, true)), "folder_without_store");

    std::fs::remove_dir(volume).unwrap();
    std::fs::rename(&away, volume).unwrap();
    assert!(switch(&c, &l.inst, true).is_ok());
    assert_eq!(this_host(&c, &l.inst).problem, None);
}

/// Another node of the same store works in the folder (a network disk both
/// have): it is said before the settings are stored, and also by a store that
/// only finds out when it starts. Once the folder is free, the store runs,
/// although the files were last another node's.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_folder_another_running_store_holds_is_named_as_such() {
    let l = Live::start("shared");
    let c = manager(&l);
    let volume = l.settings.volume_path.clone();
    assert!(matches!(
        check(&c, &l.inst, &l.settings).unwrap(),
        S3Payload::NodeCheckResponse { problem: None, .. }
    ));
    crate::dispatch::run_sync_handler(|| app::stop(&l.inst));
    let elsewhere = || {
        let mut cfg = tentaflow_s3::store::EngineConfig::new(&volume);
        cfg.ids = Some((l.inst.clone(), "node-elsewhere".into()));
        let platform = tentaflow_s3::StaticPlatform::new([], None).unwrap();
        tentaflow_s3::store::Engine::open(cfg, Arc::new(platform)).unwrap()
    };
    let other = elsewhere();
    let S3Payload::NodeCheckResponse { problem, .. } = check(&c, &l.inst, &l.settings).unwrap()
    else {
        panic!()
    };
    let held = ErrorReason {
        code: "folder_held".into(),
        params: [("folder".to_string(), volume.clone())].into(),
    };
    assert_eq!(problem, Some(held.clone()));
    assert_eq!(why(switch(&c, &l.inst, true)), "folder_held");
    let moved = S3NodeSettings {
        region: "eu-central-1".into(),
        ..l.settings.clone()
    };
    assert_eq!(why(set(&c, &l.inst, &moved)), "folder_held");
    let stored = app::node_settings(&l.state.db, &l.inst, &app::local_node_id());
    assert_eq!(stored.unwrap().unwrap(), l.settings);

    // What a restart of the program does: nobody looked before.
    let data = tempfile::tempdir().unwrap();
    assert!(app::start(&l.state.db, &l.inst, data.path()).is_err());
    let host = this_host(&c, &l.inst);
    assert_eq!((host.enabled, host.running), (true, Some(false)));
    assert_eq!(host.problem, Some(held));

    other.close();
    let on = switch(&c, &l.inst, true).unwrap();
    assert!(matches!(
        on,
        S3Payload::HostSwitchResponse { running: true, .. }
    ));
    assert_eq!(this_host(&c, &l.inst).problem, None);
}

/// Only an administrator of the store who is one of the organization too
/// turns nodes on and off or looks at their folders.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_ordinary_account_turns_nothing_on_or_off() {
    let l = Live::start("ordinary");
    let user = l.user("anna", &["s3.read", "s3.write", "s3.keys"]);
    for (who, org_admin) in [(&user, true), (&user, false), (&l.admin, false)] {
        let c = ctx(&l.state, who, org_admin);
        assert_eq!(why(check(&c, &l.inst, &l.settings)), "role");
        assert_eq!(why(set(&c, &l.inst, &l.settings)), "role");
        assert_eq!(why(switch(&c, &l.inst, false)), "role");
    }
    assert!(app::running(&l.inst).is_some());
    assert!(l.audit("s3.instance.").is_empty());
    let asked = || S3Payload::HostListRequest {
        instance_id: l.inst.clone(),
    };
    for (org_admin, may) in [(true, true), (false, false)] {
        match send(&ctx(&l.state, &l.admin, org_admin), asked()).unwrap() {
            S3Payload::HostListResponse { manage, .. } => assert_eq!(manage, may),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(why(l.ask(&user, asked())), "role");
}

/// A node that is no host yet gets settings that work as they are.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_host_is_offered_a_folder_and_a_free_port() {
    let (state, inst, admin) = instance();
    // The first host, which works under a region of its own choice.
    let first = S3NodeSettings {
        region: "eu-central-1".into(),
        ..app::default_settings("/srv/first".into())
    };
    repo::s3_node_settings_set(
        &state.db,
        &inst,
        "node-first",
        serde_json::to_value(&first).unwrap(),
        "s3.instance.settings",
        "u-1",
    )
    .unwrap();
    let asked = S3Payload::NodeCheckRequest {
        instance_id: inst.clone(),
        settings: None,
    };
    let S3Payload::NodeCheckResponse {
        settings, node_id, ..
    } = send(&ctx(&state, &admin, true), asked).unwrap()
    else {
        panic!()
    };
    assert_eq!(node_id, app::local_node_id());
    assert!(settings.enabled && Path::new(&settings.volume_path).is_absolute());
    assert!(TcpListener::bind(&settings.bind).is_ok());
    assert_eq!(settings.region, "eu-central-1", "one region for the store");
}
