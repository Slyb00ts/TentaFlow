// ===== File: flow_engine/expr.rs - CEL expression evaluation over the flow scope (HARNESS_PLAN §3.12) =====
//
// Single expression engine for every CEL consumer in the flow engine:
// `condition.expression`, `loop.until`, `map.items` and the generic
// `input_mapping`/`output_mapping` in the executor. The scope binds `vars`,
// `payload`, `artifacts` and `meta` plus caller-supplied extras (`item`,
// `index`, `iteration`) as top-level CEL variables.
//
// Crate choice: `cel` 0.13 - the renamed continuation of `cel-interpreter`
// (cel-rust project; `cel-interpreter` stopped at 0.10). Sandboxed, no I/O,
// non-Turing-complete. Hostile input is contained by up-front validation and
// a budget, not by panic-catching: a length cap, a nesting cap over brackets
// AND `?` ternaries (the crate's own parser recursion guard does NOT cover
// list/map literals and panics on the ternary chains it does cover), a
// wall-clock evaluation deadline, and a dedicated big-stack worker thread for
// parser/interpreter recursion. The worker's panic-to-error translation is
// dev/test-only belt-and-braces - the production binary builds with
// `panic = "abort"`, so a reachable panic aborts the process before any
// boundary could see it. The real defense is the hostile-input test battery
// below, pinning that JSON-representable scopes cannot reach known panic
// sites in cel 0.13; any reachable panic found there is a bug to neutralize
// with pre-parse/pre-eval validation, never something to catch.

