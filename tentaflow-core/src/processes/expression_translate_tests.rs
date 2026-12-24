// ===== File: processes/expression_translate_tests.rs - golden, differential, refusal and hostile-input tests for the JUEL/FEEL to CEL translator =====

use super::expression_translate::*;
use crate::flow_engine::envelope::FlowValue;
use crate::flow_engine::expr::{self, ExprScope};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const C: &str = EXPR_TYPE_COERCION;
const D: &str = EXPR_DIVISION_SEMANTICS;
const E: &str = EXPR_EMPTY_SEMANTICS;
const M: &str = EXPR_MISSING_VALUE;

fn juel(source: &str) -> Result<Translation, TranslationRefusal> {
    translate(source, SourceLanguage::Juel)
}

fn codes(translation: &Translation) -> Vec<&'static str> {
    translation.warnings.iter().map(|w| w.code).collect()
}

fn refusal(source: &str, language: SourceLanguage) -> TranslationRefusal {
    match translate(source, language) {
        Ok(t) => panic!(
            "`{source}` was translated to `{}` but must be refused",
            t.cel
        ),
        Err(refusal) => refusal,
    }
}

// ---- (a) golden table ----

fn assert_golden(source: &str, language: SourceLanguage, expected: &str, expected_codes: &[&str]) {
    let translation =
        translate(source, language).unwrap_or_else(|r| panic!("`{source}` refused: {r}"));
    assert_eq!(translation.cel, expected, "cel for `{source}`");
    let mut actual = codes(&translation);
    let mut wanted = expected_codes.to_vec();
    actual.sort_unstable();
    wanted.sort_unstable();
    assert_eq!(
        actual, wanted,
        "warnings for `{source}`: {:?}",
        translation.warnings
    );
}

