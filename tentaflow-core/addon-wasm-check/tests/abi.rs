// ============ File: abi.rs - Binary contracts at the guest execution boundary. ============
use tentaflow_addon_wasm_check::*;

#[test]
fn revision_is_unique_static_and_idempotent() {
    let bad = wat::parse_str(
        r#"(module (@custom "tentaflow.wire_rev" "bad") (func $trap unreachable) (start $trap))"#,
    )
    .unwrap();
    assert!(wire_rev(&bad).is_err());
    let bytes = stamp(&bad).unwrap();
    assert_eq!(wire_rev(&bytes).unwrap(), WIRE_REV);
    assert_eq!(stamp(&bytes).unwrap(), bytes);
    let mut twice = bytes.clone();
    twice.extend_from_slice(&stamp(b"\0asm\x01\0\0\0").unwrap()[8..]);
    assert_eq!(wire_rev(&twice).unwrap_err().to_string(), DUPLICATE_REV);
    let joined =
        wat::parse_str(r#"(module (@custom "tentaflow.wire_rev" "\03\00\00\00\03\00\00\00"))"#)
            .unwrap();
    assert_eq!(wire_rev(&joined).unwrap_err().to_string(), DUPLICATE_REV);
    assert_ne!(wire_rev(&bad).unwrap_err().to_string(), DUPLICATE_REV);
    assert_eq!(stamp(&twice).unwrap(), bytes);
}

#[test]
fn server_exports_must_equal_the_strict_descriptor() {
    let wasm = stamp(
        &wat::parse_str(
            r#"(module
        (func (export "tf_srv__save") (param i32 i32 i32 i32 i32) (result i32) i32.const 0)
        (func (export "tf_auth__save") (param i32 i32) (result i32) i32.const 0))"#,
        )
        .unwrap(),
    )
    .unwrap();
    let data = b"\xa5\x00\x64save\x01\x00\x02\x01\x03\x01\x04\xf5";
    validate_server(&wasm, data).unwrap();
    assert!(validate_server(&wasm, &[]).is_err());
    assert!(validate_server(&stamp(b"\0asm\x01\0\0\0").unwrap(), data).is_err());
    assert!(validate_server(&wasm, &data.repeat(2)).is_err());
}

const CLIENT: &str = include_str!("client.wat");

#[test]
fn client_rejects_forbidden_imports_extensions_and_start() {
    for item in [
        r#"(import "tentaflow_client" "unexpected" (func))"#,
        "(func i32.const 0 i32x4.splat drop)",
        "(func $init) (start $init)",
    ] {
        let wat = CLIENT.replacen("(module", &format!("(module {item}"), 1);
        let bytes = stamp(&wat::parse_str(wat).unwrap()).unwrap();
        // Each fixture must pass general Wasm validation before testing client policy.
        wasmparser::Validator::new().validate_all(&bytes).unwrap();
        assert!(validate_client(&bytes, &[], 1).is_err(), "{item}");
    }
}

#[test]
fn guest_cannot_export_globals_or_forge_the_fuel_api() {
    for export in [
        r#"(global (export "extra") i32 (i32.const 0))"#,
        r#"(func (export "__tf_fuel_set") (param i64))"#,
    ] {
        let bytes = stamp(
            &wat::parse_str(CLIENT.replacen("(module", &format!("(module {export}"), 1)).unwrap(),
        )
        .unwrap();
        assert!(validate_client(&bytes, &[], 1)
            .unwrap_err()
            .to_string()
            .contains("forbidden export"));
    }
}

#[test]
fn fuel_charges_loop_targets_and_unsigned_lengths_without_original_imports_or_globals() {
    let src = stamp(&wat::parse_str(CLIENT).unwrap()).unwrap();
    let bytes = instrument_fuel(&src, &[], 1).unwrap();
    let engine = wasmi::Engine::default();
    let module = wasmi::Module::new(&engine, &bytes[..]).unwrap();
    let mut store = wasmi::Store::new(&engine, ());
    let mut linker = wasmi::Linker::new(&engine);
    linker
        .func_wrap(
            "tentaflow_client",
            "fuel_exhausted",
            || -> Result<(), wasmi::Error> { Err(wasmi::Error::new("exhausted")) },
        )
        .unwrap();
    let instance = linker.instantiate_and_start(&mut store, &module).unwrap();
    let set = instance
        .get_typed_func::<i64, ()>(&store, "__tf_fuel_set")
        .unwrap();
    let get = instance
        .get_typed_func::<(), i64>(&store, "__tf_fuel_get")
        .unwrap();
    let wake = instance
        .get_typed_func::<(i32, i32), i32>(&store, "tentaflow_client_wake")
        .unwrap();
    set.call(&mut store, 20_000_000).unwrap();
    assert_eq!(wake.call(&mut store, (128, 0)).unwrap(), 7);
    assert_eq!(get.call(&mut store, ()).unwrap(), 20_000_000 - 10 - 2);
    for args in [(0, 1), (-1, 0)] {
        set.call(&mut store, 100).unwrap();
        assert_eq!(
            wake.call(&mut store, args).unwrap_err().to_string(),
            "exhausted"
        );
        assert!(get.call(&mut store, ()).unwrap() < 0);
    }
}
