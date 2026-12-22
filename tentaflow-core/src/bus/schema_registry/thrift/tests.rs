// =============================================================================
// File: bus/schema_registry/thrift/tests.rs - tests of the Thrift registry kind
// =============================================================================
use super::walker::Wt;
use super::*;
use crate::bus::schema_registry::fixtures;
use std::time::{Duration, Instant};

// -----------------------------------------------------------------------------
// Helpers
// -----------------------------------------------------------------------------

fn compile(text: &str) -> CompiledSchema {
    THRIFT_OPS
        .compile(text)
        .unwrap_or_else(|e| panic!("{text}: {e}"))
}

fn check(compiled: &CompiledSchema, payload: &[u8]) -> Result<(), SchemaError> {
    THRIFT_OPS.validate(compiled, payload)
}

/// Runs `f` on a thread with a stack this small, so a recursion that the caps
/// are supposed to prevent aborts the test process loudly.
fn on_stack<T: Send + 'static>(kib: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(kib * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

fn timed<T>(what: &str, limit: Duration, f: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let out = f();
    let took = start.elapsed();
    eprintln!("timing: {what}: {took:?}");
    assert!(took < limit, "{what} took {took:?}, limit {limit:?}");
    out
}

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A value to encode, in either protocol.
#[derive(Clone)]
enum V {
    Bool(bool),
    Byte(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    Double(f64),
    Bin(Vec<u8>),
    Uuid,
    Struct(Vec<(i16, V)>),
    List(Wt, Vec<V>),
    Set(Wt, Vec<V>),
    Map(Wt, Wt, Vec<(V, V)>),
}

fn s(text: &str) -> V {
    V::Bin(text.as_bytes().to_vec())
}

impl V {
    fn wt(&self) -> Wt {
        match self {
            V::Bool(_) => Wt::Bool,
            V::Byte(_) => Wt::Byte,
            V::I16(_) => Wt::I16,
            V::I32(_) => Wt::I32,
            V::I64(_) => Wt::I64,
            V::Double(_) => Wt::Double,
            V::Bin(_) => Wt::Binary,
            V::Uuid => Wt::Uuid,
            V::Struct(_) => Wt::Struct,
            V::List(..) => Wt::List,
            V::Set(..) => Wt::Set,
            V::Map(..) => Wt::Map,
        }
    }
}

fn binary_code(wt: Wt) -> u8 {
    match wt {
        Wt::Bool => 2,
        Wt::Byte => 3,
        Wt::Double => 4,
        Wt::I16 => 6,
        Wt::I32 => 8,
        Wt::I64 => 10,
        Wt::Binary => 11,
        Wt::Struct => 12,
        Wt::Map => 13,
        Wt::Set => 14,
        Wt::List => 15,
        Wt::Uuid => 16,
    }
}

fn compact_code(wt: Wt) -> u8 {
    match wt {
        Wt::Bool => 1,
        Wt::Byte => 3,
        Wt::I16 => 4,
        Wt::I32 => 5,
        Wt::I64 => 6,
        Wt::Double => 7,
        Wt::Binary => 8,
        Wt::List => 9,
        Wt::Set => 10,
        Wt::Map => 11,
        Wt::Struct => 12,
        Wt::Uuid => 13,
    }
}

fn binary_encode(v: &V, out: &mut Vec<u8>) {
    match v {
        V::Bool(b) => out.push(u8::from(*b)),
        V::Byte(n) => out.push(*n as u8),
        V::I16(n) => out.extend(n.to_be_bytes()),
        V::I32(n) => out.extend(n.to_be_bytes()),
        V::I64(n) => out.extend(n.to_be_bytes()),
        V::Double(n) => out.extend(n.to_be_bytes()),
        V::Bin(b) => {
            out.extend((b.len() as i32).to_be_bytes());
            out.extend(b);
        }
        V::Uuid => out.extend([7u8; 16]),
        V::Struct(fields) => {
            for (id, value) in fields {
                out.push(binary_code(value.wt()));
                out.extend(id.to_be_bytes());
                binary_encode(value, out);
            }
            out.push(0);
        }
        V::List(wt, items) | V::Set(wt, items) => {
            out.push(binary_code(*wt));
            out.extend((items.len() as i32).to_be_bytes());
            items.iter().for_each(|i| binary_encode(i, out));
        }
        V::Map(k, val, items) => {
            out.push(binary_code(*k));
            out.push(binary_code(*val));
            out.extend((items.len() as i32).to_be_bytes());
            for (key, value) in items {
                binary_encode(key, out);
                binary_encode(value, out);
            }
        }
    }
}

fn varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let byte = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn zigzag(n: i64) -> u64 {
    ((n << 1) ^ (n >> 63)) as u64
}

fn compact_encode(v: &V, out: &mut Vec<u8>) {
    match v {
        V::Bool(b) => out.push(if *b { 1 } else { 2 }),
        V::Byte(n) => out.push(*n as u8),
        V::I16(n) => varint(zigzag(i64::from(*n)), out),
        V::I32(n) => varint(zigzag(i64::from(*n)), out),
        V::I64(n) => varint(zigzag(*n), out),
        V::Double(n) => out.extend(n.to_le_bytes()),
        V::Bin(b) => {
            varint(b.len() as u64, out);
            out.extend(b);
        }
        V::Uuid => out.extend([7u8; 16]),
        V::Struct(fields) => {
            let mut last = 0i16;
            for (id, value) in fields {
                let code = match value {
                    V::Bool(true) => 1,
                    V::Bool(false) => 2,
                    other => compact_code(other.wt()),
                };
                let delta = i32::from(*id) - i32::from(last);
                if (1..=15).contains(&delta) {
                    out.push((delta as u8) << 4 | code);
                } else {
                    out.push(code);
                    varint(zigzag(i64::from(*id)), out);
                }
                if !matches!(value, V::Bool(_)) {
                    compact_encode(value, out);
                }
                last = *id;
            }
            out.push(0);
        }
        V::List(wt, items) | V::Set(wt, items) => {
            if items.len() < 15 {
                out.push((items.len() as u8) << 4 | compact_code(*wt));
            } else {
                out.push(0xf0 | compact_code(*wt));
                varint(items.len() as u64, out);
            }
            items.iter().for_each(|i| compact_encode(i, out));
        }
        V::Map(k, val, items) => {
            if items.is_empty() {
                out.push(0);
                return;
            }
            varint(items.len() as u64, out);
            out.push(compact_code(*k) << 4 | compact_code(*val));
            for (key, value) in items {
                compact_encode(key, out);
                compact_encode(value, out);
            }
        }
    }
}

fn bin(v: &V) -> Vec<u8> {
    let mut out = Vec::new();
    binary_encode(v, &mut out);
    out
}

fn cmp(v: &V) -> Vec<u8> {
    let mut out = Vec::new();
    compact_encode(v, &mut out);
    out
}

fn st(fields: Vec<(i16, V)>) -> V {
    V::Struct(fields)
}

const COMPACT: &str = "// tentabus:protocol compact\n";

/// A schema pair: the same text under both protocols.
type Encoder = fn(&V) -> Vec<u8>;

fn both(body: &str) -> [(CompiledSchema, Encoder); 2] {
    [
        (compile(body), bin as fn(&V) -> Vec<u8>),
        (
            compile(&format!("{COMPACT}{body}")),
            cmp as fn(&V) -> Vec<u8>,
        ),
    ]
}

const ORDER: &str = "
enum Status { NEW, PAID = 5, SHIPPED }
struct Line { 1: required string sku, 2: i32 qty }
union Payment { 1: string card, 2: i64 voucher }
// tentabus:struct Order
struct Order {
  1: required i64 id,
  2: optional string customer,
  3: Status status,
  4: list<Line> lines,
  5: map<string, i32> tags,
  6: set<i16> flags,
  7: bool urgent,
  8: double total,
  9: binary note,
  10: uuid ref,
  11: Payment payment,
  12: byte grade,
  13: list<bool> checks,
}";

// -----------------------------------------------------------------------------
// Golden fixtures (written by the Apache Thrift Python library)
// -----------------------------------------------------------------------------

fn golden(format: &str) {
    let text = fixtures::read(format, "order.thrift");
    let compiled = compile(&text);
    for case in fixtures::cases(format, "datum") {
        let got = check(&compiled, &case.payload);
        match &case.expect {
            None => assert_eq!(got, Ok(()), "{}", case.name),
            Some(expect) => assert!(
                matches!(&got, Err(SchemaError::Violation(m)) if m.contains(expect.as_str())),
                "{}: expected a violation containing {expect:?}, got {got:?}",
                case.name
            ),
        }
    }
}

#[test]
fn golden_binary_documents_validate_and_refusals_carry_their_phrase() {
    golden("thrift");
}

#[test]
fn golden_compact_documents_validate_and_refusals_carry_their_phrase() {
    golden("thrift/compact");
}

// -----------------------------------------------------------------------------
// Schema text
// -----------------------------------------------------------------------------

#[test]
fn pathological_schema_texts_are_refused_or_accepted_but_never_panic() {
    let deep_lists = format!("struct S {{ 1: {} }}", "list<".repeat(60_000));
    let deep_values = format!("const i32 C = {}\nstruct S {{}}", "[".repeat(60_000));
    let deep_maps = format!("const i32 C = {}\nstruct S {{}}", "{1:".repeat(60_000));
    let many_tokens = format!("struct S {{ {} }}", "1 ".repeat(120_000));
    let many_semis = format!("struct S {{ {} }}", ";".repeat(200_000));
    let long_comment = format!("// {}\nstruct S {{}}", "x".repeat(200_000));
    let long_word = format!("struct {} {{}}", "a".repeat(200_000));
    let many_parens = format!("struct S (a=\"b\") {}", "(".repeat(100_000));
    for text in [
        deep_lists,
        deep_values,
        deep_maps,
        many_tokens,
        many_semis,
        long_comment,
        long_word,
        many_parens,
        "\u{feff}struct S {}".to_string(),
        "struct".to_string(),
        "{".to_string(),
        "}".to_string(),
        "struct S { 1: map<i32> a }".to_string(),
        "struct S { 1: map<i32,> a }".to_string(),
        "struct S { 1: list<> a }".to_string(),
        "struct S { 1: i32 a = [1, 2 }".to_string(),
        "struct S { 1: i32 a = {1 2} }".to_string(),
        "struct S { 1: i32 a = - }".to_string(),
        "struct S { 1: i32 a = 0x }".to_string(),
        "struct S { 1: i32 a = 1e }".to_string(),
        "struct S { 1: i32 a = 1.e5 }".to_string(),
        "struct S { 1: i32 a = \"\\".to_string(),
        "struct S { 1: i32 a (k = ) }".to_string(),
        "struct S { 1: i32 a (k = 1) }".to_string(),
        "namespace".to_string(),
        "namespace * ".to_string(),
        "typedef".to_string(),
        "const".to_string(),
        "const i32 x".to_string(),
        "enum".to_string(),
        "enum E {".to_string(),
        "enum E { A = }".to_string(),
        "enum E { A = x }".to_string(),
        "struct S { 1: }".to_string(),
        "struct S { :1 i32 a }".to_string(),
        "struct S { 1 i32 a }".to_string(),
        "struct S { 1: required }".to_string(),
        "// tentabus:struct \u{0}".to_string(),
        "struct S { 1: i32 a = 9223372036854775807 }".to_string(),
        "struct S { 1: i32 a = -9223372036854775808 }".to_string(),
        "struct S { 1: i32 a = 0xffffffffffffffff }".to_string(),
    ] {
        let _ = timed("pathological text", Duration::from_secs(2), || {
            on_stack(512, move || THRIFT_OPS.compile(&text).map(|_| ()))
        });
    }
}

// -----------------------------------------------------------------------------
// Fuzz
// -----------------------------------------------------------------------------

fn fuzz_payloads(iterations: usize, seed: u64) {
    let mut rng = Xorshift(seed);
    let started = Instant::now();
    for (format, protocol) in [("thrift", "binary"), ("thrift/compact", "compact")] {
        let compiled = compile(&fixtures::read(format, "order.thrift"));
        let seeds: Vec<Vec<u8>> = fixtures::cases(format, "datum")
            .into_iter()
            .map(|c| c.payload)
            .collect();
        for _ in 0..iterations {
            let mut payload = seeds[rng.below(seeds.len())].clone();
            for _ in 0..1 + rng.below(4) {
                match rng.below(5) {
                    0 if !payload.is_empty() => {
                        let at = rng.below(payload.len());
                        payload[at] = rng.next() as u8;
                    }
                    1 if !payload.is_empty() => {
                        payload.truncate(rng.below(payload.len()));
                    }
                    2 => {
                        let at = rng.below(payload.len() + 1);
                        payload.insert(at, rng.next() as u8);
                    }
                    3 if !payload.is_empty() => {
                        let at = rng.below(payload.len());
                        payload[at] = [0x00, 0x7f, 0x80, 0xff][rng.below(4)];
                    }
                    _ => payload.extend((0..rng.below(6)).map(|_| rng.next() as u8)),
                }
            }
            let one = Instant::now();
            let verdict = check(&compiled, &payload);
            assert!(
                one.elapsed() < Duration::from_millis(500),
                "{protocol}: {payload:?} took {:?}",
                one.elapsed()
            );
            if let Err(SchemaError::Violation(m)) = &verdict {
                assert!(m.len() < 400, "{m}");
            }
        }
    }
    eprintln!(
        "timing: {iterations}x2 mutated payloads: {:?}",
        started.elapsed()
    );
}

#[test]
fn mutated_payloads_never_panic_and_stay_fast() {
    fuzz_payloads(20_000, 0x1234_5678_9abc_def1);
}

// -----------------------------------------------------------------------------
// Validation, both protocols
// -----------------------------------------------------------------------------

// Binary protocol.

// Compact protocol.

// Limits.

#[test]
fn bombs_are_refused_before_anything_is_iterated() {
    let c = compile("struct S { 1: list<i32> l, 2: map<string, list<i64>> m, 3: set<string> t, 4: list<list<list<byte>>> d }");
    let compact = compile(&format!(
        "{COMPACT}struct S {{ 1: list<i32> l, 2: map<string, list<i64>> m, 3: set<string> t }}"
    ));
    let cases: Vec<(&CompiledSchema, Vec<u8>)> = vec![
        (&c, vec![15, 0, 1, 8, 0x7f, 0xff, 0xff, 0xff]),
        (&c, vec![13, 0, 2, 11, 15, 0x7f, 0xff, 0xff, 0xff]),
        (&c, vec![14, 0, 3, 11, 0x3f, 0xff, 0xff, 0xff]),
        (&c, vec![15, 0, 4, 15, 0x00, 0xff, 0xff, 0xff, 15, 15]),
        (&compact, vec![0x19, 0xf5, 0xff, 0xff, 0xff, 0xff, 0x07]),
        (&compact, vec![0x2b, 0xff, 0xff, 0xff, 0xff, 0x07, 0x89]),
        (&compact, vec![0x3a, 0xf8, 0xff, 0xff, 0xff, 0x07]),
    ];
    for (schema, payload) in cases {
        let verdict = timed("length bomb", Duration::from_millis(50), || {
            check(schema, &payload)
        });
        assert!(
            matches!(verdict, Err(SchemaError::Violation(_))),
            "{payload:?}: {verdict:?}"
        );
    }
}

// -----------------------------------------------------------------------------
// Compatibility
// -----------------------------------------------------------------------------

fn compat(old: &str, new: &str, mode: Compatibility) -> Result<(), SchemaError> {
    THRIFT_OPS.check_compatibility(old, new, mode)
}

#[test]
fn compatibility_matrix_for_fields() {
    use Compatibility::{Backward, Forward, Full};
    let old = "struct S { 1: required i32 a, 2: optional string b }";
    // (new text, [backward, forward, full] compatible?)
    for (new, expect) in [
        (
            "struct S { 1: required i32 a, 2: optional string b }",
            [true, true, true],
        ),
        // renaming a field keeps its id
        (
            "struct S { 1: required i32 renamed, 2: optional string b }",
            [true, true, true],
        ),
        // an optional field added
        (
            "struct S { 1: required i32 a, 2: optional string b, 3: i64 c }",
            [true, true, true],
        ),
        // a required field added
        (
            "struct S { 1: required i32 a, 2: optional string b, 3: required i64 c }",
            [false, true, false],
        ),
        // a required field removed
        ("struct S { 2: optional string b }", [true, false, false]),
        // an optional field removed
        ("struct S { 1: required i32 a }", [true, true, true]),
        // required relaxed, optional tightened
        (
            "struct S { 1: i32 a, 2: optional string b }",
            [true, false, false],
        ),
        (
            "struct S { 1: required i32 a, 2: required string b }",
            [false, true, false],
        ),
        // type changes
        (
            "struct S { 1: required i64 a, 2: optional string b }",
            [false, false, false],
        ),
        (
            "struct S { 1: required i32 a, 2: optional binary b }",
            [true, false, false],
        ),
        (
            "struct S { 1: required i32 a, 2: optional i32 b }",
            [false, false, false],
        ),
    ] {
        for (mode, want) in [Backward, Forward, Full].into_iter().zip(expect) {
            let got = compat(old, new, mode);
            assert_eq!(got.is_ok(), want, "{mode:?}: {new} -> {got:?}");
        }
    }
    assert_eq!(compat(old, "garbage", Compatibility::None), Ok(()));
}

// -----------------------------------------------------------------------------
// Field policies (F4 B6)
// -----------------------------------------------------------------------------

mod field_policy {
    use super::*;
    use crate::bus::schema_registry::{SchemaAwareFieldFormat, ValidationBudget};

