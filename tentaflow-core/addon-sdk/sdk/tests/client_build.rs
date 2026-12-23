// =============================================================================
// File: tests/client_build.rs - the template addon built as addon.wasm and
// client.wasm, checked against the client/server module contract.
//
// The client build runs the same `build_client_wasm.rs` the Core build script
// includes, and both modules go through the validator Core and its bundler
// use (`tentaflow-addon-wasm-check`). The other tests run the modules in
// wasmi against recording hosts: the client executor across an event, a
// server reply and a `latest` supersede, and both sides refusing a value
// with a key its type does not hold.
// =============================================================================

#[path = "../../../build_client_wasm.rs"]
mod build_client_wasm;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use tentaflow_addon_wasm_check as check;
use tentaflow_sdk_spec::protocol::control::CborMap;
use tentaflow_sdk_spec::protocol::ui::client_abi::{
    CallContext, CallContextKind, ClientEvent, ClientInit, ClientWake, ClientWakeKind,
    ServerOutcome, ServerReplyBody,
};
use tentaflow_sdk_spec::protocol::ui::client_module::{
    self as abi, decode_server_fns, AbiTy, ServerFnResult, CLIENT_IMPORTS, CLIENT_IMPORT_MODULE,
    CLIENT_STACK_BYTES,
};
use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;
use tentaflow_sdk_spec::protocol::value::Value;
use wasmparser::{Operator, Parser, Payload};

/// Text only the body of the template's `greet` contains.
const SERVER_ONLY_TEXT: &[u8] = b"greet for user";

struct Modules {
    server: Vec<u8>,
    client: Vec<u8>,
}

fn template_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../template-bundled")
}

/// Both modules of the template, built once per test binary. The server
/// build mirrors the Core build script's (wasip1, `release-wasm`, parent
/// flags removed).
fn modules() -> &'static Modules {
    static MODULES: OnceLock<Modules> = OnceLock::new();
    MODULES.get_or_init(|| {
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("addon-template");
        let server_target = target.join("server");
        let status = Command::new("cargo")
            .args([
                "build",
                "--locked",
                "--target",
                "wasm32-wasip1",
                "--profile",
                "release-wasm",
            ])
            .current_dir(template_dir())
            .env("CARGO_TARGET_DIR", &server_target)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .status()
            .expect("cargo");
        assert!(status.success(), "server build failed");
        let server = std::fs::read(
            server_target.join("wasm32-wasip1/release-wasm/tentaflow_addon_template.wasm"),
        )
        .unwrap();
        let manifest = std::fs::read_to_string(template_dir().join("manifest.toml")).unwrap();
        let memory_mb = check::client_memory_mb(&manifest)
            .unwrap()
            .expect("[client]");
        let client = build_client_wasm::build_client_wasm(
            &template_dir(),
            "tentaflow_addon_template",
            memory_mb,
            &target.join("client"),
        )
        .unwrap();
        Modules {
            server: check::stamp(&server).unwrap(),
            client: check::stamp(&client).unwrap(),
        }
    })
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// What an author outside this repository does: the template copied elsewhere,
/// built with plain cargo, no step of the Core build. The module must pass the
/// same admission "Zainstaluj z ZIP" runs.
#[test]
fn template_built_on_its_own_is_admitted() {
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR"));
    let template = sdk.join("../template");
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("addon-template-standalone");
    let copy = target.join("my-addon");
    std::fs::create_dir_all(copy.join("src")).unwrap();
    std::fs::copy(template.join("src/lib.rs"), copy.join("src/lib.rs")).unwrap();
    let manifest = std::fs::read_to_string(template.join("Cargo.toml")).unwrap();
    let here = format!("path = {:?}", sdk.display().to_string());
    assert!(manifest.contains("path = \"../sdk\""));
    std::fs::write(
        copy.join("Cargo.toml"),
        manifest.replace("path = \"../sdk\"", &here),
    )
    .unwrap();
    // The versions this workspace already has, so the build needs no network.
    std::fs::copy(sdk.join("../../../Cargo.lock"), copy.join("Cargo.lock")).unwrap();
    for profile in ["dev", "release"] {
        let status = Command::new("cargo")
            .args([
                "build",
                "--offline",
                "--target",
                "wasm32-wasip1",
                "--profile",
                profile,
            ])
            .current_dir(&copy)
            .env("CARGO_TARGET_DIR", &target)
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .status()
            .expect("cargo");
        assert!(status.success(), "{profile} build failed");
        let dir = if profile == "dev" { "debug" } else { profile };
        let module =
            std::fs::read(target.join(format!("wasm32-wasip1/{dir}/my_addon.wasm"))).unwrap();
        check::reject_external_code(&module).unwrap();
        check::validate_server(&module, &[]).unwrap_or_else(|e| panic!("{profile}: {e}"));
    }
}