use std::collections::{BTreeMap, HashMap};
use std::sync::{mpsc, Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use cel::{Context, Program, Value as CelValue};
use cel::common::ast::{
    operators, CallExpr, ComprehensionExpr, EntryExpr, Expr, IdedEntryExpr, IdedExpr, ListExpr,
    LiteralValue, MapEntryExpr, MapExpr,
};

use super::blob_store::BlobRef;
use super::envelope::FlowValue;

/// Hard cap on expression length. Flow configs are human-written; anything
/// longer is either a mistake or hostile input and is rejected before
/// parsing. The cap doubles as the parser-recursion bound for bracketless
/// operator chains (`a.a.a…`, `1+1+1…`): every chain link nests the parse
/// tree one level and consumes at least two characters, debug-build
/// parse/visit frames run tens of KB per level, and the measured overflow
/// cliff sits between 383 and 511 levels on a 16 MB stack - so 512 chars
/// (<= 255 levels) on the 32 MB worker stack keeps ~2x headroom. Raising
/// this limit requires re-running the hostile battery below.
pub const MAX_EXPR_CHARS: usize = 512;

/// Hard cap on parser nesting depth, counted over `(`/`[`/`{` brackets and
/// `?` ternaries. The cel parser recursion is extremely stack-hungry in debug
/// builds (~100 KB+ per nesting level) and its own recursion guard does not
/// cover list/map literals, so deep input aborts the process with a stack
/// overflow instead of erroring. `?` counts because the ternary else-arm is
/// right-recursive (`cond ? a : expr`): a bracketless chain of ternaries
/// re-enters the parser's `expr` rule once per `?`, and tripping the crate's
/// own depth limit on that shape panics on a `u16` underflow in cel 0.13
/// (parser.rs:405, debug builds). Checked before parsing; counting ignores
/// string literals on purpose - a false rejection of brackets or `?` inside
/// strings is acceptable, a missed deep input is a crash.
pub const MAX_EXPR_NESTING: usize = 32;

/// Default wall-clock budget for one parse or evaluation pass. CEL is not
/// Turing-complete, but comprehensions compose polynomially
/// (`items.map(x, items.map(y, …))` over a few-thousand-element list pins a
/// core for minutes), so every pass gets a deadline; flow expressions are
/// small data plumbing and a second is already generous.
pub const DEFAULT_EVAL_TIMEOUT_MS: u64 = 1_000;

/// Compiled-program cache size. On overflow the whole cache is cleared -
/// flows reuse a small, stable set of expressions, so a full clear is a
/// one-off cost and keeps the eviction logic trivial.
const PROGRAM_CACHE_CAP: usize = 256;

/// Stack size for the dedicated parse/evaluate thread. The cel parser burns
/// over 100 KB of stack per bracket-nesting level in debug builds - 64 nested
/// parens overflow even an 8 MB stack, and default 2 MB threads (tokio
/// workers, test threads) die far earlier - so all parser/interpreter
/// recursion runs on a thread with a known-large stack. Sized together with
/// `MAX_EXPR_CHARS` (see there for the operator-chain depth math) with ~2x
/// headroom; the reservation is address space, committed lazily.
const EVAL_STACK_BYTES: usize = 32 * 1024 * 1024;

const MAX_SCRIPT_BYTES: usize = 4096;
const MAX_SCRIPT_AST_NODES: usize = 64;
const MAX_SCRIPT_ADDITIONS: usize = 8;
const MAX_SCRIPT_LITERAL_ITEMS: usize = 16;
const MAX_SCRIPT_CONTEXT_BYTES: usize = 1024 * 1024;

#[cfg(test)]
static SCRIPT_FAILURE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[cfg(test)]
pub(crate) fn inject_script_infrastructure_failure(expression: &str) {
    let slot = SCRIPT_FAILURE.get_or_init(|| Mutex::new(None));
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(expression.to_owned());
}

#[derive(Debug, thiserror::Error)]
#[error("script expression infrastructure failed: {cause}")]
pub struct InfrastructureExprError {
    pub cause: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ScriptExprError {
    #[error(transparent)]
    Expression(#[from] ExprError),
    #[error(transparent)]
    Infrastructure(#[from] InfrastructureExprError),
}

#[derive(Clone, Copy)]
enum EvalPolicy {
    General(Duration),
    ScriptJoined,
}

/// Expression failure carrying the offending expression text and a
/// human-readable cause. The caller prepends the node name when building the
/// node error message ("node name, expression, cause" per §3.12).
#[derive(Debug, Clone, thiserror::Error)]
#[error("expression `{expression}`: {cause}")]
pub struct ExprError {
    pub expression: String,
    pub cause: String,
    pub kind: ExprErrorKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExprErrorKind {
    Configuration,
    Evaluation,
    Infrastructure,
}

impl ExprError {
    fn new(expression: &str, cause: impl Into<String>) -> Self {
        Self::with_kind(expression, cause, ExprErrorKind::Evaluation)
    }

    fn with_kind(expression: &str, cause: impl Into<String>, kind: ExprErrorKind) -> Self {
        // Over-limit hostile input must not be copied verbatim into error
        // messages; valid expressions (<= MAX_EXPR_CHARS) stay untruncated.
        let expression = if expression.chars().count() > MAX_EXPR_CHARS {
            let mut truncated: String = expression.chars().take(MAX_EXPR_CHARS).collect();
            truncated.push('…');
            truncated
        } else {
            expression.to_string()
        };
        Self {
            expression,
            cause: cause.into(),
            kind,
        }
    }
}

/// Read-only view of the data a CEL expression can see. Borrowed from the
/// envelope by the caller; `extras` carry loop/map locals (`iteration`,
/// `item`, `index`) bound as top-level variables. Extras are bound last, so
/// on a name collision the extra wins - callers control extra names.
pub struct ExprScope<'a> {
    pub vars: &'a BTreeMap<String, FlowValue>,
    pub payload: &'a FlowValue,
    pub artifacts: &'a HashMap<String, FlowValue>,
    pub meta: &'a BTreeMap<String, serde_json::Value>,
    pub extras: &'a [(&'a str, serde_json::Value)],
}

/// Evaluates a CEL expression against the scope and returns the result as
/// JSON. `timeout` bounds the wall-clock budget per parse/evaluation pass
/// (`None` = `DEFAULT_EVAL_TIMEOUT_MS`). Hostile input is rejected by the
/// length/nesting caps before parsing and by the deadline during evaluation.
/// Library panics become errors in dev/test builds only - in release
/// (`panic = "abort"`) they would abort the process, which is why the
/// hostile-input tests pin that JSON-representable scopes cannot reach the
/// crate's known panic sites.
///
/// A field of something that has no fields (a text, a missing payload) is an
/// error. The crate itself answers `false`, and a flow would then ask another
/// system about "false" or write it down as somebody's number.
pub fn evaluate(
    expr: &str,
    scope: &ExprScope,
    timeout: Option<Duration>,
) -> Result<serde_json::Value, ExprError> {
    to_json(expr, evaluate_cel(expr, scope, timeout, Fields::Checked)?)
}

/// [`evaluate`] with the `false` of the crate, for processes only: cases that
/// run now may count on it.
pub fn evaluate_lenient(
    expr: &str,
    scope: &ExprScope,
    timeout: Option<Duration>,
) -> Result<serde_json::Value, ExprError> {
    to_json(expr, evaluate_cel(expr, scope, timeout, Fields::Lenient)?)
}

/// [`evaluate`] for the processes that refuse a field that is not there: when
/// the expression asks for one, the error names it, so a person sees which
/// field of the case is missing. The verdict is the one of [`evaluate`]; only
/// its words differ.
pub fn evaluate_naming_missing(
    expr: &str,
    scope: &ExprScope,
    timeout: Option<Duration>,
) -> Result<serde_json::Value, ExprError> {
    let error = match evaluate(expr, scope, timeout) {
        Ok(value) => return Ok(value),
        Err(error) if error.kind == ExprErrorKind::Evaluation => error,
        Err(error) => return Err(error),
    };
    Err(match missing_field(expr, scope) {
        Some(field) => ExprError::new(expr, format!("the field `{field}` is not there")),
        None => error,
    })
}

/// The first path `a.b.c` of the expression, in the order it is read, that
/// leads nowhere in the scope: written the way the author wrote it, up to the
/// field that is missing. A path that starts at a variable of a macro
/// (`rows.map(row, row.n)`) is not followed: its value is known only inside.
fn missing_field(expr: &str, scope: &ExprScope) -> Option<String> {
    let program = compile_checked(expr, None).ok()?;
    first_missing(program.expression(), scope, &mut Vec::new())
}

fn first_missing(node: &IdedExpr, scope: &ExprScope, bound: &mut Vec<String>) -> Option<String> {
    if let Some((root, steps)) = path_of(node) {
        if !steps.is_empty() && !bound.iter().any(|name| name == root) {
            return missing_step(scope, root, &steps);
        }
    }
    match &node.expr {
        Expr::Select(select) => first_missing(&select.operand, scope, bound),
        Expr::Call(call) => call
            .target
            .iter()
            .map(|target| &**target)
            .chain(&call.args)
            .find_map(|part| first_missing(part, scope, bound)),
        Expr::List(list) => list.elements.iter().find_map(|item| first_missing(item, scope, bound)),
        Expr::Map(map) => map.entries.iter().find_map(|entry| match &entry.expr {
            EntryExpr::MapEntry(pair) => first_missing(&pair.key, scope, bound)
                .or_else(|| first_missing(&pair.value, scope, bound)),
            EntryExpr::StructField(_) => None,
        }),
        Expr::Comprehension(each) => {
            let outside = first_missing(&each.iter_range, scope, bound)
                .or_else(|| first_missing(&each.accu_init, scope, bound));
            if outside.is_some() {
                return outside;
            }
            let before = bound.len();
            bound.extend([each.iter_var.clone(), each.accu_var.clone()]);
            bound.extend(each.iter_var2.clone());
            let inside = [&each.loop_cond, &each.loop_step, &each.result]
                .into_iter()
                .find_map(|part| first_missing(part, scope, bound));
            bound.truncate(before);
            inside
        }
        _ => None,
    }
}

/// One step of a path: a field (`.b`, `["b"]`) or a place in a list (`[0]`).
enum Step<'a> {
    Field(&'a str),
    Place(i64),
}

/// `a.b["c"][0]` as the name `a` and its steps; `has(a.b)` asks, so its last
/// field is no step. Anything else than names, fields and literal places
/// (a call, a computed key) is no path.
fn path_of(node: &IdedExpr) -> Option<(&str, Vec<Step<'_>>)> {
    let mut steps = Vec::new();
    let mut at = node;
    loop {
        match &at.expr {
            Expr::Ident(name) => {
                steps.reverse();
                return Some((name.as_str(), steps));
            }
            Expr::Select(select) if !select.test => {
                steps.push(Step::Field(select.field.as_str()));
                at = &select.operand;
            }
            Expr::Call(call) if call.func_name == operators::INDEX && call.target.is_none() => {
                let [operand, key] = call.args.as_slice() else {
                    return None;
                };
                steps.push(match &key.expr {
                    Expr::Literal(LiteralValue::String(field)) => Step::Field(field.inner()),
                    Expr::Literal(LiteralValue::Int(place)) => Step::Place(*place.inner()),
                    _ => return None,
                });
                at = operand;
            }
            _ => return None,
        }
    }
}

/// Follows the steps from a name of the scope; the path up to the first step
/// that finds nothing, or `None` when all of it is there or the name is none
/// of the scope's (an unknown name is no field).
fn missing_step(scope: &ExprScope, root: &str, steps: &[Step<'_>]) -> Option<String> {
    let start = match scope.extras.iter().rev().find(|(name, _)| *name == root) {
        Some((_, value)) => value.clone(),
        None => match root {
            "payload" => flow_value_to_json(scope.payload),
            "vars" => serde_json::Value::Object(
                scope.vars.iter().map(|(k, v)| (k.clone(), flow_value_to_json(v))).collect(),
            ),
            "artifacts" => serde_json::Value::Object(
                scope.artifacts.iter().map(|(k, v)| (k.clone(), flow_value_to_json(v))).collect(),
            ),
            "meta" => serde_json::Value::Object(
                scope.meta.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            ),
            _ => return None,
        },
    };
    let mut written = root.to_string();
    let mut value = &start;
    for step in steps {
        let next = match step {
            Step::Field(field) => {
                let plain = field.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && field.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if plain {
                    written.push('.');
                    written.push_str(field);
                } else {
                    written.push_str(&format!("[{}]", serde_json::Value::from(*field)));
                }
                value.as_object().and_then(|object| object.get(*field))
            }
            Step::Place(place) => {
                written.push_str(&format!("[{place}]"));
                usize::try_from(*place)
                    .ok()
                    .and_then(|place| value.as_array().and_then(|items| items.get(place)))
            }
        };
        match next {
            Some(found) => value = found,
            None => return Some(written),
        }
    }
    None
}

fn to_json(expr: &str, value: CelValue) -> Result<serde_json::Value, ExprError> {
    value
        .json()
        .map_err(|e| ExprError::new(expr, format!("result is not representable as JSON: {e}")))
}

/// Strict boolean evaluation for `condition.expression` / `loop.until`:
/// any non-bool result is an error - no silent truthiness coercion.
pub fn evaluate_bool(
    expr: &str,
    scope: &ExprScope,
    timeout: Option<Duration>,
) -> Result<bool, ExprError> {
    match evaluate_cel(expr, scope, timeout, Fields::Checked)? {
        CelValue::Bool(b) => Ok(b),
        other => Err(ExprError::new(
            expr,
            format!("expected bool, got {}", other.type_of()),
        )),
    }
}

/// JSON projection of a `FlowValue` for the CEL scope. Blob variants
/// (Audio/Image/Video/Other) expose only a small descriptor
/// `{kind, mime, size_bytes}` - never bytes; `kind` uses the same snake_case
/// tags as the FlowValue serde representation.
pub fn flow_value_to_json(value: &FlowValue) -> serde_json::Value {
    match value {
        FlowValue::Empty => serde_json::Value::Null,
        FlowValue::Text(t) => serde_json::Value::String(t.clone()),
        FlowValue::Json(j) => j.clone(),
        FlowValue::Embedding(values) => serde_json::Value::Array(
            values
                .iter()
                .map(|f| {
                    // NaN/inf are not representable in JSON - map to null
                    // instead of failing the whole scope binding.
                    serde_json::Number::from_f64(f64::from(*f))
                        .map(serde_json::Value::Number)
                        .unwrap_or(serde_json::Value::Null)
                })
                .collect(),
        ),
        FlowValue::Audio { blob_ref, mime, .. } => blob_descriptor("audio", mime, blob_ref),
        FlowValue::Image { blob_ref, mime, .. } => blob_descriptor("image", mime, blob_ref),
        FlowValue::Video { blob_ref, mime, .. } => blob_descriptor("video", mime, blob_ref),
        FlowValue::Other { blob_ref, mime, .. } => blob_descriptor("other", mime, blob_ref),
    }
}

fn blob_descriptor(kind: &str, mime: &str, blob_ref: &BlobRef) -> serde_json::Value {
    serde_json::json!({
        "kind": kind,
        "mime": mime,
        "size_bytes": blob_ref.size_bytes,
    })
}

/// Length/nesting guards plus a parse-only compile pass (cached - see
/// `compiled`'s doc), shared by `evaluate_cel` (which goes on to execute the
/// program against a scope) and `validate_syntax` (which does not have one).
fn compile_checked(expr: &str, timeout: Option<Duration>) -> Result<Arc<Program>, ExprError> {
    compile_with_policy(
        expr,
        EvalPolicy::General(timeout.unwrap_or(Duration::from_millis(DEFAULT_EVAL_TIMEOUT_MS))),
    )
    .map_err(|error| match error {
        ScriptExprError::Expression(error) => error,
        ScriptExprError::Infrastructure(error) => ExprError::with_kind(expr, error.cause, ExprErrorKind::Infrastructure),
    })
}

fn compile_with_policy(expr: &str, policy: EvalPolicy) -> Result<Arc<Program>, ScriptExprError> {
    if expr.trim().is_empty() {
        return Err(ExprError::with_kind(expr, "expression is empty", ExprErrorKind::Configuration).into());
    }
    if expr.chars().count() > MAX_EXPR_CHARS {
        return Err(ExprError::with_kind(
            expr,
            format!("expression exceeds the {MAX_EXPR_CHARS}-character limit"),
            ExprErrorKind::Configuration,
        ).into());
    }
    if nesting_depth(expr) > MAX_EXPR_NESTING {
        return Err(ExprError::with_kind(
            expr,
            format!(
                "expression exceeds the nesting depth limit of {MAX_EXPR_NESTING} \
                 (`?` ternaries count toward this limit, and so do brackets and `?` \
                 inside string literals)"
            ),
            ExprErrorKind::Configuration,
        ).into());
    }
    if matches!(policy, EvalPolicy::ScriptJoined) && expr.len() > MAX_SCRIPT_BYTES {
        return Err(ExprError::with_kind(expr, format!("expression exceeds the {MAX_SCRIPT_BYTES}-byte Script limit"), ExprErrorKind::Configuration).into());
    }
    let program = compiled(expr, policy)?;
    if matches!(policy, EvalPolicy::ScriptJoined) {
        validate_script_ast(expr, program.expression())?;
    }
    Ok(program)
}

/// Validates the bounded CEL subset used by BPMN ScriptTask before any
/// general deadline-based expression validation can dispatch a worker.
pub fn validate_script_profile(expression: &str) -> Result<(), ExprError> {
    compile_with_policy(expression, EvalPolicy::ScriptJoined)
        .map(|_| ())
        .map_err(|error| match error {
            ScriptExprError::Expression(error) => error,
        ScriptExprError::Infrastructure(error) => ExprError::with_kind(expression, error.to_string(), ExprErrorKind::Infrastructure),
        })
}

/// Evaluates a ScriptTask body or mapping on the joined bounded worker.
pub fn evaluate_script(expression: &str, scope: &ExprScope) -> Result<serde_json::Value, ScriptExprError> {
    #[cfg(test)]
    {
        if let Some(slot) = SCRIPT_FAILURE.get() {
            let mut pending = slot.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.as_deref() == Some(expression) {
                pending.take();
                return Err(InfrastructureExprError {
                    cause: "injected joined worker failure".into(),
                }.into());
            }
        }
    }
    let program = compile_with_policy(expression, EvalPolicy::ScriptJoined)?;
    let context = serde_json::json!({
        "vars": scope.vars.iter().map(|(key, value)| (key.clone(), flow_value_to_json(value))).collect::<BTreeMap<_, _>>(),
        "payload": flow_value_to_json(scope.payload),
        "artifacts": scope.artifacts.iter().map(|(key, value)| (key.clone(), flow_value_to_json(value))).collect::<BTreeMap<_, _>>(),
        "meta": scope.meta,
        "outputs": scope.extras.iter().find(|(key, _)| *key == "outputs")
            .map(|(_, value)| value.clone()).unwrap_or(serde_json::Value::Null),
        "extra": scope.extras.iter().filter(|(key, _)| *key != "outputs")
            .map(|(key, value)| ((*key).to_string(), value.clone())).collect::<BTreeMap<_, _>>(),
    });
    let context_bytes = serde_json::to_vec(&context)
        .map_err(|error| ExprError::new(expression, format!("cannot serialize Script context: {error}")))?;
    if context_bytes.len() > MAX_SCRIPT_CONTEXT_BYTES {
        return Err(ExprError::new(expression, "Script context exceeds the 1 MiB limit").into());
    }
    let bindings = referenced_bindings(&program, scope);
    let outcome = run_on_eval_stack(
        {
            let program = Arc::clone(&program);
            move || {
                let mut context = Context::default();
                for (name, value) in bindings {
                    context.add_variable_from_value(name, value);
                }
                program.execute(&context).map_err(|error| format!("evaluation failed: {error}"))
            }
        },
        EvalPolicy::ScriptJoined,
    )?;
    let value = outcome.map_err(|cause| ExprError::new(expression, cause))?;
    value.json().map_err(|error| ExprError::new(expression, format!("result is not representable as JSON: {error}"))).map_err(Into::into)
}

/// Validates that `expr` is syntactically well-formed CEL - the same
/// length/nesting guards and parse pass `evaluate`/`evaluate_bool` run,
/// without executing the program against any scope. For a caller that
/// accepts a CEL expression at CONFIG time, before any record/scope exists
/// to evaluate it against (e.g. a bus topic's `idempotency_key`,
/// `C9`/`idempotency-key-cel`), so a malformed expression is rejected at
/// bind time rather than failing every publish later. Does NOT catch
/// errors that only show up at evaluation time against a real scope
/// (an undeclared-variable reference, a type mismatch) - CEL is
/// dynamically typed, so those are unavoidably runtime-only.
pub fn validate_syntax(expr: &str, timeout: Option<Duration>) -> Result<(), ExprError> {
    compile_checked(expr, timeout).map(|_| ())
}

/// Reports whether a parsed expression references a top-level CEL variable.
///
/// Configuration validation must inspect the parsed program rather than the
/// source text: a name can occur inside a string literal, a field selector,
/// or an escaped identifier without being a binding. The same cached compile
/// path used by evaluation keeps this check aligned with runtime semantics.
pub fn references_variable(expr: &str, variable: &str) -> Result<bool, ExprError> {
    Ok(compile_checked(expr, None)?.references().has_variable(variable))
}

/// The first top-level name `expr` reads that is not in `known`, so evaluating
/// it would fail on an undeclared reference. Names a comprehension binds itself
/// (`payload.items.exists(x, x > 1)`) also show up as references and are
/// recognised by standing first in a macro call.
pub fn unknown_name(expr: &str, known: &[&str]) -> Result<Option<String>, ExprError> {
    let program = compile_checked(expr, None)?;
    let references = program.references();
    let bound = |name: &str| {
        expr.match_indices(name).any(|(at, _)| {
            let before = expr[..at].trim_end().strip_suffix('(');
            let after = expr[at + name.len()..].trim_start();
            after.starts_with(',')
                && before.is_some_and(|before| {
                    ["all", "exists", "exists_one", "filter", "map"]
                        .iter()
                        .any(|call| before.trim_end().ends_with(&format!(".{call}")))
                })
        })
    };
    let mut unknown: Vec<&str> = references
        .variables()
        .into_iter()
        .filter(|name| !name.starts_with('@') && !known.contains(name) && !bound(name))
        .collect();
    unknown.sort_unstable();
    Ok(unknown.first().map(|name| name.to_string()))
}

/// What `a.b` is when `a` has no fields: `false` or an error.
#[derive(Clone, Copy)]
enum Fields {
    Lenient,
    Checked,
}

/// The same expression with every `a.b` written as `a["b"]`, which refuses an
/// `a` without fields. `has(a.b)` stays: it asks whether there is one.
fn with_checked_fields(node: &IdedExpr) -> IdedExpr {
    let all = |nodes: &[IdedExpr]| nodes.iter().map(with_checked_fields).collect();
    let expr = match &node.expr {
        Expr::Select(select) if !select.test => Expr::Call(CallExpr {
            func_name: operators::INDEX.into(),
            target: None,
            args: vec![
                with_checked_fields(&select.operand),
                IdedExpr {
                    id: node.id,
                    expr: Expr::Literal(LiteralValue::String(select.field.as_str().into())),
                },
            ],
        }),
        Expr::Call(call) => Expr::Call(CallExpr {
            func_name: call.func_name.clone(),
            target: call.target.as_deref().map(|target| Box::new(with_checked_fields(target))),
            args: all(&call.args),
        }),
        Expr::List(list) => Expr::List(ListExpr {
            elements: all(&list.elements),
            optional_indices: list.optional_indices.clone(),
        }),
        Expr::Map(map) => Expr::Map(MapExpr {
            entries: map
                .entries
                .iter()
                .map(|entry| IdedEntryExpr {
                    id: entry.id,
                    expr: match &entry.expr {
                        EntryExpr::MapEntry(pair) => EntryExpr::MapEntry(MapEntryExpr {
                            key: with_checked_fields(&pair.key),
                            value: with_checked_fields(&pair.value),
                            optional: pair.optional,
                        }),
                        other => other.clone(),
                    },
                })
                .collect(),
        }),
        Expr::Comprehension(each) => Expr::Comprehension(Box::new(ComprehensionExpr {
            iter_range: with_checked_fields(&each.iter_range),
            iter_var: each.iter_var.clone(),
            iter_var2: each.iter_var2.clone(),
            accu_var: each.accu_var.clone(),
            accu_init: with_checked_fields(&each.accu_init),
            loop_cond: with_checked_fields(&each.loop_cond),
            loop_step: with_checked_fields(&each.loop_step),
            result: with_checked_fields(&each.result),
        })),
        other => other.clone(),
    };
    IdedExpr { id: node.id, expr }
}

fn evaluate_cel(
    expr: &str,
    scope: &ExprScope,
    timeout: Option<Duration>,
    fields: Fields,
) -> Result<CelValue, ExprError> {
    let timeout = timeout.unwrap_or(Duration::from_millis(DEFAULT_EVAL_TIMEOUT_MS));
    let program = compile_checked(expr, Some(timeout))?;
    let bindings = referenced_bindings(&program, scope);
    // Execution runs on the big-stack worker under the wall-clock budget:
    // interpreter recursion follows AST depth, and the crate has internal
    // `unwrap()`s (e.g. Value -> Val conversion in Context) that are
    // unreachable for pure-data scopes - pinned by the hostile-input tests,
    // because in release (`panic = "abort"`) a reachable panic would abort
    // the whole process, not surface as a node error.
    let outcome = run_on_eval_stack(
        {
            let program = Arc::clone(&program);
            move || {
                let mut ctx = Context::default();
                for (name, value) in bindings {
                    ctx.add_variable_from_value(name, value);
                }
                let outcome = match fields {
                    Fields::Lenient => program.execute(&ctx),
                    Fields::Checked => {
                        CelValue::resolve(&with_checked_fields(program.expression()), &ctx)
                    }
                };
                outcome.map_err(|e| format!("evaluation failed: {e}"))
            }
        },
        EvalPolicy::General(timeout),
    );
    match outcome {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(cause)) => Err(ExprError::new(expr, cause)),
        Err(cause) => Err(ExprError::with_kind(expr, cause.cause, ExprErrorKind::Infrastructure)),
    }
}

/// Runs `f` on a freshly spawned thread with `EVAL_STACK_BYTES` of stack and
/// a wall-clock deadline. The worker owns everything it touches, so the
/// caller never blocks on it past the budget. The per-call spawn cost
/// (~tens of µs) is negligible next to flow node work, and the program cache
/// keeps recompilation off the hot path.
///
/// `catch_unwind` is dev/test-only belt-and-braces (see the module header):
/// release builds abort on panic before it could run, so hostile-input tests
/// pin panic-freedom instead of relying on this translation.
fn run_on_eval_stack<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
    policy: EvalPolicy,
) -> Result<T, InfrastructureExprError> {
    let (tx, rx) = mpsc::sync_channel(1);
    let handle = std::thread::Builder::new()
        .name("cel-eval".into())
        .stack_size(EVAL_STACK_BYTES)
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
                .map_err(|panic| format!("internal evaluator panic: {}", panic_message(&*panic)));
            let _ = tx.send(outcome);
        })
        .map_err(|e| InfrastructureExprError { cause: format!("cannot spawn evaluation thread: {e}") })?;
    let received = match policy {
        EvalPolicy::General(timeout) => rx.recv_timeout(timeout).map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => format!("evaluation deadline exceeded ({} ms)", timeout.as_millis()),
            mpsc::RecvTimeoutError::Disconnected => "evaluation thread terminated without a result".into(),
        }),
        EvalPolicy::ScriptJoined => rx.recv().map_err(|_| "evaluation thread terminated without a result".to_string()),
    };
    match received {
        Ok(outcome) => {
            handle.join().map_err(|panic| InfrastructureExprError { cause: format!("evaluation thread failed: {}", panic_message(&*panic)) })?;
            outcome.map_err(|cause| InfrastructureExprError { cause })
        }
        Err(cause) if matches!(policy, EvalPolicy::General(_)) && cause.starts_with("evaluation deadline") => {
            // Deliberate leak: detach the runaway worker instead of joining.
            // The thread (and the bindings moved into it) dies on its own
            // when the polynomial evaluation finally finishes; the caller
            // must return now, not block behind it.
            drop(handle);
            Err(InfrastructureExprError { cause })
        }
        Err(cause) => {
            let _ = handle.join();
            Err(InfrastructureExprError { cause })
        }
    }
}