#[test]
fn juel_golden_table() {
    let cases: &[(&str, &str, &[&str])] = &[
        ("${true}", "true", &[]),
        ("${false}", "false", &[]),
        ("${null}", "null", &[]),
        ("${42}", "42", &[]),
        ("${-5}", "-5", &[]),
        ("${1.5}", "1.5", &[]),
        ("${1e3}", "1000.0", &[]),
        ("${'abc'}", "\"abc\"", &[]),
        ("${\"abc\"}", "\"abc\"", &[]),
        ("#{x}", "vars.x", &[]),
        ("${x}", "vars.x", &[]),
        ("  ${x}  ", "vars.x", &[]),
        ("\u{1}${x}\u{1f}", "vars.x", &[]),
        ("${ x }", "vars.x", &[]),
        ("${a.b}", "vars.a.b", &[M]),
        ("${a['b']}", "vars.a.b", &[M]),
        ("${a['b c']}", "vars.a[\"b c\"]", &[M]),
        ("${a[0]}", "vars.a[0]", &[M]),
        ("${a[i]}", "vars.a[vars.i]", &[M]),
        ("${if}", "vars[\"if\"]", &[]),
        ("${in}", "vars[\"in\"]", &[]),
        ("${a.in}", "vars.a[\"in\"]", &[M]),
        ("${é}", "vars[\"é\"]", &[]),
        ("${日本語.名前}", "vars[\"日本語\"][\"名前\"]", &[M]),
        ("${execution.getVariable('x')}", "vars.x", &[M]),
        ("${execution.getVariable('x').y}", "vars.x.y", &[M]),
        (
            "${execution.getVariable('my var')}",
            "vars[\"my var\"]",
            &[M],
        ),
        ("${variables}", "vars.variables", &[]),
        ("${variables.x}", "vars.variables.x", &[M]),
        ("${variables['x y']}", "vars.variables[\"x y\"]", &[M]),
        ("${execution.variables.x}", "vars.x", &[M]),
        ("${execution.variables['x']}", "vars.x", &[M]),
        ("${1 == 1}", "1 == 1", &[]),
        ("${true == false}", "true == false", &[]),
        ("${'a' == 'a'}", "\"a\" == \"a\"", &[]),
        ("${x == 1}", "vars.x == 1", &[C]),
        ("${x == null}", "vars.x == null", &[]),
        ("${null != x}", "null != vars.x", &[]),
        ("${1 == null}", "1 == null", &[]),
        ("${'a' != null}", "\"a\" != null", &[]),
        ("${a.b == null}", "vars.a.b == null", &[M]),
        (
            "${execution.getVariable('x') == null}",
            "vars.x == null",
            &[M],
        ),
        ("${(a + 1) == null}", "(vars.a + 1) == null", &[C, C]),
        ("${x < null}", "vars.x < null", &[C]),
        ("${x eq 1}", "vars.x == 1", &[C]),
        ("${x ne 1}", "vars.x != 1", &[C]),
        ("${1 < 2}", "1 < 2", &[]),
        ("${1 > 2}", "1 > 2", &[]),
        ("${x lt 2}", "vars.x < 2", &[C]),
        ("${x gt 2}", "vars.x > 2", &[C]),
        ("${x le 2}", "vars.x <= 2", &[C]),
        ("${x ge 2}", "vars.x >= 2", &[C]),
        ("${1 >= 1}", "1 >= 1", &[]),
        ("${1 <= 1}", "1 <= 1", &[]),
        ("${1 == 'a'}", "1 == \"a\"", &[C]),
        ("${1 == 1.0}", "1 == 1.0", &[C]),
        ("${true < false}", "true < false", &[C]),
        ("${a == b}", "vars.a == vars.b", &[C]),
        ("${x.y.z == 'q'}", "vars.x.y.z == \"q\"", &[M, C]),
        (
            "${x == 'a' || y == 1}",
            "(vars.x == \"a\") || (vars.y == 1)",
            &[C, C],
        ),
        (
            "${x == 'a' || x == 'b'}",
            "(vars.x == \"a\") || (vars.x == \"b\")",
            &[C, C],
        ),
        (
            "${x == 1 && x == 1}",
            "(vars.x == 1) && (vars.x == 1)",
            &[C],
        ),
        ("${a && b}", "vars.a && vars.b", &[C, C]),
        ("${a and b}", "vars.a && vars.b", &[C, C]),
        ("${a || b}", "vars.a || vars.b", &[C, C]),
        ("${a or b}", "vars.a || vars.b", &[C, C]),
        ("${a && a}", "vars.a && vars.a", &[C]),
        ("${!a}", "!vars.a", &[C]),
        ("${not a}", "!vars.a", &[C]),
        ("${!true}", "!true", &[]),
        ("${!(a && b)}", "!(vars.a && vars.b)", &[C, C]),
        ("${!(1 < 2)}", "!(1 < 2)", &[]),
        ("${a || b && c}", "vars.a || (vars.b && vars.c)", &[C, C, C]),
        (
            "${(a || b) && c}",
            "(vars.a || vars.b) && vars.c",
            &[C, C, C],
        ),
        ("${a && b || c}", "(vars.a && vars.b) || vars.c", &[C, C, C]),
        ("${1 > 2 || 3 >= 3}", "(1 > 2) || (3 >= 3)", &[]),
        ("${true && false}", "true && false", &[]),
        ("${!1}", "!1", &[C]),
        ("${!!a}", "!(!vars.a)", &[C]),
        ("${(!a).b}", "(!vars.a).b", &[M, C]),
        ("${(!a)[0]}", "(!vars.a)[0]", &[M, C]),
        ("${(-x).y}", "(-vars.x).y", &[M, C]),
        ("${empty ''}", "(size(\"\") == 0)", &[]),
        ("${a || b || c}", "vars.a || vars.b || vars.c", &[C, C, C]),
        ("${a - b - c}", "vars.a - vars.b - vars.c", &[C, C]),
        ("${a - (b - c)}", "vars.a - (vars.b - vars.c)", &[C, C]),
        ("${1 + 2 + 3 * 4 * 5}", "1 + 2 + (3 * 4 * 5)", &[]),
        ("${a == b == c}", "(vars.a == vars.b) == vars.c", &[C, C]),
        ("${s < '\u{e000}'}", "vars.s < \"\u{e000}\"", &[C, C]),
        ("${s < 'abc'}", "vars.s < \"abc\"", &[C]),
        ("${1 + 2 * 3}", "1 + (2 * 3)", &[]),
        ("${(1 + 2) * 3}", "(1 + 2) * 3", &[]),
        ("${1 - 2 - 3}", "1 - 2 - 3", &[]),
        ("${1 - (2 - 3)}", "1 - (2 - 3)", &[]),
        ("${8 mod 3}", "8 % 3", &[]),
        ("${8 % 3}", "8 % 3", &[]),
        ("${2 * 3 + 4 * 5}", "(2 * 3) + (4 * 5)", &[]),
        ("${1.5 * 2.0}", "1.5 * 2.0", &[]),
        ("${1.0 % 2.0}", "1.0 % 2.0", &[C]),
        ("${x + 1}", "vars.x + 1", &[C]),
        ("${x * 2 + 1}", "(vars.x * 2) + 1", &[C, C]),
        ("${'a' + 'b'}", "\"a\" + \"b\"", &[C]),
        ("${1 + 'b'}", "1 + \"b\"", &[C]),
        ("${7 / 2}", "7 / 2", &[D]),
        ("${7 div 2}", "7 / 2", &[D]),
        ("${7.0 / 2.0}", "7.0 / 2.0", &[]),
        ("${7.0 / 2}", "7.0 / 2", &[D]),
        ("${x / 2}", "vars.x / 2", &[D, C]),
        ("${-x}", "(-vars.x)", &[C]),
        ("${- -x}", "(-(-vars.x))", &[C, C]),
        ("${-(1 + 2)}", "(-(1 + 2))", &[]),
        ("${a ? 1 : 2}", "vars.a ? 1 : 2", &[C]),
        (
            "${a ? b : c ? d : e}",
            "vars.a ? vars.b : (vars.c ? vars.d : vars.e)",
            &[C, C],
        ),
        (
            "${(a ? b : c) ? d : e}",
            "(vars.a ? vars.b : vars.c) ? vars.d : vars.e",
            &[C, C],
        ),
        (
            "${x > 1 ? 'big' : 'small'}",
            "(vars.x > 1) ? \"big\" : \"small\"",
            &[C],
        ),
        ("${true ? 1 : 2}", "true ? 1 : 2", &[]),
        ("${1 ? 2 : 3}", "1 ? 2 : 3", &[C]),
        ("${empty x}", "(size(vars.x) == 0)", &[E]),
        ("${!empty x}", "!(size(vars.x) == 0)", &[E]),
        ("${not empty x}", "!(size(vars.x) == 0)", &[E]),
        ("${empty x && y}", "(size(vars.x) == 0) && vars.y", &[E, C]),
        ("${empty a.b}", "(size(vars.a.b) == 0)", &[M, E]),
        ("${\"a\\\"b\"}", "\"a\\\"b\"", &[]),
        ("${'it\\'s'}", "\"it's\"", &[]),
        ("${'a\\\\b'}", "\"a\\\\b\"", &[]),
        ("${'a\nb'}", "\"a\\nb\"", &[]),
        ("${'😀 é'}", "\"😀 é\"", &[]),
    ];
    assert!(cases.len() >= 60);
    for (source, expected, expected_codes) in cases {
        assert_golden(source, SourceLanguage::Juel, expected, expected_codes);
    }
}