#[test]
fn template_builds_to_a_valid_server_and_client_module() {
    let m = modules();

    let server_fns = check::descriptor(&m.server, abi::SERVER_FNS_SECTION).unwrap();
    check::validate_server(&m.server, &server_fns).unwrap();
    let fns = decode_server_fns(&server_fns).unwrap();
    let greet = fns.iter().find(|f| f.name == "greet").unwrap();
    assert_eq!(
        (greet.lane, greet.max_arg_bytes, greet.mutates),
        (ActionLane::Latest, 256, false)
    );
    let set = fns.iter().find(|f| f.name == "set_greeting").unwrap();
    assert!(set.mutates && set.auth_export_name().is_some());
    assert!(contains(&m.server, SERVER_ONLY_TEXT));

    // Exports, imports, signatures and the memory ceiling of §4.2.
    let client_fns = check::descriptor(&m.client, abi::CLIENT_FNS_SECTION).unwrap();
    check::validate_client(&m.client, &client_fns, 16).unwrap();
    assert!(check::descriptor(&m.client, abi::SERVER_FNS_SECTION)
        .unwrap()
        .is_empty());
    assert!(
        !contains(&m.client, SERVER_ONLY_TEXT),
        "server body in client.wasm"
    );

    let mut maximum = None;
    let mut stack_pointer = None;
    for payload in Parser::new(0).parse_all(&m.client) {
        match payload.unwrap() {
            Payload::MemorySection(s) => maximum = s.into_iter().next().unwrap().unwrap().maximum,
            Payload::GlobalSection(s) => {
                let global = s.into_iter().next().unwrap().unwrap();
                assert!(global.ty.mutable);
                let mut ops = global.init_expr.get_operators_reader();
                if let Operator::I32Const { value } = ops.read().unwrap() {
                    stack_pointer = Some(value);
                }
            }
            _ => {}
        }
    }
    assert_eq!(maximum, Some(16 * 16), "16 MiB in 64 KiB pages");
    // wasm-ld puts the stack first: the stack pointer starts at its size.
    assert_eq!(stack_pointer, Some(CLIENT_STACK_BYTES as i32));
}

/// What the recording host saw.
#[derive(Default)]
struct Host {
    renders: Vec<Vec<u8>>,
    calls: Vec<(String, Vec<u8>)>,
    dropped: Vec<i32>,
    logs: Vec<String>,
}

fn read<T>(caller: &wasmi::Caller<'_, T>, ptr: i32, len: i32) -> Vec<u8> {
    let memory = caller.get_export("memory").unwrap().into_memory().unwrap();
    let mut buf = vec![0; len as usize];
    memory.read(caller, ptr as usize, &mut buf).unwrap();
    buf
}