/// Maximum running depth of `(`/`[`/`{` brackets, with closers clamped at
/// zero. `?` also opens a level and nothing closes it: the ternary else-arm
/// nests to the right without any bracket, so only the total `?` count bounds
/// the parser recursion of a chain (see `MAX_EXPR_NESTING`). Deliberately
/// string-literal-agnostic.
fn nesting_depth(expr: &str) -> usize {
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    for c in expr.chars() {
        match c {
            '(' | '[' | '{' | '?' => {
                depth += 1;
                max_depth = max_depth.max(depth);
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max_depth
}

fn validate_script_ast(expression: &str, root: &IdedExpr) -> Result<(), ExprError> {
    fn walk(node: &IdedExpr, nodes: &mut usize, additions: &mut usize) -> Result<(), &'static str> {
        *nodes += 1;
        if *nodes > MAX_SCRIPT_AST_NODES {
            return Err("Script expression exceeds 64 AST nodes");
        }
        match &node.expr {
            Expr::Unspecified | Expr::Comprehension(_) | Expr::Struct(_) => {
                Err("Script expression uses an unsupported CEL construct")
            }
            Expr::Ident(_) | Expr::Literal(_) => Ok(()),
            Expr::Select(select) => walk(&select.operand, nodes, additions),
            Expr::List(list) => {
                if list.elements.len() > MAX_SCRIPT_LITERAL_ITEMS {
                    return Err("Script list literal exceeds 16 entries");
                }
                for item in &list.elements {
                    walk(item, nodes, additions)?;
                }
                Ok(())
            }
            Expr::Map(map) => {
                if map.entries.len() > MAX_SCRIPT_LITERAL_ITEMS {
                    return Err("Script map literal exceeds 16 entries");
                }
                for entry in &map.entries {
                    let EntryExpr::MapEntry(entry) = &entry.expr else {
                        return Err("Script struct literal is unsupported");
                    };
                    walk(&entry.key, nodes, additions)?;
                    walk(&entry.value, nodes, additions)?;
                }
                Ok(())
            }
            Expr::Call(call) => {
                let allowed_operator = matches!(
                    call.func_name.as_str(),
                    operators::CONDITIONAL | operators::LOGICAL_AND | operators::LOGICAL_OR
                        | operators::LOGICAL_NOT | operators::SUBSTRACT | operators::ADD
                        | operators::MULTIPLY | operators::DIVIDE | operators::MODULO
                        | operators::EQUALS | operators::NOT_EQUALS | operators::GREATER_EQUALS
                        | operators::LESS_EQUALS | operators::GREATER | operators::LESS
                        | operators::NEGATE | operators::INDEX | operators::OPT_INDEX
                        | operators::OPT_SELECT | operators::IN
                );
                if !allowed_operator && call.func_name != "size" {
                    return Err("Script expression calls an unsupported function");
                }
                if call.func_name == operators::ADD {
                    *additions += 1;
                    if *additions > MAX_SCRIPT_ADDITIONS {
                        return Err("Script expression exceeds 8 additions");
                    }
                }
                if let Some(target) = &call.target {
                    walk(target, nodes, additions)?;
                }
                for arg in &call.args {
                    walk(arg, nodes, additions)?;
                }
                Ok(())
            }
        }
    }
    walk(root, &mut 0, &mut 0).map_err(|cause| {
        ExprError::with_kind(expression, cause, ExprErrorKind::Configuration)
    })
}

/// Converts only the scope variables the compiled program actually references
/// into owned CEL values. Binding everything would deep-clone the entire
/// scope on every evaluation; `Program::references()` lets a `loop.until`
/// like `vars.harness_done == true` skip a multi-megabyte payload entirely.
/// Over-collection is harmless (comprehension loop variables also show up as
/// references); ownership is what the evaluation worker thread moves in.
/// Extras stay bound last so they shadow base names on collision.
fn referenced_bindings(program: &Program, scope: &ExprScope) -> Vec<(String, CelValue)> {
    let refs = program.references();
    let mut bindings: Vec<(String, CelValue)> = Vec::new();
    if refs.has_variable("vars") {
        let vars: HashMap<String, CelValue> = scope
            .vars
            .iter()
            .map(|(k, v)| (k.clone(), json_to_cel(&flow_value_to_json(v))))
            .collect();
        bindings.push(("vars".into(), CelValue::Map(vars.into())));
    }
    if refs.has_variable("payload") {
        bindings.push((
            "payload".into(),
            json_to_cel(&flow_value_to_json(scope.payload)),
        ));
    }
    if refs.has_variable("artifacts") {
        let artifacts: HashMap<String, CelValue> = scope
            .artifacts
            .iter()
            .map(|(k, v)| (k.clone(), json_to_cel(&flow_value_to_json(v))))
            .collect();
        bindings.push(("artifacts".into(), CelValue::Map(artifacts.into())));
    }
    if refs.has_variable("meta") {
        let meta: HashMap<String, CelValue> = scope
            .meta
            .iter()
            .map(|(k, v)| (k.clone(), json_to_cel(v)))
            .collect();
        bindings.push(("meta".into(), CelValue::Map(meta.into())));
    }
    for (name, value) in scope.extras {
        if refs.has_variable(name) {
            bindings.push(((*name).to_string(), json_to_cel(value)));
        }
    }
    bindings
}

/// JSON -> CEL conversion. Hand-rolled instead of `cel::to_value` because the
/// serde path maps every non-negative integer to `UInt`, and cel-rust has no
/// Int/UInt cross-type overloads - `vars.attempt == 1` would silently compare
/// `UInt(1) == Int(1)` and yield false. Integers that fit i64 become `Int`
/// (the type of CEL integer literals); only values above i64::MAX stay UInt.
fn json_to_cel(value: &serde_json::Value) -> CelValue {
    match value {
        serde_json::Value::Null => CelValue::Null,
        serde_json::Value::Bool(b) => CelValue::Bool(*b),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                CelValue::Int(i)
            } else if let Some(u) = n.as_u64() {
                CelValue::UInt(u)
            } else {
                // serde_json numbers are i64, u64 or f64 - this branch is the
                // f64 case, where as_f64 is always Some.
                CelValue::Float(n.as_f64().unwrap_or_default())
            }
        }
        serde_json::Value::String(s) => CelValue::String(Arc::new(s.clone())),
        serde_json::Value::Array(items) => {
            CelValue::List(Arc::new(items.iter().map(json_to_cel).collect()))
        }
        serde_json::Value::Object(map) => {
            let entries: HashMap<String, CelValue> = map
                .iter()
                .map(|(k, v)| (k.clone(), json_to_cel(v)))
                .collect();
            CelValue::Map(entries.into())
        }
    }
}