#[test]
fn feel_golden_table() {
    let cases: &[(&str, &str, &[&str])] = &[
        ("= x", "vars.x", &[M]),
        ("=x", "vars.x", &[M]),
        ("= x = 1", "vars.x == 1", &[M, C]),
        ("= x != 1", "vars.x != 1", &[M, C]),
        ("= x < 5", "vars.x < 5", &[M, C]),
        ("= x >= 5", "vars.x >= 5", &[M, C]),
        ("= 1 < 5", "1 < 5", &[]),
        ("= a and b", "vars.a && vars.b", &[M, M, C, C]),
        (
            "= a or b and c",
            "vars.a || (vars.b && vars.c)",
            &[M, M, M, C, C, C],
        ),
        ("= not(a)", "!vars.a", &[M, C]),
        ("= a.b.c", "vars.a.b.c", &[M]),
        ("= \"abc\" = \"abc\"", "\"abc\" == \"abc\"", &[]),
        ("= if a then 1 else 2", "vars.a ? 1 : 2", &[M, C]),
        (
            "= if a then b else if c then d else e",
            "vars.a ? vars.b : (vars.c ? vars.d : vars.e)",
            &[M, M, M, M, M, C, C],
        ),
        ("= x in [1..5]", "vars.x >= 1 && vars.x <= 5", &[M, C, C]),
        ("= x in (1..5]", "vars.x > 1 && vars.x <= 5", &[M, C, C]),
        ("= x in [1..5)", "vars.x >= 1 && vars.x < 5", &[M, C, C]),
        ("= x in (1..5)", "vars.x > 1 && vars.x < 5", &[M, C, C]),
        ("= 3 in [1..5]", "3 >= 1 && 3 <= 5", &[]),
        (
            "= x in [a..b]",
            "vars.x >= vars.a && vars.x <= vars.b",
            &[M, M, M, C, C],
        ),
        ("= x in [1,2,3]", "vars.x in [1, 2, 3]", &[M, C, C, C]),
        ("= 2 in [1,2,3]", "2 in [1, 2, 3]", &[]),
        ("= x = null", "vars.x == null", &[M]),
        ("= x > -1", "vars.x > -1", &[M, C]),
        ("= null", "null", &[]),
        ("= true", "true", &[]),
        ("= \"a\\\"b\"", "\"a\\\"b\"", &[]),
        (
            "= (a or b) and c",
            "(vars.a || vars.b) && vars.c",
            &[M, M, M, C, C, C],
        ),
    ];
    for (source, expected, expected_codes) in cases {
        assert_golden(source, SourceLanguage::Feel, expected, expected_codes);
        let auto = translate(source, SourceLanguage::Auto).expect("auto detects a leading =");
        assert_eq!(
            auto,
            translate(source, SourceLanguage::Feel).unwrap(),
            "auto detection for `{source}`"
        );
    }
    assert_eq!(
        translate("x = 1", SourceLanguage::Feel).unwrap().cel,
        "vars.x == 1"
    );
}

// ---- fixes: context API, constant overflow, Java whitespace, FEEL numbers ----

// ---- (b) differential tests against independent JUEL models ----

#[derive(Debug, Clone, PartialEq)]
enum V {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<V>),
    Map(BTreeMap<String, V>),
}