fn host_import(
    caller: wasmi::Caller<'_, Mutex<Host>>,
    name: &'static str,
    args: &[wasmi::Val],
    results: &mut [wasmi::Val],
) -> Result<(), wasmi::Error> {
    let arg = |i: usize| args[i].i32().unwrap();
    match name {
        "render" => {
            let bytes = read(&caller, arg(0), arg(1));
            caller.data().lock().unwrap().renders.push(bytes);
            results[0] = wasmi::Val::I32(abi::CLIENT_IMPORT_OK);
        }
        "server_call" => {
            let fn_name = String::from_utf8(read(&caller, arg(0), arg(1))).unwrap();
            let fn_args = read(&caller, arg(2), arg(3));
            let mut host = caller.data().lock().unwrap();
            host.calls.push((fn_name, fn_args));
            results[0] = wasmi::Val::I32(host.calls.len() as i32);
        }
        "server_call_drop" => caller.data().lock().unwrap().dropped.push(arg(0)),
        "log" => {
            let text = String::from_utf8(read(&caller, arg(1), arg(2))).unwrap();
            caller.data().lock().unwrap().logs.push(text);
            results[0] = wasmi::Val::I32(abi::CLIENT_IMPORT_OK);
        }
        other => return Err(wasmi::Error::new(format!("unexpected import {other}"))),
    }
    Ok(())
}

#[test]
fn client_executor_supersedes_and_resumes_on_a_server_reply() {
    use wasmi::{Engine, FuncType, Linker, Module, Store, ValType};

    let engine = Engine::default();
    let module = Module::new(&engine, &modules().client).unwrap();
    let mut store = Store::new(&engine, Mutex::new(Host::default()));
    let mut linker = Linker::<Mutex<Host>>::new(&engine);
    let ty = |t: &AbiTy| match t {
        AbiTy::I32 => ValType::I32,
        AbiTy::I64 => ValType::I64,
    };
    for f in CLIENT_IMPORTS {
        let name = f.name;
        let sig = FuncType::new(f.params.iter().map(ty), f.results.iter().map(ty));
        linker
            .func_new(
                CLIENT_IMPORT_MODULE,
                name,
                sig,
                move |caller, args, results| host_import(caller, name, args, results),
            )
            .unwrap();
    }
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let memory = instance.get_memory(&store, "memory").unwrap();
    let alloc = instance
        .get_typed_func::<i32, i32>(&store, "tentaflow_client_alloc")
        .unwrap();
    let call = |store: &mut Store<Mutex<Host>>, export: &str, input: Vec<u8>| -> i32 {
        let ptr = alloc.call(&mut *store, input.len() as i32).unwrap();
        memory.write(&mut *store, ptr as usize, &input).unwrap();
        let f = instance
            .get_typed_func::<(i32, i32), i32>(&*store, export)
            .unwrap();
        f.call(&mut *store, (ptr, input.len() as i32)).unwrap()
    };
    let event = |name: &str| ClientEvent {
        params: CborMap::default(),
        detail: Value::Null,
        state: CborMap(vec![("__ui.name".into(), Value::Text(name.into()))]),
    };
    let init = ClientInit {
        addon_id: "template".into(),
        panel_id: "main".into(),
        epoch: 1,
        locale: "pl".into(),
    };
    assert_eq!(
        call(
            &mut store,
            "tentaflow_client_init",
            minicbor::to_vec(&init).unwrap()
        ),
        0
    );

    // The first run renders the loading text and waits on its server call.
    let rc = call(
        &mut store,
        "tf_cli__show_greeting",
        minicbor::to_vec(event("Ala")).unwrap(),
    );
    assert_eq!(rc, abi::FN_RC_OK);
    {
        let host = store.data().lock().unwrap();
        assert_eq!(host.renders.len(), 1);
        assert_eq!(host.calls.len(), 1);
        assert_eq!(host.calls[0].0, "greet");
        assert!(contains(&host.calls[0].1, b"Ala"));
    }

    // A `latest` handler run again drops the waiting run and its call.
    call(
        &mut store,
        "tf_cli__show_greeting",
        minicbor::to_vec(event("Ola")).unwrap(),
    );
    assert_eq!(store.data().lock().unwrap().dropped, vec![1]);

    // The reply to the second call resumes it into the final render.
    let wake = |wake_id: u32, greeting: GreetingWire| ClientWake {
        wake_id,
        kind: ClientWakeKind::Reply,
        reply: Some(ServerReplyBody {
            outcome: ServerOutcome::Ok,
            result: Some(
                minicbor::to_vec(ServerFnResult::<_, GreetingWire>::Ok(greeting)).unwrap(),
            ),
            error: None,
            retry_after_ms: None,
        }),
        watch_id: None,
    };
    let reply = wake(2, GreetingWire("Cześć, Ola!", false));
    assert_eq!(
        call(
            &mut store,
            "tentaflow_client_wake",
            minicbor::to_vec(&reply).unwrap()
        ),
        0
    );
    {
        let host = store.data().lock().unwrap();
        assert!(host.logs.is_empty(), "handler failed: {:?}", host.logs);
        assert!(contains(
            host.renders.last().unwrap(),
            "Cześć, Ola!".as_bytes()
        ));
    }

    // A Greeting with a key the type does not hold fails the handler
    // instead of rendering what decoded.
    call(
        &mut store,
        "tf_cli__show_greeting",
        minicbor::to_vec(event("Ela")).unwrap(),
    );
    let reply = wake(3, GreetingWire("Cześć, Ela!", true));
    call(
        &mut store,
        "tentaflow_client_wake",
        minicbor::to_vec(&reply).unwrap(),
    );
    let host = store.data().lock().unwrap();
    assert_eq!(host.logs.len(), 1, "{:?}", host.logs);
    assert!(!host
        .renders
        .iter()
        .any(|r| contains(r, "Cześć, Ela!".as_bytes())));
}