/// Returns the compiled program for `expr`, compiling and caching on miss.
/// Compilation goes through a full ANTLR-style recursive parser - non-trivial
/// for expressions re-evaluated per loop/map iteration, hence the cache.
/// Failures are not cached: hostile unique expressions would only thrash the
/// (cheaply failing) parser, while poisoning the cache with garbage keys.
fn compiled(expr: &str, policy: EvalPolicy) -> Result<Arc<Program>, ScriptExprError> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Program>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(program) = lock_cache(cache).get(expr) {
        return Ok(Arc::clone(program));
    }
    let source = expr.to_string();
    let compile_outcome = run_on_eval_stack(move || Program::compile(&source), policy)?;
    let program = match compile_outcome {
        Ok(program) => Arc::new(program),
        Err(e) => return Err(ExprError::with_kind(expr, format!("parse error: {e}"), ExprErrorKind::Configuration).into()),
    };
    let mut guard = lock_cache(cache);
    if guard.len() >= PROGRAM_CACHE_CAP {
        guard.clear();
    }
    guard.insert(expr.to_string(), Arc::clone(&program));
    Ok(program)
}

fn lock_cache(
    cache: &Mutex<HashMap<String, Arc<Program>>>,
) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Program>>> {
    // The lock only guards plain HashMap ops, so a poisoned state (panic on
    // another thread mid-insert) leaves the map structurally valid - recover
    // instead of propagating the poison panic.
    cache.lock().unwrap_or_else(PoisonError::into_inner)
}