impl V {
    fn json(&self) -> Value {
        match self {
            V::Null => Value::Null,
            V::Bool(b) => json!(b),
            V::Int(n) => json!(n),
            V::Float(f) => serde_json::Number::from_f64(*f).map_or(Value::Null, Value::Number),
            V::Str(s) => json!(s),
            V::List(items) => Value::Array(items.iter().map(V::json).collect()),
            V::Map(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), v.json())).collect()),
        }
    }
}

/// Numbers compare by value (JUEL `7.0` and CEL `7` are the same number here);
/// a non-finite JUEL double has no CEL counterpart.
fn same(expected: &V, actual: &Value) -> bool {
    match (expected, actual) {
        (V::Null, Value::Null) => true,
        (V::Bool(a), Value::Bool(b)) => a == b,
        (V::Int(a), Value::Number(b)) => b.as_f64() == Some(*a as f64),
        (V::Float(a), Value::Number(b)) => a.is_finite() && b.as_f64() == Some(*a),
        (V::Str(a), Value::String(b)) => a == b,
        (V::List(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
        }
        (V::Map(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
        }
        _ => false,
    }
}

type Outcome = Result<V, ()>;

/// Why a JUEL result may legitimately differ from the CEL result. Every
/// reason names the warning code the translation owes the reader.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    /// Unset context variable, missing key, out-of-range index or null base/key.
    MissingValue,
    /// Null operand coerced to false or 0.
    NullCoercion,
    /// Operands of different runtime kinds, numeric strings, float modulo.
    MixedKinds,
    /// Null or text used as a boolean.
    BoolCoercion,
    /// `/` where the operands are not both floats.
    IntegerDivision,
    /// `empty` on null or on a number or boolean.
    EmptyOnScalar,
    /// Strings whose UTF-16 and code point orders disagree.
    StringOrder,
}

impl Why {
    fn code(self) -> &'static str {
        match self {
            Why::MissingValue => M,
            Why::NullCoercion | Why::MixedKinds | Why::BoolCoercion | Why::StringOrder => C,
            Why::IntegerDivision => D,
            Why::EmptyOnScalar => E,
        }
    }

    fn message_hint(self) -> &'static str {
        match self {
            Why::MissingValue => "evaluation error in CEL",
            Why::NullCoercion | Why::MixedKinds => "operand types",
            Why::BoolCoercion => "boolean",
            Why::IntegerDivision => "floating-point",
            Why::EmptyOnScalar => "null or unset value as empty",
            Why::StringOrder => "UTF-16",
        }
    }
}

type Reasons = BTreeSet<Why>;

#[derive(Clone, Copy)]
enum Num {
    I(i64),
    F(f64),
}

impl Num {
    fn f(self) -> f64 {
        match self {
            Num::I(i) => i as f64,
            Num::F(f) => f,
        }
    }
}

fn same_kind(a: &V, b: &V) -> bool {
    std::mem::discriminant(a) == std::mem::discriminant(b)
}

/// EL 3.0 section 1.8 coercions, restricted to the value kinds the grid uses.
fn to_bool(v: &V, r: &mut Reasons) -> Result<bool, ()> {
    match v {
        V::Bool(b) => Ok(*b),
        V::Null => {
            r.insert(Why::BoolCoercion);
            Ok(false)
        }
        V::Str(s) => {
            r.insert(Why::BoolCoercion);
            Ok(s.eq_ignore_ascii_case("true"))
        }
        _ => Err(()),
    }
}

fn to_num(v: &V, r: &mut Reasons) -> Result<Num, ()> {
    match v {
        V::Int(i) => Ok(Num::I(*i)),
        V::Float(f) => Ok(Num::F(*f)),
        V::Null => {
            r.insert(Why::NullCoercion);
            Ok(Num::I(0))
        }
        V::Str(s) => {
            r.insert(Why::MixedKinds);
            if s.is_empty() {
                return Ok(Num::I(0));
            }
            s.parse::<i64>()
                .map(Num::I)
                .or_else(|_| s.parse::<f64>().map(Num::F))
                .map_err(|_| ())
        }
        _ => Err(()),
    }
}

fn el_eq(a: &V, b: &V, r: &mut Reasons) -> Result<bool, ()> {
    if a == b {
        return Ok(true);
    }
    if *a == V::Null || *b == V::Null || same_kind(a, b) {
        return Ok(false);
    }
    r.insert(Why::MixedKinds);
    let (float, int) = (
        matches!(a, V::Float(_)) || matches!(b, V::Float(_)),
        matches!(a, V::Int(_)) || matches!(b, V::Int(_)),
    );
    if float {
        return Ok(to_num(a, r)?.f() == to_num(b, r)?.f());
    }
    if int {
        return match (to_num(a, r)?, to_num(b, r)?) {
            (Num::I(x), Num::I(y)) => Ok(x == y),
            _ => Err(()),
        };
    }
    if matches!(a, V::Bool(_)) || matches!(b, V::Bool(_)) {
        // The mismatch itself is the reason; the text-to-boolean step is part of it.
        let mut ignored = Reasons::new();
        return Ok(to_bool(a, &mut ignored)? == to_bool(b, &mut ignored)?);
    }
    Err(())
}