    fn names(of: &[&str]) -> BTreeSet<String> {
        of.iter().map(|n| n.to_string()).collect()
    }

    fn order_fields() -> Vec<(i16, &'static str, V)> {
        vec![
            (1, "id", V::I64(7)),
            (2, "customer", s("Anna")),
            (3, "status", V::I32(5)),
            (
                4,
                "lines",
                V::List(Wt::Struct, vec![st(vec![(1, s("a")), (2, V::I32(3))])]),
            ),
            (
                5,
                "tags",
                V::Map(Wt::Binary, Wt::I32, vec![(s("k"), V::I32(9))]),
            ),
            (6, "flags", V::Set(Wt::I16, vec![V::I16(1), V::I16(2)])),
            (7, "urgent", V::Bool(true)),
            (8, "total", V::Double(12.5)),
            (9, "note", V::Bin(vec![0, 1, 2, 255])),
            (10, "ref", V::Uuid),
            (11, "payment", st(vec![(1, s("4111"))])),
            (12, "grade", V::Byte(-3)),
            (
                13,
                "checks",
                V::List(Wt::Bool, vec![V::Bool(true), V::Bool(false)]),
            ),
        ]
    }

    fn order_struct(fields: &[(i16, &str, V)], visible: Option<&BTreeSet<String>>) -> V {
        st(fields
            .iter()
            .filter(|(_, name, _)| visible.is_none_or(|v| v.contains(*name)))
            .map(|(id, _, value)| (*id, value.clone()))
            .collect())
    }

    #[test]
    fn a_struct_that_is_not_valid_under_the_schema_is_never_projected() {
        for (compiled, encode) in both(ORDER) {
            let good = encode(&order_struct(&order_fields(), None));
            let visible = names(&["id"]);
            let project = |bytes: &[u8]| {
                THRIFT_OPS.project(
                    &compiled,
                    bytes,
                    &visible,
                    &mut ValidationBudget::unshared(),
                )
            };
            assert!(project(&good[..good.len() - 1]).is_err(), "truncated");
            let mut trailing = good.clone();
            trailing.push(0);
            assert!(project(&trailing).is_err(), "trailing");
            assert!(project(&[]).is_err(), "empty");
            // A required field missing.
            assert!(project(&encode(&st(vec![(2, s("x"))]))).is_err(), "no id");
            // A wrong wire type for a declared field.
            assert!(project(&encode(&st(vec![(1, s("not an i64"))]))).is_err());
            let message = project(&trailing).unwrap_err().to_string();
            assert!(!message.contains("Anna"), "{message}");
        }
    }
}