fn panic_message(panic: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    /// Owns scope data so tests can build an `ExprScope` of borrows.
    struct Fixture {
        vars: BTreeMap<String, FlowValue>,
        payload: FlowValue,
        artifacts: HashMap<String, FlowValue>,
        meta: BTreeMap<String, serde_json::Value>,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                vars: BTreeMap::new(),
                payload: FlowValue::Empty,
                artifacts: HashMap::new(),
                meta: BTreeMap::new(),
            }
        }

        fn scope<'a>(&'a self, extras: &'a [(&'a str, serde_json::Value)]) -> ExprScope<'a> {
            ExprScope {
                vars: &self.vars,
                payload: &self.payload,
                artifacts: &self.artifacts,
                meta: &self.meta,
                extras,
            }
        }
    }

    fn eval(expr: &str) -> Result<serde_json::Value, ExprError> {
        let fx = Fixture::new();
        evaluate(expr, &fx.scope(&[]), None)
    }

    // --- literals / arithmetic / comparisons ---

    // --- vars (incl. nested json) ---

    // --- payload ---

    #[test]
    fn a_field_of_something_without_fields_is_an_error() {
        let mut fx = Fixture::new();
        fx.payload = FlowValue::Text("7".into());
        let list = json!({ "id": "8", "rows": [{ "n": 1 }, { "n": 2 }] });
        fx.vars.insert("t".into(), FlowValue::Json(list));
        let scope = fx.scope(&[]);
        for expr in [
            "payload.id",
            "payload.id == '' ? 'none' : 'known'",
            "vars.t.id.x",
            "vars.t.rows.map(row, row.n.x)",
            "{'id': payload.id}",
            "[payload.id]",
        ] {
            assert!(evaluate(expr, &scope, None).is_err(), "{expr}");
            assert!(evaluate_lenient(expr, &scope, None).is_ok(), "{expr}");
        }
        for expr in [
            "payload",
            "vars.t.id + payload",
            "vars.t.rows.map(row, row.n)",
            "vars.t.rows.filter(row, row.n > 1)[0].n",
            "{'id': vars.t.id, 'n': [vars.t.rows[1].n]}",
            "has(payload.id) ? payload.id : payload",
            "has(vars.t.id) && vars.t.id == '8'",
        ] {
            let lenient = evaluate_lenient(expr, &scope, None);
            assert_eq!(evaluate(expr, &scope, None).unwrap(), lenient.unwrap(), "{expr}");
        }
        assert!(evaluate_bool("payload.urgent", &scope, None).is_err());
        assert!(!evaluate_bool("has(payload.urgent)", &scope, None).unwrap());
    }

    #[test]
    fn the_field_that_is_not_there_is_named_the_way_it_was_written() {
        let mut fx = Fixture::new();
        let case = json!({ "zgloszenie": null, "osoba": { "pesel": "85010112345" },
            "wyniki": [{ "kod-badania": "A1" }] });
        for (name, value) in case.as_object().unwrap() {
            fx.vars.insert(name.clone(), FlowValue::Json(value.clone()));
        }
        let repeat = [("repeat", json!({ "item": "tekst" }))];
        let scope = fx.scope(&repeat);
        for (expr, field) in [
            ("vars.zgloszenie.pesel", "vars.zgloszenie.pesel"),
            ("{'kto': vars.osoba.pesel, 'gdzie': vars.osoba.adres.miasto}", "vars.osoba.adres"),
            ("vars.wyniki[0]['kod-badania'] + vars.wyniki[1]['kod-badania']", "vars.wyniki[1]"),
            ("vars.wyniki[0].kod", "vars.wyniki[0].kod"),
            ("repeat.item.numer", "repeat.item.numer"),
        ] {
            let error = evaluate_naming_missing(expr, &scope, None).unwrap_err();
            assert_eq!(error.cause, format!("the field `{field}` is not there"), "{expr}");
            assert_eq!(error.expression, expr);
        }
        // What evaluates keeps its value, and an error that is no missing field keeps its words.
        for expr in [
            "vars.osoba.pesel",
            "has(vars.osoba.adres) ? vars.osoba.adres : 'brak'",
            "has(vars.zgloszenie.pesel)",
        ] {
            assert_eq!(
                evaluate_naming_missing(expr, &scope, None).unwrap(),
                evaluate(expr, &scope, None).unwrap()
            );
        }
        // `has()` asks whether a field is there: of `zgloszenie: null` it answers no, it names
        // no missing field.
        assert_eq!(
            evaluate_naming_missing("has(vars.zgloszenie.pesel)", &scope, None).unwrap(),
            json!(false)
        );
        let typed = evaluate_naming_missing("vars.osoba.pesel + 1", &scope, None).unwrap_err();
        assert_eq!(typed.cause, evaluate("vars.osoba.pesel + 1", &scope, None).unwrap_err().cause);
        let inside = "vars.wyniki.map(w, w.kod.x)";
        assert_eq!(
            evaluate_naming_missing(inside, &scope, None).unwrap_err().cause,
            evaluate(inside, &scope, None).unwrap_err().cause
        );
    }

    // --- artifacts / meta ---

    // --- extras (loop/map locals) ---

    // --- errors, not panics ---

    // --- evaluate_bool strictness ---

    // --- limits ---

    #[test]
    fn length_cap_enforced_at_boundary() {
        // Exactly at the cap: padding + "1 + 1" = MAX_EXPR_CHARS chars, valid.
        let at_cap = format!("{}1 + 1", " ".repeat(MAX_EXPR_CHARS - 5));
        assert_eq!(at_cap.chars().count(), MAX_EXPR_CHARS);
        assert_eq!(eval(&at_cap).unwrap(), json!(2));

        let over_cap = format!("{}1 + 1", " ".repeat(MAX_EXPR_CHARS - 4));
        let err = eval(&over_cap).unwrap_err();
        assert!(err.cause.contains("character limit"), "{}", err.cause);
    }

    // --- evaluation budget ---

    #[test]
    fn evaluation_deadline_bounds_runaway_comprehensions() {
        let mut fx = Fixture::new();
        let items: Vec<u64> = (0..2_000).collect();
        fx.payload = FlowValue::Json(json!({ "items": items }));
        let scope = fx.scope(&[]);
        // Three nested `.all` comprehensions = 8e9 interpreter steps with no
        // result-list allocation, so the detached runaway worker burns CPU
        // but not memory for the remainder of the test run.
        let expr = "payload.items.all(x, payload.items.all(y, \
                    payload.items.all(z, x + y + z >= 0)))";
        let budget = Duration::from_millis(100);
        let start = Instant::now();
        let err = evaluate(expr, &scope, Some(budget)).unwrap_err();
        let elapsed = start.elapsed();
        assert!(
            err.cause.contains("evaluation deadline exceeded"),
            "{}",
            err.cause
        );
        assert!(
            elapsed < budget * 2,
            "took {elapsed:?} for budget {budget:?}"
        );
    }

    // --- hostile inputs: errors, never panics or hangs ---

    #[test]
    fn deeply_nested_brackets_hit_nesting_cap() {
        // List/map literal recursion in the cel parser is unguarded (it would
        // stack-overflow instead of erroring on deep input), so the pre-parse
        // nesting cap must reject all bracket kinds before the parser runs.
        // Depth 60 exceeds the nesting cap while every shape stays under the
        // length cap, so this pins which guard fires.
        for (open, close) in [("(", ")"), ("[", "]"), ("{\"a\": ", "}")] {
            let depth = 60;
            let expr = format!("{}1{}", open.repeat(depth), close.repeat(depth));
            assert!(expr.chars().count() <= MAX_EXPR_CHARS);
            let err = eval(&expr).unwrap_err();
            assert!(err.cause.contains("nesting depth"), "{}", err.cause);
        }
    }

    #[test]
    fn bracketless_deep_recursion_is_contained() {
        // These shapes carry no brackets, so they probe the parser directly
        // at full MAX_EXPR_CHARS on the 16 MB worker stack. The pinned
        // outcomes matter less than the absence of an abort - any abort here
        // means the pre-parse guard must grow to cover the offending shape.
        //
        // Right-recursive ternary chain: each `?` re-enters the parser's
        // `expr` rule, and the crate's own depth limit panics on a u16
        // underflow while rejecting that shape (cel 0.13 parser.rs:405) -
        // the `?`-aware nesting cap must fire first.
        let unit = "true ? 1 : ";
        let ternary = format!("{}0", unit.repeat((MAX_EXPR_CHARS - 1) / unit.len()));
        assert!(ternary.chars().count() <= MAX_EXPR_CHARS);
        let err = eval(&ternary).unwrap_err();
        assert!(err.cause.contains("nesting depth"), "{}", err.cause);
        // A chain at the cap must stay usable - the cap rejects pathology,
        // not real ternaries.
        let sane = format!("{}0", unit.repeat(MAX_EXPR_NESTING));
        assert_eq!(eval(&sane).unwrap(), json!(1));

        // Unary-operator repetition is consumed by grammar loops (`('!')+`),
        // not recursion. cel 0.13 collapses ANY repetition count to a single
        // application (its even-count fold discards the result - a broken
        // port of cel-go), so N `!` negate once and N `-` negate once;
        // pinned, like the size() deviation, so an upstream fix is noticed.
        let bangs = format!("{}true", "!".repeat(MAX_EXPR_CHARS - 4));
        assert_eq!(eval(&bangs).unwrap(), json!(false));
        let negs = format!("{}1", "-".repeat(MAX_EXPR_CHARS - 1));
        assert_eq!(eval(&negs).unwrap(), json!(-1));

        // Operator chains nest the parse tree one level per link, which is
        // what bounds MAX_EXPR_CHARS: the measured overflow cliff is between
        // 383 and 511 levels on a 16 MB stack (see the constant). Both chain
        // shapes at full length must stay parseable on the worker stack.
        let members = format!("a{}", ".a".repeat((MAX_EXPR_CHARS - 1) / 2));
        assert!(members.chars().count() <= MAX_EXPR_CHARS);
        // `a` is undeclared, so evaluation errors - after a safe parse.
        assert!(eval(&members).is_err());
        let adds = format!("1{}", "+1".repeat((MAX_EXPR_CHARS - 1) / 2));
        assert!(adds.chars().count() <= MAX_EXPR_CHARS);
        assert_eq!(eval(&adds).unwrap(), json!(1 + (MAX_EXPR_CHARS - 1) / 2));
    }

    #[test]
    fn hostile_garbage_inputs_are_errors() {
        for garbage in [
            "}{",
            "((((",
            "....",
            "a.b.c(",
            "\\u0000",
            "0x",
            "1e999999999999",
            "'unterminated",
            "f(((((((((((((((((((((((((((((((((((((((((",
        ] {
            assert!(eval(garbage).is_err(), "expected error for: {garbage}");
        }
    }

    #[test]
    fn integer_overflow_is_error_not_panic() {
        assert!(eval("9223372036854775807 + 1").is_err());
        assert!(eval("9223372036854775807 * 2").is_err());
    }

    // --- cache behavior ---

    // --- validate_syntax (idempotency-key-cel) ---

    #[test]
    fn script_profile_admits_json_results_and_rejects_unbounded_ast_constructs() {
        let fixture = Fixture::new();
        let scope = fixture.scope(&[("outputs", json!(null))]);
        assert_eq!(evaluate_script("{\"items\":[1,2],\"n\":size([1,2])}", &scope).unwrap(),
            json!({"items":[1,2],"n":2}));
        for expression in [
            "[1,2].map(x,x+1)", "[1,2].filter(x,x>0)",
            "matches(\"a\",\"a\")", "int(1)",
            "1+1+1+1+1+1+1+1+1+1",
        ] {
            assert!(validate_script_profile(expression).is_err(), "{expression}");
        }
        let literal = format!("[{}]", vec!["1"; 17].join(","));
        assert!(validate_script_profile(&literal).is_err());
        assert!(validate_script_profile(&"1+".repeat(33)).is_err());
    }

}