fn el_cmp(a: &V, b: &V, r: &mut Reasons) -> Result<Option<std::cmp::Ordering>, ()> {
    use std::cmp::Ordering::Equal;
    if *a == V::Null && *b == V::Null {
        r.insert(Why::NullCoercion);
        return Ok(Some(Equal));
    }
    if *a == V::Null || *b == V::Null {
        r.insert(Why::NullCoercion);
        return Ok(None);
    }
    if !same_kind(a, b) {
        r.insert(Why::MixedKinds);
        if matches!(a, V::Float(_)) || matches!(b, V::Float(_)) {
            return Ok(to_num(a, r)?.f().partial_cmp(&to_num(b, r)?.f()));
        }
        return match (to_num(a, r)?, to_num(b, r)?) {
            (Num::I(x), Num::I(y)) => Ok(Some(x.cmp(&y))),
            _ => Err(()),
        };
    }
    match (a, b) {
        (V::Int(x), V::Int(y)) => Ok(Some(x.cmp(y))),
        (V::Float(x), V::Float(y)) => Ok(x.partial_cmp(y)),
        (V::Str(x), V::Str(y)) => {
            let utf16 = x.encode_utf16().cmp(y.encode_utf16());
            if utf16 != x.cmp(y) {
                r.insert(Why::StringOrder);
            }
            Ok(Some(utf16))
        }
        _ => Err(()),
    }
}

fn el_arith(op: &BinOp, a: &V, b: &V, r: &mut Reasons) -> Outcome {
    if *a == V::Null && *b == V::Null {
        r.insert(Why::NullCoercion);
        return Ok(V::Int(0));
    }
    if *op == BinOp::Div {
        if !(matches!(a, V::Float(_)) && matches!(b, V::Float(_))) {
            r.insert(Why::IntegerDivision);
        }
        return Ok(V::Float(to_num(a, r)?.f() / to_num(b, r)?.f()));
    }
    let (x, y) = (to_num(a, r)?, to_num(b, r)?);
    match (x, y) {
        (Num::I(x), Num::I(y)) => Ok(V::Int(match op {
            BinOp::Add => x.wrapping_add(y),
            BinOp::Sub => x.wrapping_sub(y),
            BinOp::Mul => x.wrapping_mul(y),
            _ if y == 0 => return Err(()),
            _ => x.wrapping_rem(y),
        })),
        (x, y) => {
            if !(matches!(a, V::Float(_)) && matches!(b, V::Float(_))) || *op == BinOp::Mod {
                r.insert(Why::MixedKinds);
            }
            Ok(V::Float(match op {
                BinOp::Add => x.f() + y.f(),
                BinOp::Sub => x.f() - y.f(),
                BinOp::Mul => x.f() * y.f(),
                _ => x.f() % y.f(),
            }))
        }
    }
}