/// What the server-module host saw.
#[derive(Default)]
struct ServerHost {
    context: Vec<u8>,
    writes: Vec<(String, String)>,
}

fn server_import(
    mut caller: wasmi::Caller<'_, Mutex<ServerHost>>,
    name: &str,
    args: &[wasmi::Val],
) -> Result<(), wasmi::Error> {
    let arg = |i: usize| args[i].i32().unwrap();
    match name {
        "call_context_v1" => {
            let memory = caller.get_export("memory").unwrap().into_memory().unwrap();
            let context = caller.data().lock().unwrap().context.clone();
            assert!(context.len() <= arg(1) as usize);
            memory
                .write(&mut caller, arg(0) as usize, &context)
                .unwrap();
            let len = (context.len() as u32).to_le_bytes();
            memory.write(&mut caller, arg(2) as usize, &len).unwrap();
        }
        "storage_set" => {
            let key = String::from_utf8(read(&caller, arg(0), arg(1))).unwrap();
            let value = String::from_utf8(read(&caller, arg(2), arg(3))).unwrap();
            caller.data().lock().unwrap().writes.push((key, value));
        }
        _ => {}
    }
    Ok(())
}

/// The server-side half of the strict decoding: `tf_srv__` and `tf_auth__`
/// refuse arguments with a key `SetGreetingArgs` does not hold before the
/// function or its authorization runs, so no write happens.
#[test]
fn server_exports_refuse_arguments_with_unknown_keys() {
    use wasmi::{Engine, ExternType, Linker, Module, Store, Val};

    let engine = Engine::default();
    let module = Module::new(&engine, &modules().server).unwrap();
    let mut store = Store::new(&engine, Mutex::new(ServerHost::default()));
    let mut linker = Linker::<Mutex<ServerHost>>::new(&engine);
    // Every import answers 0; the two the test reads are recorded.
    for import in module.imports() {
        let ExternType::Func(ty) = import.ty() else {
            continue;
        };
        let name = import.name().to_owned();
        let results = ty.results().to_vec();
        linker
            .func_new(
                import.module(),
                import.name(),
                ty.clone(),
                move |caller, args, out| {
                    for (slot, ty) in out.iter_mut().zip(&results) {
                        *slot = Val::default(*ty);
                    }
                    server_import(caller, &name, args)
                },
            )
            .unwrap();
    }
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    if let Ok(init) = instance.get_typed_func::<(), ()>(&store, "_initialize") {
        init.call(&mut store, ()).unwrap();
    }
    let memory = instance.get_memory(&store, "memory").unwrap();
    let alloc = instance
        .get_typed_func::<i32, i32>(&store, "alloc")
        .unwrap();
    let srv = instance
        .get_typed_func::<(i32, i32, i32, i32, i32), i32>(&store, "tf_srv__set_greeting")
        .unwrap();
    let auth = instance
        .get_typed_func::<(i32, i32), i32>(&store, "tf_auth__set_greeting")
        .unwrap();
    let put = |store: &mut Store<Mutex<ServerHost>>, bytes: &[u8]| {
        let ptr = alloc.call(&mut *store, bytes.len().max(1) as i32).unwrap();
        memory.write(&mut *store, ptr as usize, bytes).unwrap();
        (ptr, bytes.len() as i32)
    };
    let context = |kind| {
        minicbor::to_vec(CallContext {
            user_id: "u1".into(),
            panel_epoch: 1,
            panel_id: "main".into(),
            locale: None,
            kind,
        })
        .unwrap()
    };
    // `{0: "A"}`, then the same with `1: 1` and with `32: null`.
    let valid: &[u8] = &[0xa1, 0x00, 0x61, b'A'];
    let extra_key: &[u8] = &[0xa2, 0x00, 0x61, b'A', 0x01, 0x01];
    let extra_null: &[u8] = &[0xa2, 0x00, 0x61, b'A', 0x18, 0x20, 0xf6];

    store.data().lock().unwrap().context = context(CallContextKind::ServerCall);
    // The reply buffer stays as `alloc` returned it: the export must not read it.
    let out = alloc.call(&mut store, 260).unwrap();
    for args in [extra_key, extra_null] {
        let (ptr, len) = put(&mut store, args);
        let rc = srv
            .call(&mut store, (ptr, len, out, 256, out + 256))
            .unwrap();
        assert_eq!(rc, abi::FN_RC_BAD_INPUT);
    }
    assert!(store.data().lock().unwrap().writes.is_empty());
    let (ptr, len) = put(&mut store, valid);
    assert_eq!(
        srv.call(&mut store, (ptr, len, out, 256, out + 256))
            .unwrap(),
        abi::FN_RC_OK
    );
    assert_eq!(
        store.data().lock().unwrap().writes,
        [("greeting".into(), "A".into())]
    );

    store.data().lock().unwrap().context = context(CallContextKind::AuthReplay);
    for args in [extra_key, extra_null] {
        let (ptr, len) = put(&mut store, args);
        assert_eq!(
            auth.call(&mut store, (ptr, len)).unwrap(),
            abi::AUTH_REPLAY_DENY
        );
    }
    let (ptr, len) = put(&mut store, valid);
    assert_eq!(
        auth.call(&mut store, (ptr, len)).unwrap(),
        abi::AUTH_REPLAY_ALLOW
    );
}

/// The template's `Greeting {0: text}` without depending on the cdylib;
/// with `true` it carries a key `Greeting` does not hold.
struct GreetingWire(&'static str, bool);

impl<C> minicbor::Encode<C> for GreetingWire {
    fn encode<W: minicbor::encode::Write>(
        &self,
        e: &mut minicbor::Encoder<W>,
        _: &mut C,
    ) -> Result<(), minicbor::encode::Error<W::Error>> {
        e.map(1 + u64::from(self.1))?.u8(0)?.str(self.0)?;
        if self.1 {
            e.u8(1)?.u8(1)?;
        }
        Ok(())
    }
}