/// JUEL model: a missing map key or out-of-range index is null, an unset
/// `execution` variable is null, an unresolved top-level identifier is an
/// error. `r` collects the reasons the evaluated path could diverge from CEL.
fn reference(expr: &Expr, vars: &BTreeMap<String, V>, r: &mut Reasons) -> Outcome {
    Ok(match expr {
        Expr::Int(n) => V::Int(*n),
        Expr::Float(f) => V::Float(*f),
        Expr::Str(s) => V::Str(s.clone()),
        Expr::Bool(b) => V::Bool(*b),
        Expr::Null => V::Null,
        Expr::Var(name) => vars.get(name).cloned().ok_or(())?,
        Expr::ContextVar(name) => match vars.get(name) {
            Some(value) => value.clone(),
            None => {
                r.insert(Why::MissingValue);
                V::Null
            }
        },
        Expr::Member(base, name) => match reference(base, vars, r)? {
            V::Null => {
                r.insert(Why::MissingValue);
                V::Null
            }
            V::Map(map) => map.get(name).cloned().unwrap_or_else(|| {
                r.insert(Why::MissingValue);
                V::Null
            }),
            _ => return Err(()),
        },
        Expr::Index(base, key) => {
            let base = reference(base, vars, r)?;
            let key = reference(key, vars, r)?;
            match (base, key) {
                (V::Null, _) | (_, V::Null) => {
                    r.insert(Why::MissingValue);
                    V::Null
                }
                (V::List(items), key) => {
                    if !matches!(key, V::Int(_)) {
                        r.insert(Why::MixedKinds);
                    }
                    let index = match to_num(&key, r)? {
                        Num::I(i) => i,
                        Num::F(f) => f.trunc() as i64,
                    };
                    match usize::try_from(index)
                        .ok()
                        .and_then(|i| items.get(i).cloned())
                    {
                        Some(item) => item,
                        None => {
                            r.insert(Why::MissingValue);
                            V::Null
                        }
                    }
                }
                (V::Map(map), V::Str(key)) => map.get(&key).cloned().unwrap_or_else(|| {
                    r.insert(Why::MissingValue);
                    V::Null
                }),
                _ => return Err(()),
            }
        }
        Expr::Not(inner) => V::Bool(!to_bool(&reference(inner, vars, r)?, r)?),
        Expr::Neg(inner) => match to_num(&reference(inner, vars, r)?, r)? {
            Num::I(i) => V::Int(i.wrapping_neg()),
            Num::F(f) => V::Float(-f),
        },
        Expr::Empty(inner) => V::Bool(match reference(inner, vars, r)? {
            V::Str(s) => s.is_empty(),
            V::List(l) => l.is_empty(),
            V::Map(m) => m.is_empty(),
            V::Null => {
                r.insert(Why::EmptyOnScalar);
                true
            }
            _ => {
                r.insert(Why::EmptyOnScalar);
                false
            }
        }),
        Expr::Ternary(c, t, e) => {
            let condition = reference(c, vars, r)?;
            if to_bool(&condition, r)? {
                reference(t, vars, r)?
            } else {
                reference(e, vars, r)?
            }
        }
        Expr::Binary(BinOp::And, l, rhs) => {
            let left = reference(l, vars, r)?;
            if !to_bool(&left, r)? {
                V::Bool(false)
            } else {
                let right = reference(rhs, vars, r)?;
                V::Bool(to_bool(&right, r)?)
            }
        }
        Expr::Binary(BinOp::Or, l, rhs) => {
            let left = reference(l, vars, r)?;
            if to_bool(&left, r)? {
                V::Bool(true)
            } else {
                let right = reference(rhs, vars, r)?;
                V::Bool(to_bool(&right, r)?)
            }
        }
        Expr::Binary(op, l, rhs) => {
            let (a, b) = (reference(l, vars, r)?, reference(rhs, vars, r)?);
            let ordering = |wanted: fn(std::cmp::Ordering) -> bool, r: &mut Reasons| {
                Ok::<_, ()>(V::Bool(el_cmp(&a, &b, r)?.is_some_and(wanted)))
            };
            match op {
                BinOp::Eq => V::Bool(el_eq(&a, &b, r)?),
                BinOp::Ne => V::Bool(!el_eq(&a, &b, r)?),
                BinOp::Lt => ordering(|o| o.is_lt(), r)?,
                BinOp::Gt => ordering(|o| o.is_gt(), r)?,
                BinOp::Le => ordering(|o| o.is_le(), r)?,
                BinOp::Ge => ordering(|o| o.is_ge(), r)?,
                _ => el_arith(op, &a, &b, r)?,
            }
        }
        Expr::Range { .. } | Expr::InList(..) => return Err(()),
    })
}

fn grid() -> Vec<BTreeMap<String, V>> {
    let mut grid = Vec::new();
    for (i, a) in [-3, 0, 2, 7].into_iter().enumerate() {
        for (j, b) in [0, 3].into_iter().enumerate() {
            for (k, f) in [1.5, 2.0].into_iter().enumerate() {
                for n in ["7", "x"] {
                    for p in [false, true] {
                        for s in ["", "x"] {
                            let step = i + j + k + usize::from(p) + s.len();
                            let list = if step % 2 == 0 {
                                vec![]
                            } else {
                                vec![V::Int(1), V::Int(2)]
                            };
                            let mut map = BTreeMap::from([("w".to_owned(), V::Int(5))]);
                            if step % 3 != 0 {
                                map.insert("k".to_owned(), V::Int(step as i64 % 2));
                            }
                            grid.push(BTreeMap::from([
                                ("a".to_owned(), V::Int(a)),
                                ("b".to_owned(), V::Int(b)),
                                ("f".to_owned(), V::Float(f)),
                                ("n".to_owned(), V::Str(n.to_owned())),
                                ("p".to_owned(), V::Bool(p)),
                                ("q".to_owned(), V::Bool(step % 2 == 1)),
                                ("s".to_owned(), V::Str(s.to_owned())),
                                ("t".to_owned(), V::Str(["x", "b"][step % 2].to_owned())),
                                ("l".to_owned(), V::List(list)),
                                ("m".to_owned(), V::Map(map)),
                                ("z".to_owned(), V::Null),
                                ("w".to_owned(), V::Str("😀".to_owned())),
                            ]));
                        }
                    }
                }
            }
        }
    }
    grid
}

fn evaluate_cel(cel: &str, vars: &BTreeMap<String, V>) -> Result<Value, String> {
    let flow_vars: BTreeMap<String, FlowValue> = vars
        .iter()
        .map(|(k, v)| (k.clone(), FlowValue::Json(v.json())))
        .collect();
    let payload = FlowValue::Empty;
    let artifacts = HashMap::new();
    let meta = BTreeMap::new();
    let scope = ExprScope {
        vars: &flow_vars,
        payload: &payload,
        artifacts: &artifacts,
        meta: &meta,
        extras: &[],
    };
    expr::evaluate_lenient(cel, &scope, None).map_err(|e| e.cause)
}

/// Sources span the coercion-free subset and every known JUEL/CEL divergence
/// (null, absent variable, missing key, floats, numeric strings, booleans as
/// text, UTF-16 ordering); `u` is never bound, `z` is bound to null.
const PROPERTY_SOURCES: &[&str] = &[
    "${a == b}",
    "${a != b}",
    "${a < b}",
    "${a <= b}",
    "${a > b}",
    "${a >= b}",
    "${s == t}",
    "${s != 'x'}",
    "${s < t}",
    "${s >= 'abc'}",
    "${p == q}",
    "${p && q}",
    "${p || q}",
    "${!p}",
    "${not p}",
    "${p and q or !p}",
    "${p || q && !p}",
    "${(p || q) && !(p && q)}",
    "${!!p}",
    "${p ? a : b}",
    "${p ? (q ? 1 : 2) : 3}",
    "${a > b ? s : t}",
    "${a + b}",
    "${a - b - 1}",
    "${a * b + 2}",
    "${a + b * 2}",
    "${(a + b) * 2}",
    "${-a}",
    "${a - -b}",
    "${a % 3}",
    "${a mod 3}",
    "${a % b}",
    "${empty s}",
    "${!empty s}",
    "${empty l}",
    "${not empty l}",
    "${empty m}",
    "${empty s || empty l}",
    "${l[0]}",
    "${l[1] == 2}",
    "${m.w}",
    "${m['w'] + 1}",
    "${m.w == 5 && !empty m}",
    "${a == 2 || s == 'x'}",
    "${p && a > 0 ? 'pos' : 'other'}",
    "${a eq b}",
    "${execution.getVariable('a') + execution.variables.b}",
    "${a == null}",
    "${s != null && p}",
    "${p || l[5] == 1}",
    "${!p && l[5] == 1}",
    "${a + b + a - b - a}",
    "${p || q || p && q}",
    "${a * b * a % 5 % 3}",
    // null, unset and missing values
    "${z}",
    "${u}",
    "${z == null}",
    "${z != null}",
    "${u == null}",
    "${execution.getVariable('u') == null}",
    "${execution.getVariable('u')}",
    "${execution.getVariable('z') == null}",
    "${execution.variables.u != null}",
    "${m.k == null}",
    "${m.k != null}",
    "${m.k}",
    "${m.w == null}",
    "${m.nope == null}",
    "${l[5] == null}",
    "${l[0] == null}",
    "${l[-1] == null}",
    "${empty z}",
    "${empty u}",
    "${empty m.k}",
    "${empty l[9]}",
    "${!z}",
    "${z || p}",
    "${z ? 1 : 2}",
    "${n ? 1 : 2}",
    "${s ? 1 : 2}",
    "${!n}",
    "${p && z}",
    "${a + z}",
    "${z + z}",
    "${-z}",
    "${z < a}",
    "${z <= z}",
    "${z >= null}",
    "${null / null}",
    "${z / z}",
    "${l[null]}",
    "${m[null]}",
    "${l[z]}",
    "${empty a}",
    "${empty p}",
    // numeric strings, floats, int/float mixes
    "${a == n}",
    "${n == 7}",
    "${n == '7'}",
    "${n < a}",
    "${n + a}",
    "${a + n}",
    "${n * 2}",
    "${f == 2}",
    "${f == a}",
    "${f + a}",
    "${f * 2.0}",
    "${f < a}",
    "${f > 1}",
    "${f % 2}",
    "${f == f}",
    "${f + f}",
    "${f == 1.5}",
    "${a / b}",
    "${a / 2}",
    "${a div 2}",
    "${f / 2.0}",
    "${f / f}",
    "${7 / 2}",
    "${7.0 / 2.0}",
    "${a / 2.0}",
    "${l[f - 1.5]}",
    "${a + ''}",
    "${'' + ''}",
    // booleans as text
    "${p == 'true'}",
    "${p == n}",
    "${p && n}",
    "${n || p}",
    // UTF-16 against code point ordering (one side is always a literal)
    "${w < '\u{e000}'}",
    "${'\u{e000}' >= w}",
    "${w < 'a'}",
    "${w > 'a'}",
    // literal-only and bare-variable forms stay silent
    "${a}",
    "${f}",
    "${s}",
    "${1 + 2}",
    "${'a' == 'a'}",
    "${1 < 2 && 2 < 3}",
    "${true ? 1 : 2}",
    "${empty ''}",
];

#[test]
fn juel_and_cel_never_diverge_silently() {
    let grid = grid();
    let mut agreed_clean = 0usize;
    let mut clean_with_warnings = 0usize;
    let mut diverged = 0usize;
    let mut per_reason: BTreeMap<Why, usize> = BTreeMap::new();
    let mut silent_sources = 0usize;
    for source in PROPERTY_SOURCES {
        let translation = juel(source).unwrap_or_else(|r| panic!("`{source}` refused: {r}"));
        let parsed = parse(source, SourceLanguage::Juel).unwrap();
        if translation.warnings.is_empty() {
            silent_sources += 1;
        }
        for vars in &grid {
            let mut reasons = Reasons::new();
            let expected = reference(&parsed.expr, vars, &mut reasons);
            let actual = evaluate_cel(&translation.cel, vars);
            let agree = match (&expected, &actual) {
                (Ok(e), Ok(a)) => same(e, a),
                (Err(()), Err(_)) => true,
                _ => false,
            };
            if reasons.is_empty() {
                assert!(
                    agree,
                    "unexplained divergence for `{source}` -> `{}` with {vars:?}: JUEL {expected:?}, CEL {actual:?}",
                    translation.cel
                );
                agreed_clean += 1;
                clean_with_warnings += usize::from(!translation.warnings.is_empty());
                continue;
            }
            if !agree {
                diverged += 1;
            }
            for why in &reasons {
                *per_reason.entry(*why).or_default() += 1;
                assert!(
                    translation
                        .warnings
                        .iter()
                        .any(|w| w.code == why.code() && w.message.contains(why.message_hint())),
                    "`{source}` -> `{}` owes {why:?} ({}) with {vars:?}: {:?}",
                    translation.cel,
                    why.code(),
                    translation.warnings
                );
            }
        }
    }
    assert!(agreed_clean > 3000, "only {agreed_clean} reason-free rows");
    assert!(
        clean_with_warnings > 1000,
        "only {clean_with_warnings} reason-free rows that carry warnings"
    );
    assert!(diverged > 800, "only {diverged} diverging rows");
    for why in [
        Why::MissingValue,
        Why::NullCoercion,
        Why::MixedKinds,
        Why::BoolCoercion,
        Why::IntegerDivision,
        Why::EmptyOnScalar,
        Why::StringOrder,
    ] {
        assert!(
            per_reason.get(&why).copied().unwrap_or(0) > 0,
            "{why:?} was never exercised: {per_reason:?}"
        );
    }
    assert!(
        silent_sources >= 8,
        "only {silent_sources} warning-free sources"
    );
}

// ---- T1: independent evaluator over constant expressions ----

// ---- T4: FEEL ranges and lists against an independent evaluator ----

// ---- (c) refusals ----

// ---- (d) hostile input ----

#[test]
fn hostile_inputs_are_refused_without_panicking() {
    let long = format!("${{{}}}", "1+".repeat(300));
    assert_eq!(refusal(&long, SourceLanguage::Juel).code, EXPR_TOO_LONG);
    let exact = format!("${{'{}'}}", "a".repeat(512 - 5));
    assert!(juel(&exact).is_ok(), "512 characters are still accepted");
    let over = format!("${{'{}'}}", "a".repeat(512 - 4));
    assert_eq!(refusal(&over, SourceLanguage::Juel).code, EXPR_TOO_LONG);
    let non_ascii = format!("${{'{}'}}", "é".repeat(520));
    assert_eq!(
        refusal(&non_ascii, SourceLanguage::Juel).code,
        EXPR_TOO_LONG,
        "the cap counts characters"
    );

    let parens = "(".repeat(5000);
    assert_eq!(
        refusal(&format!("${{{parens}x}}"), SourceLanguage::Juel).code,
        EXPR_TOO_LONG
    );
    assert_eq!(refusal(&parens, SourceLanguage::Auto).code, EXPR_TOO_LONG);

    let deep = |n: usize| format!("${{{}x{}}}", "(".repeat(n), ")".repeat(n));
    assert_eq!(juel(&deep(63)).unwrap().cel, "vars.x");
    assert_eq!(refusal(&deep(64), SourceLanguage::Juel).code, EXPR_TOO_DEEP);
    assert_eq!(
        refusal(&deep(200), SourceLanguage::Juel).code,
        EXPR_TOO_DEEP
    );
    let bangs = |n: usize| format!("${{{}x}}", "!".repeat(n));
    assert_eq!(juel(&bangs(2)).unwrap().cel, "!(!vars.x)");
    assert_eq!(
        refusal(&bangs(63), SourceLanguage::Juel).code,
        EXPR_INVALID_RESULT
    );
    assert_eq!(
        refusal(&bangs(300), SourceLanguage::Juel).code,
        EXPR_TOO_DEEP
    );
    let feel_deep = format!("={}x{}", "(".repeat(100), ")".repeat(100));
    assert_eq!(
        refusal(&feel_deep, SourceLanguage::Auto).code,
        EXPR_TOO_DEEP
    );

    // Within the parser bound but beyond the CEL nesting cap: the final
    // validation refuses instead of handing the evaluator a deep program.
    let ternaries = format!("${{{}z}}", "a?b:".repeat(20));
    assert_eq!(
        refusal(&ternaries, SourceLanguage::Juel).code,
        EXPR_INVALID_RESULT
    );
    let chain = format!("${{{}1{}}}", "1-(".repeat(40), ")".repeat(40));
    assert_eq!(
        refusal(&chain, SourceLanguage::Juel).code,
        EXPR_INVALID_RESULT
    );
}
