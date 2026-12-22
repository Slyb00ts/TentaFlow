// =============================================================================
// File: protocol/ui/walk.rs - typed walk over a component tree (§10.9)
// Purpose: one traversal, driven by the schema registry (`ALL_COMPONENTS`,
// `ALL_INLINE_STRUCTS`, `ALL_WIRE_UNIONS`, `ALL_WIRE_ENUMS`), that every consumer of a
// component tree shares instead of guessing where handlers hide: event
// handlers, `Inline<Handler>` / `Inline<LocalAction>` fields (e.g.
// `SidebarItem.local_action`, `BreadcrumbItem.local_action`), state paths,
// BindRefs (collection references included), i18n keys, template /
// collection references and component declared actions (`*action_id` fields).
// `walk_shell` visits a whole PanelShell - layout, static slots, templates,
// shortcuts and palette - in one pass. On top of it, `validate_tree` and
// `validate_shell` hold the structural rules Core enforces before it forwards
// a tree: limits, unique sibling ids, handler and path rules, `__item` only
// inside templates, references that resolve.
// Example:
//   let report = validate_tree(&layout, TreeScope::Panel)?;
//   for id in report.backend_actions.keys() { /* allow the action */ }
// =============================================================================

use std::collections::{BTreeMap, BTreeSet};

use super::a11y::EventKind;
use super::actions::menus::MenuButton;
use super::bind::{roots, BindRef, BindSpec, StatePath};
use super::collection::PANEL_MAX_COLLECTIONS;
use super::component::Component;
use super::data::tables::List;
use super::handler::{ActionLane, FailurePolicy, Handler, HandlerPathError, LocalAction};
use super::limits::{Measure, FIELD_LIMITS};
use super::palette::PaletteDecl;
use super::panel::{PanelShell, PANEL_MAX_TEMPLATES};
use super::schema::{
    FieldMeta, ALL_COMPONENTS, ALL_INLINE_STRUCTS, ALL_WIRE_ENUMS, ALL_WIRE_UNIONS,
};
use super::shortcut::{ChordError, PANEL_MAX_SHORTCUTS};
use super::specialized::text_io::{DocHistory, RichEditor};
use super::typed_field::decode_from_value;
use super::validation::StateCondition;
use crate::protocol::value::Value;

/// Deepest component nesting a walk accepts (§9 `max_component_depth`).
pub const WALK_MAX_DEPTH: usize = 64;
/// Components one walk accepts (§9 `max_components_per_fragment`).
pub const WALK_MAX_COMPONENTS: usize = 1000;

/// Where in the tree a callback fires.
#[derive(Debug, Clone, Copy)]
pub struct Site<'a> {
    /// Component that owns the field / event; `None` for panel-level sites
    /// (shortcuts, `__ui` declaration).
    pub component: Option<&'a Component>,
    pub field: SiteField<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteField<'a> {
    /// Handler attached to a component event.
    Event(EventKind),
    /// Schema field of the component, or of an inline struct / union nested
    /// in it (the innermost field name).
    Field(&'static str),
    /// Component `bind` declaration.
    Bind,
    /// Component `visibility`.
    Visibility,
    /// Component `a11y`.
    A11y,
    /// Panel keyboard shortcut with this chord.
    Shortcut(&'a str),
    /// Palette entry with this id (`PaletteSource.id`, `PaletteCommand.id`,
    /// `"backend"` for `PaletteDecl.backend`).
    Palette(&'a str),
}

/// How a state path is used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathUse {
    /// Read by the renderer (field, binding, condition, BindRef).
    Read,
    /// Written by a LocalAction (SetState, DeleteState, Toggle, Increment,
    /// the list ops and their `select_path`).
    LocalWrite,
    /// Written by `BindSpec::TwoWay` as the user edits a field.
    TwoWayWrite,
    /// Written by an optimistic op of a Backend / Both handler.
    OptimisticWrite,
    /// Sent with an action through `Handler.include_state`.
    IncludeState,
}

/// Ids a tree refers to by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RefKind {
    /// `PanelShell.templates` entry (`*template_id` fields, `BindSpec::List`).
    Template,
    /// `PanelShell.collections` entry (`*collection_id` fields, collection
    /// BindRefs, palette sources).
    Collection,
}

/// Walk state passed to every callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkContext {
    /// Component depth, 0 for the root.
    pub depth: usize,
    /// True inside a `PanelShell.templates` root, where `__item` paths are
    /// relative to the rendered item.
    pub in_template: bool,
}

/// Callbacks of [`walk_component`]. Every method has an empty default, so a
/// visitor implements only what it collects.
pub trait TreeVisitor {
    fn component(&mut self, _component: &Component, _ctx: &WalkContext) {}
    /// Every handler node, top-level (`nested == false`) and nested inside
    /// Confirm / Debounce / Sequence / Conditional.
    fn handler(&mut self, _handler: &Handler, _site: &Site<'_>, _nested: bool, _ctx: &WalkContext) {
    }
    /// Every LocalAction node: inside handlers, custom failure policies,
    /// `Validate.on_invalid` and inline `local_action` fields.
    fn local_action(&mut self, _action: &LocalAction, _site: &Site<'_>, _ctx: &WalkContext) {}
    fn state_path(
        &mut self,
        _path: &StatePath,
        _usage: PathUse,
        _site: &Site<'_>,
        _ctx: &WalkContext,
    ) {
    }
    /// Every BindRef, including the argument values of `BindRef::I18n`.
    fn bind_ref(&mut self, _bind: &BindRef, _site: &Site<'_>, _ctx: &WalkContext) {}
    fn reference(&mut self, _kind: RefKind, _id: &str, _site: &Site<'_>, _ctx: &WalkContext) {}
    /// A backend action a component triggers by itself through a
    /// `*action_id` field (upload, search, mention, ...), with the lane of
    /// the component's `lane` field.
    fn declared_action(
        &mut self,
        _action_id: &str,
        _lane: ActionLane,
        _site: &Site<'_>,
        _ctx: &WalkContext,
    ) {
    }
    /// The fields of a component, inline struct or union variant whose wire
    /// shape the walk accepted. A validating visitor applies the catalog's
    /// limits here; one that only collects (the browser codec) leaves them,
    /// and the limit table with them, out of its build.
    fn shaped_fields(&mut self, _fields: &ShapedFields<'_>) -> Result<(), WalkError> {
        Ok(())
    }
}

/// The fields of one component, inline struct or union variant
/// ([`TreeVisitor::shaped_fields`]): `value` finds a field by name.
pub struct ShapedFields<'a> {
    pub owner: &'a str,
    pub variant: &'a str,
    pub metas: &'static [FieldMeta],
    pub value: &'a dyn Fn(&str) -> Option<&'a Value>,
}

/// Why a walk stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalkError {
    DepthExceeded,
    TooManyComponents,
    UnknownTag(u16),
    UnknownField {
        tag: u16,
        key: u8,
    },
    /// A field value does not have the shape its schema wire type demands.
    Shape {
        field: &'static str,
        detail: String,
    },
    /// Two components of one child list share an id.
    DuplicateSiblingId {
        parent: String,
        id: String,
    },
}

impl core::fmt::Display for WalkError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::DepthExceeded => write!(f, "component tree deeper than {WALK_MAX_DEPTH}"),
            Self::TooManyComponents => {
                write!(
                    f,
                    "component tree has more than {WALK_MAX_COMPONENTS} components"
                )
            }
            Self::UnknownTag(t) => write!(f, "unknown component tag 0x{t:04x}"),
            Self::UnknownField { tag, key } => {
                write!(f, "component 0x{tag:04x} has no field key {key}")
            }
            Self::Shape { field, detail } => write!(f, "field {field}: {detail}"),
            Self::DuplicateSiblingId { parent, id } => {
                write!(f, "component {parent:?} has two children with id {id:?}")
            }
        }
    }
}

impl std::error::Error for WalkError {}

/// Visit `root` and everything below it. Returns the number of components
/// visited.
pub fn walk_component<V: TreeVisitor + ?Sized>(
    root: &Component,
    in_template: bool,
    visitor: &mut V,
) -> Result<usize, WalkError> {
    let mut w = Walker {
        visitor,
        components: 0,
    };
    w.component(
        root,
        WalkContext {
            depth: 0,
            in_template,
        },
    )?;
    Ok(w.components)
}

/// Visit a handler that does not belong to a component (a panel shortcut).
pub fn walk_handler<V: TreeVisitor + ?Sized>(handler: &Handler, site: &Site<'_>, visitor: &mut V) {
    let mut w = Walker {
        visitor,
        components: 0,
    };
    w.handler(
        handler,
        site,
        false,
        &WalkContext {
            depth: 0,
            in_template: false,
        },
    );
}

/// Site of a palette entry.
fn palette_site(id: &str) -> Site<'_> {
    Site {
        component: None,
        field: SiteField::Palette(id),
    }
}

/// Visit everything a `PanelShell` declares, in the order Core reads it:
/// layout, static slot fragments, templates (`__item` allowed), shortcut
/// handlers, derived collection sources, then the palette - source and
/// backend handlers run with `__item` bound to the picked item, so they are
/// visited as template content; the backend action is reported through
/// `declared_action` on the `latest` lane. Returns the number of components
/// visited across all trees.
pub fn walk_shell<V: TreeVisitor + ?Sized>(
    shell: &PanelShell,
    visitor: &mut V,
) -> Result<usize, WalkError> {
    let mut w = Walker {
        visitor,
        components: 0,
    };
    let panel = WalkContext {
        depth: 0,
        in_template: false,
    };
    let template = WalkContext {
        depth: 0,
        in_template: true,
    };
    w.component(&shell.layout, panel)?;
    // Slots are addressed by id (SlotContent, show/hide, overlays): a second
    // declaration of one id would be shadowed, never rendered.
    let mut slot_ids = BTreeSet::new();
    for slot in &shell.slots {
        if slot.id.is_empty() || !slot_ids.insert(slot.id.as_str()) {
            return Err(shape(
                "PanelShell.slots",
                format!("slot id {:?} is empty or declared twice", slot.id),
            ));
        }
        if let super::slot::SlotDefault::Static { fragment } = &slot.default_state {
            w.component(fragment, panel)?;
        }
    }
    for t in &shell.templates {
        w.component(&t.root, template)?;
    }
    for s in &shell.shortcuts {
        let site = Site {
            component: None,
            field: SiteField::Shortcut(&s.chord),
        };
        w.handler(&s.handler, &site, false, &panel);
    }
    for c in &shell.collections {
        if let Some(d) = &c.derive {
            let site = Site {
                component: None,
                field: SiteField::Field("derive"),
            };
            w.visitor
                .reference(RefKind::Collection, &d.source, &site, &panel);
            for cond in &d.conditions {
                w.bind_ref(&cond.value, &site, &panel);
            }
        }
    }
    if let Some(p) = &shell.palette {
        w.palette(p, &panel, &template);
    }
    Ok(w.components)
}

struct Walker<'v, V: TreeVisitor + ?Sized> {
    visitor: &'v mut V,
    components: usize,
}

fn shape(field: &'static str, detail: impl core::fmt::Display) -> WalkError {
    WalkError::Shape {
        field,
        detail: detail.to_string(),
    }
}

/// Key of a component field (`u8`) or of an inline-struct / union map entry
/// (`Value`); both carry integer keys.
trait FieldKey {
    fn meta<'m>(&self, fields: &'m [FieldMeta]) -> Option<&'m FieldMeta>;
}

impl FieldKey for u8 {
    fn meta<'m>(&self, fields: &'m [FieldMeta]) -> Option<&'m FieldMeta> {
        fields.iter().find(|f| f.key == *self)
    }
}

impl FieldKey for Value {
    fn meta<'m>(&self, fields: &'m [FieldMeta]) -> Option<&'m FieldMeta> {
        match self {
            Value::U64(k) => fields.iter().find(|f| u64::from(f.key) == *k),
            _ => None,
        }
    }
}

/// Lane named by the `lane` field of the same map; the action fields of a
/// component run on it. Read leniently: an unknown lane number is the
/// typed decoder's error to report, not a reason to lose the action.
fn lane_of<K: FieldKey>(metas: &[FieldMeta], entries: &[(K, Value)]) -> ActionLane {
    entries
        .iter()
        .find_map(|(k, v)| match (k.meta(metas), v) {
            (Some(meta), Value::U64(n)) if meta.name == "lane" => {
                u16::try_from(*n).ok().and_then(ActionLane::from_number)
            }
            _ => None,
        })
        .unwrap_or_default()
}

fn is_template_ref(name: &str) -> bool {
    name.ends_with("template_id")
}

fn decode_component(v: &Value, field: &'static str) -> Result<Component, WalkError> {
    match v {
        Value::Bytes(b) => minicbor::decode(b).map_err(|e| shape(field, e)),
        _ => decode_from_value(v).map_err(|e| shape(field, e)),
    }
}

impl<V: TreeVisitor + ?Sized> Walker<'_, V> {
    fn component(&mut self, c: &Component, ctx: WalkContext) -> Result<(), WalkError> {
        if ctx.depth >= WALK_MAX_DEPTH {
            return Err(WalkError::DepthExceeded);
        }
        self.components += 1;
        if self.components > WALK_MAX_COMPONENTS {
            return Err(WalkError::TooManyComponents);
        }
        self.visitor.component(c, &ctx);
        let meta = ALL_COMPONENTS
            .iter()
            .find(|m| m.tag == c.tag)
            .ok_or(WalkError::UnknownTag(c.tag))?;

        if let Some(handlers) = &c.handlers {
            for (event, h) in &handlers.0 {
                let site = Site {
                    component: Some(c),
                    field: SiteField::Event(*event),
                };
                self.handler(h, &site, false, &ctx);
            }
        }
        if let Some(bind) = &c.bind {
            self.bind_spec(bind, c, &ctx);
        }
        if let Some(vis) = &c.visibility {
            if let Some(b) = &vis.visible {
                let site = Site {
                    component: Some(c),
                    field: SiteField::Visibility,
                };
                self.bind_ref(b, &site, &ctx);
            }
        }
        if let Some(a) = &c.a11y {
            let site = Site {
                component: Some(c),
                field: SiteField::A11y,
            };
            for b in [
                &a.label,
                &a.expanded,
                &a.disabled,
                &a.required,
                &a.invalid,
                &a.pressed,
                &a.selected,
            ]
            .into_iter()
            .flatten()
            {
                self.bind_ref(b, &site, &ctx);
            }
        }

        for (k, _) in &c.fields.0 {
            if k.meta(meta.fields).is_none() {
                return Err(WalkError::UnknownField {
                    tag: c.tag,
                    key: *k,
                });
            }
        }
        self.fields(meta.fields, &c.fields.0, c, &ctx)?;
        self.shaped(meta.name, "", meta.fields, &c.fields.0)
    }

    fn shaped<K: FieldKey>(
        &mut self,
        owner: &str,
        variant: &str,
        metas: &'static [FieldMeta],
        entries: &[(K, Value)],
    ) -> Result<(), WalkError> {
        let value = |name: &str| {
            entries
                .iter()
                .find(|(k, _)| k.meta(metas).is_some_and(|m| m.name == name))
                .map(|(_, v)| v)
        };
        self.visitor.shaped_fields(&ShapedFields {
            owner,
            variant,
            metas,
            value: &value,
        })
    }

    /// Walk the entries of a component or inline-struct map against its
    /// field metadata. Each field is one child list for the sibling-id rule.
    fn fields<K: FieldKey>(
        &mut self,
        metas: &'static [FieldMeta],
        entries: &[(K, Value)],
        owner: &Component,
        ctx: &WalkContext,
    ) -> Result<(), WalkError> {
        let lane = lane_of(metas, entries);
        for (k, v) in entries {
            let Some(meta) = k.meta(metas) else {
                continue;
            };
            let site = Site {
                component: Some(owner),
                field: SiteField::Field(meta.name),
            };
            self.text_reference(meta, v, lane, &site, ctx);
            let mut siblings = BTreeSet::new();
            self.value(v, meta.wire, meta.name, &site, owner, &mut siblings, ctx)?;
        }
        Ok(())
    }

    /// Text fields that name something elsewhere: a template, a collection
    /// or a backend action the component triggers by itself.
    fn text_reference(
        &mut self,
        meta: &FieldMeta,
        v: &Value,
        lane: ActionLane,
        site: &Site<'_>,
        ctx: &WalkContext,
    ) {
        let Value::Text(text) = v else {
            return;
        };
        if is_template_ref(meta.name) {
            self.visitor.reference(RefKind::Template, text, site, ctx);
        } else if meta.name.ends_with("collection_id") {
            self.visitor.reference(RefKind::Collection, text, site, ctx);
        } else if meta.name.ends_with("action_id") {
            self.visitor.declared_action(text, lane, site, ctx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn value(
        &mut self,
        v: &Value,
        wire: &'static str,
        field: &'static str,
        site: &Site<'_>,
        owner: &Component,
        siblings: &mut BTreeSet<String>,
        ctx: &WalkContext,
    ) -> Result<(), WalkError> {
        if let Some(inner) = strip(wire, "Option<") {
            if matches!(v, Value::Null) {
                return Ok(());
            }
            return self.value(v, inner, field, site, owner, siblings, ctx);
        }
        if let Some(inner) = strip(wire, "Array<") {
            let Value::Array(items) = v else {
                return Err(shape(field, "expected an array"));
            };
            for item in items {
                self.value(item, inner, field, site, owner, siblings, ctx)?;
            }
            return Ok(());
        }
        if wire == "Component" || wire.starts_with("ComponentRef<") {
            let child = decode_component(v, field)?;
            if !siblings.insert(child.id.clone()) {
                return Err(WalkError::DuplicateSiblingId {
                    parent: owner.id.clone(),
                    id: child.id,
                });
            }
            return self.component(
                &child,
                WalkContext {
                    depth: ctx.depth + 1,
                    in_template: ctx.in_template,
                },
            );
        }
        match wire {
            "BindRef" => {
                let b: BindRef = decode_from_value(v).map_err(|e| shape(field, e))?;
                self.bind_ref(&b, site, ctx);
                return Ok(());
            }
            "StatePath" => {
                let p: StatePath = decode_from_value(v).map_err(|e| shape(field, e))?;
                self.visitor.state_path(&p, PathUse::Read, site, ctx);
                return Ok(());
            }
            "Inline<Handler>" => {
                let h: Handler = decode_from_value(v).map_err(|e| shape(field, e))?;
                self.handler(&h, site, false, ctx);
                return Ok(());
            }
            "Inline<LocalAction>" => {
                let a: LocalAction = decode_from_value(v).map_err(|e| shape(field, e))?;
                self.local_action(&a, site, ctx);
                return Ok(());
            }
            _ => {}
        }
        // The browser projects enums and unions by these tables and refuses
        // what they do not hold - for the whole envelope. Core refuses the
        // same values here, so the addon learns of it from its own call.
        if let Some(name) = strip(wire, "Enum<") {
            let meta = ALL_WIRE_ENUMS
                .iter()
                .find(|e| e.name == name)
                .ok_or_else(|| shape(field, format!("unknown enum {name}")))?;
            return match v {
                Value::U64(n) if meta.variants.iter().any(|var| u64::from(var.number) == *n) => {
                    Ok(())
                }
                other => Err(shape(
                    field,
                    format!("{name} must be one of its numbers, got {other:?}"),
                )),
            };
        }
        if wire == "PathSegment" {
            return match v {
                Value::Text(_) | Value::U64(_) => Ok(()),
                other => Err(shape(
                    field,
                    format!("path segment must be a tstr or uint, got {other:?}"),
                )),
            };
        }
        let Some(name) = strip(wire, "Inline<") else {
            // Primitives hold nothing to visit, but the browser takes only
            // their own kind and width; Value and CborMap hold anything.
            return primitive(v, wire, field);
        };
        if let Some(inline) = ALL_INLINE_STRUCTS.iter().find(|s| s.name == name) {
            let Value::Map(entries) = v else {
                return Err(shape(field, format!("expected an {name} map")));
            };
            let lane = lane_of(inline.fields, entries);
            for (k, item) in entries {
                let Some(meta) = k.meta(inline.fields) else {
                    return Err(shape(field, format!("unknown {name} key {k:?}")));
                };
                let inner_site = Site {
                    component: site.component,
                    field: SiteField::Field(meta.name),
                };
                self.text_reference(meta, item, lane, &inner_site, ctx);
                self.value(
                    item,
                    meta.wire,
                    meta.name,
                    &inner_site,
                    owner,
                    siblings,
                    ctx,
                )?;
            }
            return self.shaped(name, "", inline.fields, entries);
        }
        let Some(union) = ALL_WIRE_UNIONS.iter().find(|u| u.name == name) else {
            return Err(shape(field, format!("unknown inline type {name}")));
        };
        let Value::Map(entries) = v else {
            return Err(shape(field, format!("expected an {name} map")));
        };
        // The same rules as `UnionReader`: discriminant first and known, then
        // known keys in increasing order, no null, every required field.
        let variant = match entries.first() {
            Some((Value::U64(0), Value::U64(d))) => u16::try_from(*d)
                .ok()
                .and_then(|d| union.variants.iter().find(|var| var.discriminant == d)),
            _ => None,
        }
        .ok_or_else(|| shape(field, format!("{name} without a known discriminant first")))?;
        let mut last = 0u64;
        for (k, item) in &entries[1..] {
            let Value::U64(key) = k else {
                return Err(shape(field, format!("{name} key {k:?} is not a uint")));
            };
            if *key <= last {
                return Err(shape(field, format!("{name} keys out of order at {key}")));
            }
            last = *key;
            let meta = k.meta(variant.fields).ok_or_else(|| {
                shape(
                    field,
                    format!("unknown {name}::{} key {key}", variant.rust_name),
                )
            })?;
            if matches!(item, Value::Null) {
                return Err(shape(field, format!("{name}::{} holds null", meta.name)));
            }
            let inner_site = Site {
                component: site.component,
                field: SiteField::Field(meta.name),
            };
            self.value(
                item,
                meta.wire,
                meta.name,
                &inner_site,
                owner,
                siblings,
                ctx,
            )?;
        }
        if let Some(missing) = variant.fields.iter().find(|f| {
            f.required
                && !entries
                    .iter()
                    .any(|(k, _)| *k == Value::U64(u64::from(f.key)))
        }) {
            return Err(shape(
                field,
                format!("{name}::{} without {}", variant.rust_name, missing.name),
            ));
        }
        self.shaped(name, variant.rust_name, variant.fields, &entries[1..])
    }

    fn bind_spec(&mut self, bind: &BindSpec, c: &Component, ctx: &WalkContext) {
        let site = Site {
            component: Some(c),
            field: SiteField::Bind,
        };
        match bind {
            BindSpec::Text { path, .. }
            | BindSpec::Attr { path, .. }
            | BindSpec::ClassToggle { path, .. }
            | BindSpec::Show { path, .. } => {
                self.visitor.state_path(path, PathUse::Read, &site, ctx);
            }
            BindSpec::List {
                path,
                item_template_id,
                ..
            } => {
                self.visitor.state_path(path, PathUse::Read, &site, ctx);
                self.visitor
                    .reference(RefKind::Template, item_template_id, &site, ctx);
            }
            BindSpec::TwoWay { path } => {
                self.visitor
                    .state_path(path, PathUse::TwoWayWrite, &site, ctx);
            }
        }
    }

    fn bind_ref(&mut self, b: &BindRef, site: &Site<'_>, ctx: &WalkContext) {
        self.visitor.bind_ref(b, site, ctx);
        match b {
            BindRef::Bound(path) => {
                self.visitor.state_path(path, PathUse::Read, site, ctx);
            }
            BindRef::I18n { args, .. } => {
                for arg in args {
                    self.bind_ref(&arg.value, site, ctx);
                }
            }
            BindRef::CollectionCount {
                collection_id,
                conditions,
            } => {
                self.visitor
                    .reference(RefKind::Collection, collection_id, site, ctx);
                for c in conditions {
                    self.bind_ref(&c.value, site, ctx);
                }
            }
            BindRef::CollectionField {
                collection_id,
                id_path,
                ..
            } => {
                self.visitor
                    .reference(RefKind::Collection, collection_id, site, ctx);
                self.visitor.state_path(id_path, PathUse::Read, site, ctx);
            }
            BindRef::Match {
                on,
                cases,
                otherwise,
            } => {
                self.bind_ref(on, site, ctx);
                for c in cases {
                    self.bind_ref(&c.then, site, ctx);
                }
                self.bind_ref(otherwise, site, ctx);
            }
            BindRef::Record { fields } => {
                for f in fields {
                    self.bind_ref(&f.value, site, ctx);
                }
            }
            BindRef::Literal(_) => {}
        }
    }

    fn palette(&mut self, p: &PaletteDecl, panel: &WalkContext, template: &WalkContext) {
        for s in &p.sources {
            let site = palette_site(&s.id);
            self.bind_ref(&s.label, &site, panel);
            self.visitor
                .reference(RefKind::Collection, &s.collection_id, &site, panel);
            for c in &s.conditions {
                self.bind_ref(&c.value, &site, panel);
            }
            self.handler(&s.handler, &site, false, template);
        }
        for c in &p.commands {
            let site = palette_site(&c.id);
            self.bind_ref(&c.label, &site, panel);
            self.handler(&c.handler, &site, false, panel);
        }
        if let Some(b) = &p.backend {
            let site = palette_site("backend");
            self.bind_ref(&b.label, &site, panel);
            self.visitor
                .declared_action(&b.action_id, ActionLane::Latest, &site, panel);
            self.visitor
                .state_path(&b.results_path, PathUse::Read, &site, panel);
            self.handler(&b.handler, &site, false, template);
        }
    }

    fn handler(&mut self, h: &Handler, site: &Site<'_>, nested: bool, ctx: &WalkContext) {
        self.visitor.handler(h, site, nested, ctx);
        match h {
            Handler::Local(a) => self.local_action(a, site, ctx),
            Handler::Backend {
                optimistic,
                on_failure,
                include_state,
                ..
            } => {
                self.backend_parts(
                    optimistic.as_deref().unwrap_or_default(),
                    on_failure,
                    include_state,
                    site,
                    ctx,
                );
            }
            Handler::Both {
                optimistic,
                on_failure,
                include_state,
                ..
            } => self.backend_parts(optimistic, on_failure, include_state, site, ctx),
            Handler::Client { include_state, .. } => {
                for p in include_state {
                    self.visitor.state_path(p, PathUse::IncludeState, site, ctx);
                }
            }
        }
    }

    fn backend_parts(
        &mut self,
        optimistic: &[super::patch::PatchOp],
        on_failure: &FailurePolicy,
        include_state: &[StatePath],
        site: &Site<'_>,
        ctx: &WalkContext,
    ) {
        for p in include_state {
            self.visitor.state_path(p, PathUse::IncludeState, site, ctx);
        }
        for op in optimistic {
            self.visitor
                .state_path(&op.path, PathUse::OptimisticWrite, site, ctx);
        }
        if let FailurePolicy::Custom { action } = on_failure {
            self.local_action(action, site, ctx);
        }
    }

    fn local_action(&mut self, a: &LocalAction, site: &Site<'_>, ctx: &WalkContext) {
        self.visitor.local_action(a, site, ctx);
        match a {
            LocalAction::SetState { path, .. }
            | LocalAction::DeleteState { path }
            | LocalAction::Toggle { path }
            | LocalAction::Increment { path, .. } => {
                self.visitor
                    .state_path(path, PathUse::LocalWrite, site, ctx);
            }
            LocalAction::Confirm { then, .. } | LocalAction::Debounce { then, .. } => {
                self.handler(then, site, true, ctx);
            }
            LocalAction::Validate { on_invalid, .. } => self.local_action(on_invalid, site, ctx),
            LocalAction::Sequence { steps } => {
                for s in steps {
                    self.handler(s, site, true, ctx);
                }
            }
            LocalAction::Conditional {
                when,
                then,
                else_branch,
            } => {
                match when {
                    StateCondition::IsTruthy { path }
                    | StateCondition::IsFalsy { path }
                    | StateCondition::Equals { path, .. }
                    | StateCondition::NotEquals { path, .. } => {
                        self.visitor.state_path(path, PathUse::Read, site, ctx);
                    }
                    StateCondition::EqualsPath { path, other }
                    | StateCondition::NotEqualsPath { path, other } => {
                        self.visitor.state_path(path, PathUse::Read, site, ctx);
                        self.visitor.state_path(other, PathUse::Read, site, ctx);
                    }
                }
                self.handler(then, site, true, ctx);
                if let Some(eb) = else_branch {
                    self.handler(eb, site, true, ctx);
                }
            }
            LocalAction::ListAdd {
                path,
                value,
                select_path,
                ..
            }
            | LocalAction::ListRemove {
                path,
                value,
                select_path,
            } => {
                self.visitor
                    .state_path(path, PathUse::LocalWrite, site, ctx);
                self.bind_ref(value, site, ctx);
                if let Some(sp) = select_path {
                    self.visitor.state_path(sp, PathUse::LocalWrite, site, ctx);
                }
            }
            LocalAction::ListReplace {
                path,
                old,
                value,
                select_path,
                ..
            } => {
                self.visitor
                    .state_path(path, PathUse::LocalWrite, site, ctx);
                self.bind_ref(old, site, ctx);
                self.bind_ref(value, site, ctx);
                if let Some(sp) = select_path {
                    self.visitor.state_path(sp, PathUse::LocalWrite, site, ctx);
                }
            }
            LocalAction::ListMove { path, value, .. } => {
                self.visitor
                    .state_path(path, PathUse::LocalWrite, site, ctx);
                self.bind_ref(value, site, ctx);
            }
            LocalAction::ShowModal { .. }
            | LocalAction::HideModal { .. }
            | LocalAction::ToggleSlot { .. }
            | LocalAction::Navigate { .. }
            | LocalAction::Focus { .. }
            | LocalAction::Scroll { .. }
            | LocalAction::Copy { .. }
            | LocalAction::Noop
            | LocalAction::FlushDebounce => {}
        }
    }
}

/// A primitive field holds its own CBOR kind, an integer within its width
/// and a finite float, as the browser's renderers require.
fn primitive(v: &Value, wire: &'static str, field: &'static str) -> Result<(), WalkError> {
    let unsigned = |max: u64| matches!(v, Value::U64(n) if *n <= max);
    let signed = |min: i64, max: i64| match v {
        Value::U64(n) => i64::try_from(*n).is_ok_and(|n| n <= max),
        Value::I64(n) => (min..=max).contains(n),
        _ => false,
    };
    let fits = match wire {
        "bool" => matches!(v, Value::Bool(_)),
        "tstr" => matches!(v, Value::Text(_)),
        "u8" => unsigned(u64::from(u8::MAX)),
        "u16" => unsigned(u64::from(u16::MAX)),
        "u32" => unsigned(u64::from(u32::MAX)),
        "u64" => unsigned(u64::MAX),
        "i32" => signed(i64::from(i32::MIN), i64::from(i32::MAX)),
        "i64" => signed(i64::MIN, i64::MAX),
        "f64" => number(v).is_some_and(f64::is_finite),
        _ => true,
    };
    if fits {
        Ok(())
    } else {
        Err(shape(field, format!("expected {wire}, got {v:?}")))
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::U64(n) => Some(*n as f64),
        Value::I64(n) => Some(*n as f64),
        Value::F64(n) => Some(*n),
        _ => None,
    }
}

/// Applies the catalog's limits (`limits.rs`) to the fields of one
/// component, inline struct or union variant.
fn check_limits(fields: &ShapedFields<'_>) -> Result<(), WalkError> {
    let ShapedFields {
        owner,
        variant,
        metas,
        value,
    } = fields;
    for limit in FIELD_LIMITS
        .iter()
        .filter(|l| l.owner == *owner && l.variant == *variant)
    {
        let Some(meta) = metas.iter().find(|m| m.name == limit.field) else {
            continue;
        };
        let present = value(meta.name).filter(|v| !matches!(v, Value::Null));
        let n = match present {
            Some(v) => match limit.measure {
                Measure::Value => number(v),
                Measure::Length => match v {
                    Value::Array(items) => Some(items.len() as f64),
                    Value::Text(t) => Some(t.chars().count() as f64),
                    _ => None,
                },
                Measure::Bytes => match v {
                    Value::Text(t) => Some(t.len() as f64),
                    _ => None,
                },
            },
            // An absent field holds its default, and the default is bound by
            // the same rule: a `StatGroup` without `stats` has none, not 2.
            None => match default_measure(meta, limit.measure) {
                Some(n) => Some(n),
                None => continue,
            },
        };
        if !n.is_some_and(|n| limit.admits(n)) {
            let shown = n.map_or_else(|| "not a number".to_owned(), |n| n.to_string());
            return Err(shape(
                meta.name,
                format!("{owner}.{} is out of range: {shown}", limit.field),
            ));
        }
    }
    Ok(())
}

/// What an absent field measures: a list or a text whose default is empty
/// measures 0, a number its literal default. An optional field (`None`) and
/// a default computed from other fields (`columns_default`) are not bounded.
fn default_measure(meta: &FieldMeta, measure: Measure) -> Option<f64> {
    if meta.wire.starts_with("Option<") {
        return None;
    }
    match (meta.default?, measure) {
        ("default", _) => Some(0.0),
        (literal, Measure::Value) => literal.parse().ok(),
        _ => None,
    }
}

fn strip<'a>(wire: &'a str, prefix: &str) -> Option<&'a str> {
    wire.strip_prefix(prefix)?.strip_suffix('>')
}

// -----------------------------------------------------------------------------
// Validation on top of the walk
// -----------------------------------------------------------------------------

/// What a tree is validated as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeScope {
    /// Layout, slot content, modal content: `__item` paths are refused.
    Panel,
    /// Root of a `PanelShell.templates` entry: `__item` paths are allowed.
    Template,
}

/// What a valid tree uses, for Core's action allowlist and the shell checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TreeReport {
    pub components: usize,
    /// Backend action ids of every Backend / Both handler and `*action_id`
    /// field, with the lane they run on. A handler wins over a field.
    pub backend_actions: BTreeMap<String, ActionLane>,
    /// Discriminants of the LocalAction variants used
    /// (`handler::local_action::SetState`, ...).
    pub local_actions: BTreeSet<u16>,
    /// Names of every `Handler::Client` (exports `tf_cli__<name>`).
    pub client_handlers: BTreeSet<String>,
    pub template_refs: BTreeSet<String>,
    pub collection_refs: BTreeSet<String>,
    pub i18n_keys: BTreeSet<String>,
}

/// Why `validate_tree` / `validate_shell` refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeError {
    Walk(WalkError),
    /// Size limits of a handler (`Handler::validate`).
    Handler {
        component_id: String,
        detail: String,
    },
    /// State-root rules of a handler (`Handler::validate_paths`).
    HandlerPath {
        component_id: String,
        error: HandlerPathError,
    },
    /// A path starting with `__item` outside a template.
    ItemPathOutsideTemplate {
        component_id: String,
    },
    /// A path starting with `__item` used as a write target.
    ItemPathWritten {
        component_id: String,
    },
    /// Shell-level rule (`validate_shell`).
    Shell(String),
    Chord {
        chord: String,
        error: ChordError,
    },
    /// A `Handler::Client` that no admitted client module exports (or a
    /// shell without any module): the panel has no such action.
    UnknownClientHandler {
        handler: String,
    },
}

impl core::fmt::Display for TreeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Walk(e) => write!(f, "{e}"),
            Self::Handler {
                component_id,
                detail,
            } => write!(f, "handler of {component_id:?}: {detail}"),
            Self::HandlerPath {
                component_id,
                error,
            } => write!(f, "handler of {component_id:?}: {error}"),
            Self::ItemPathOutsideTemplate { component_id } => {
                write!(f, "{component_id:?} uses an __item path outside a template")
            }
            Self::ItemPathWritten { component_id } => {
                write!(f, "{component_id:?} writes an __item path")
            }
            Self::Shell(detail) => write!(f, "{detail}"),
            Self::Chord { chord, error } => write!(f, "shortcut {chord:?}: {error}"),
            Self::UnknownClientHandler { handler } => {
                write!(
                    f,
                    "client handler {handler:?} is not exported by an admitted client module"
                )
            }
        }
    }
}

impl std::error::Error for TreeError {}

impl From<WalkError> for TreeError {
    fn from(e: WalkError) -> Self {
        Self::Walk(e)
    }
}

fn site_name(site: &Site<'_>) -> String {
    match (site.component, site.field) {
        (Some(c), _) => c.id.clone(),
        (None, SiteField::Shortcut(chord)) => format!("shortcut {chord}"),
        (None, SiteField::Palette(id)) => format!("palette {id}"),
        (None, _) => String::new(),
    }
}

/// Collects the report and the first rule violation the walk does not
/// detect itself.
struct Validator {
    report: TreeReport,
    error: Option<TreeError>,
}

impl Validator {
    fn fail(&mut self, e: TreeError) {
        if self.error.is_none() {
            self.error = Some(e);
        }
    }
}

impl TreeVisitor for Validator {
    fn shaped_fields(&mut self, fields: &ShapedFields<'_>) -> Result<(), WalkError> {
        check_limits(fields)
    }

    /// The walk checks wire shapes only. A `List` also has rules across its
    /// fields (one item source, its `CollectionQuery` limits and sort presets,
    /// `selected_path` under `__ui`), and a `MenuButton` / `RichEditor` /
    /// `DocHistory` paths the browser writes (under `__ui`) and fields that
    /// require each other, so they are decoded typed, which runs their
    /// `validate`.
    fn component(&mut self, c: &Component, _ctx: &WalkContext) {
        let (field, checked) = match c.tag {
            List::TAG => ("List", List::try_from_component(c).map(drop)),
            MenuButton::TAG => ("MenuButton", MenuButton::try_from_component(c).map(drop)),
            RichEditor::TAG => ("RichEditor", RichEditor::try_from_component(c).map(drop)),
            DocHistory::TAG => ("DocHistory", DocHistory::try_from_component(c).map(drop)),
            _ => return,
        };
        if let Err(e) = checked {
            self.fail(TreeError::Walk(WalkError::Shape {
                field,
                detail: format!("{}: {e}", c.id),
            }));
        }
    }

    fn handler(&mut self, h: &Handler, site: &Site<'_>, nested: bool, _ctx: &WalkContext) {
        match h {
            Handler::Backend {
                action_id, lane, ..
            }
            | Handler::Both {
                action_id, lane, ..
            } => {
                self.report.backend_actions.insert(action_id.clone(), *lane);
            }
            Handler::Client { handler, .. } => {
                self.report.client_handlers.insert(handler.clone());
            }
            Handler::Local(_) => {}
        }
        // Size and path rules recurse by themselves; checking the top-level
        // node once is enough.
        if nested {
            return;
        }
        if let Err(e) = h.validate() {
            self.fail(TreeError::Handler {
                component_id: site_name(site),
                detail: e.to_string(),
            });
        }
        if let Err(error) = h.validate_paths() {
            self.fail(TreeError::HandlerPath {
                component_id: site_name(site),
                error,
            });
        }
    }

    fn local_action(&mut self, a: &LocalAction, site: &Site<'_>, _ctx: &WalkContext) {
        self.report.local_actions.insert(a.discriminant());
        // An inline `local_action` field has no Handler around it, so its
        // rules are checked here; inside a handler `handler` did it.
        if matches!(site.field, SiteField::Field(_)) && !is_handler_field(site) {
            if let Err(e) = a.validate() {
                self.fail(TreeError::Handler {
                    component_id: site_name(site),
                    detail: e.to_string(),
                });
            }
            if let Err(error) = a.validate_paths() {
                self.fail(TreeError::HandlerPath {
                    component_id: site_name(site),
                    error,
                });
            }
        }
    }

    fn state_path(&mut self, path: &StatePath, usage: PathUse, site: &Site<'_>, ctx: &WalkContext) {
        if path.root_key() != Some(roots::ITEM) {
            return;
        }
        if !ctx.in_template {
            self.fail(TreeError::ItemPathOutsideTemplate {
                component_id: site_name(site),
            });
        } else if usage != PathUse::Read {
            self.fail(TreeError::ItemPathWritten {
                component_id: site_name(site),
            });
        }
    }

    fn bind_ref(&mut self, b: &BindRef, site: &Site<'_>, _ctx: &WalkContext) {
        if let BindRef::I18n { key, .. } = b {
            self.report.i18n_keys.insert(key.clone());
        }
        // Decoded refs passed this check already; a shell built in memory
        // (palette labels) has not.
        if let Err(detail) = b.validate_collection_ref() {
            self.fail(TreeError::Walk(WalkError::Shape {
                field: "BindRef",
                detail: format!("{}: {detail}", site_name(site)),
            }));
        }
    }

    fn reference(&mut self, kind: RefKind, id: &str, _site: &Site<'_>, _ctx: &WalkContext) {
        let set = match kind {
            RefKind::Template => &mut self.report.template_refs,
            RefKind::Collection => &mut self.report.collection_refs,
        };
        set.insert(id.to_owned());
    }

    fn declared_action(&mut self, id: &str, lane: ActionLane, _: &Site<'_>, _: &WalkContext) {
        if !id.is_empty() {
            self.report
                .backend_actions
                .entry(id.to_owned())
                .or_insert(lane);
        }
    }
}

/// Inline `Handler` fields (wire `Inline<Handler>`) reach `local_action`
/// through `handler`, which already validated the whole handler.
fn is_handler_field(site: &Site<'_>) -> bool {
    let (Some(c), SiteField::Field(name)) = (site.component, site.field) else {
        return false;
    };
    let wire_of = |fields: &[FieldMeta]| {
        fields
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.wire.contains("Inline<Handler>"))
    };
    ALL_COMPONENTS
        .iter()
        .find(|m| m.tag == c.tag)
        .and_then(|m| wire_of(m.fields))
        .or_else(|| ALL_INLINE_STRUCTS.iter().find_map(|s| wire_of(s.fields)))
        .unwrap_or(false)
}

/// Walk `root` and enforce the structural rules: limits, known tags and
/// fields, unique sibling ids, handler size and path rules (inline
/// `local_action` fields included), `__item` paths only read and only in a
/// template.
pub fn validate_tree(root: &Component, scope: TreeScope) -> Result<TreeReport, TreeError> {
    let mut v = Validator {
        report: TreeReport::default(),
        error: None,
    };
    v.report.components = walk_component(root, scope == TreeScope::Template, &mut v)?;
    match v.error {
        Some(e) => Err(e),
        None => Ok(v.report),
    }
}

/// Validate a whole `PanelShell`: the `__ui` declaration, collections
/// (derived ones name a declared, non-derived source), shortcuts and palette,
/// then every tree, handler and reference through one [`walk_shell`] - the
/// layout, static slot fragments and templates as trees, palette source and
/// backend handlers as template content - and that every template /
/// collection reference resolves to a declaration. `i18n` is not checked:
/// Core fills it and overwrites what an addon sent.
pub fn validate_shell(shell: &PanelShell) -> Result<TreeReport, TreeError> {
    let report = validate_shell_tree(shell)?;
    check_client_declarations(shell, &report)?;
    Ok(report)
}

/// Core inspects the guest tree before the host supplies the recipient's
/// module. Callers must still check_client_declarations before delivery.
pub fn validate_shell_tree(shell: &PanelShell) -> Result<TreeReport, TreeError> {
    let shell_err = |s: &str| TreeError::Shell(s.to_owned());
    if let Some(ui) = &shell.ui {
        ui.validate().map_err(shell_err)?;
    }
    if shell.templates.len() > PANEL_MAX_TEMPLATES {
        return Err(shell_err(
            "PanelShell: more than PANEL_MAX_TEMPLATES (64) templates",
        ));
    }
    if shell.collections.len() > PANEL_MAX_COLLECTIONS {
        return Err(shell_err(
            "PanelShell: more than PANEL_MAX_COLLECTIONS (8) collections",
        ));
    }
    if shell.shortcuts.len() > PANEL_MAX_SHORTCUTS {
        return Err(shell_err(
            "PanelShell: more than PANEL_MAX_SHORTCUTS (32) shortcuts",
        ));
    }
    let mut template_ids = BTreeSet::new();
    for t in &shell.templates {
        if t.id.is_empty() || !template_ids.insert(t.id.as_str()) {
            return Err(TreeError::Shell(format!(
                "PanelShell: template id {:?} is empty or declared twice",
                t.id
            )));
        }
    }
    let mut collection_ids = BTreeSet::new();
    for c in &shell.collections {
        c.validate().map_err(shell_err)?;
        if !collection_ids.insert(c.id.as_str()) {
            return Err(TreeError::Shell(format!(
                "PanelShell: collection {:?} declared twice",
                c.id
            )));
        }
    }
    for c in &shell.collections {
        let Some(d) = &c.derive else { continue };
        let source = shell.collections.iter().find(|s| s.id == d.source);
        if !source.is_some_and(|s| !s.is_derived()) {
            return Err(TreeError::Shell(format!(
                "PanelShell: collection {:?} derives from {:?}, which is not a declared non-derived collection",
                c.id, d.source
            )));
        }
    }
    let mut chords = BTreeSet::new();
    for s in &shell.shortcuts {
        s.validate().map_err(|error| TreeError::Chord {
            chord: s.chord.clone(),
            error,
        })?;
        if !chords.insert(s.chord.as_str()) {
            return Err(TreeError::Shell(format!(
                "PanelShell: shortcut {:?} declared twice",
                s.chord
            )));
        }
    }
    if let Some(p) = &shell.palette {
        p.validate().map_err(shell_err)?;
    }

    let mut v = Validator {
        report: TreeReport::default(),
        error: None,
    };
    v.report.components = walk_shell(shell, &mut v)?;
    if let Some(e) = v.error {
        return Err(e);
    }
    let report = v.report;

    if let Some(missing) = report
        .template_refs
        .iter()
        .find(|id| !template_ids.contains(id.as_str()))
    {
        return Err(TreeError::Shell(format!(
            "PanelShell: template {missing:?} is referenced but not declared"
        )));
    }
    if let Some(missing) = report
        .collection_refs
        .iter()
        .find(|id| !collection_ids.contains(id.as_str()))
    {
        return Err(TreeError::Shell(format!(
            "PanelShell: collection {missing:?} is referenced but not declared"
        )));
    }
    Ok(report)
}

/// A `Handler::Client` is a valid declaration only beside exactly one of
/// `PanelShell.client` (the admitted module, which must export the handler)
/// and `PanelShell.client_unavailable` (an addon with client code Core did
/// not admit: the declaration stays valid, it only cannot run). The two keys
/// exclude each other whether or not the tree names a client handler.
/// Public for a page that collects the client handlers of a shell Core
/// already validated while it projects the shell.
pub fn check_client_declarations(shell: &PanelShell, report: &TreeReport) -> Result<(), TreeError> {
    match (&shell.client, &shell.client_unavailable) {
        (Some(_), Some(_)) => Err(TreeError::Shell(
            "PanelShell: client and client_unavailable exclude each other".to_owned(),
        )),
        (Some(module), None) => {
            module
                .validate()
                .map_err(|e| TreeError::Shell(e.to_owned()))?;
            match report
                .client_handlers
                .iter()
                .find(|h| !module.client_fns.iter().any(|f| f == *h))
            {
                Some(missing) => Err(TreeError::UnknownClientHandler {
                    handler: missing.clone(),
                }),
                None => Ok(()),
            }
        }
        (None, Some(_)) => Ok(()),
        (None, None) => match report.client_handlers.iter().next() {
            Some(name) => Err(TreeError::UnknownClientHandler {
                handler: name.clone(),
            }),
            None => Ok(()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::control::CborMap;
    use crate::protocol::ui::bind::PathSegment;
    use crate::protocol::ui::component::{FieldMap, HandlerMap};
    use crate::protocol::ui::inline::SidebarItem;
    use crate::protocol::ui::layout::{Sidebar, Stack};
    use crate::protocol::ui::panel::TemplateDecl;
    use crate::protocol::ui::tokens::{FlexAlign, Spacing, TextStyle};

    fn path(keys: &[&str]) -> StatePath {
        StatePath::new(keys.iter().map(|k| PathSegment::Key((*k).into())).collect())
    }

    fn text_with(id: &str, content: BindRef) -> Component {
        crate::protocol::ui::data::Text {
            content,
            style: TextStyle::Body,
            tone: None,
            align: None,
            wrap: None,
            max_lines: None,
            format: None,
            streaming: None,
            highlights: None,
        }
        .into_component(id)
        .unwrap()
    }

    fn text(id: &str) -> Component {
        text_with(id, BindRef::Literal(Value::Text("x".into())))
    }

    fn stack(id: &str, children: Vec<Component>) -> Component {
        Stack {
            gap: Spacing::Zero,
            align: FlexAlign::Start,
            children,
            padding: None,
            justify: None,
            style: None,
            responsive: None,
        }
        .into_component(id)
        .unwrap()
    }

    fn set_ui(key: &str) -> LocalAction {
        LocalAction::SetState {
            path: path(&["__ui", key]),
            value: Value::Bool(true),
        }
    }

    fn sidebar(action: LocalAction) -> Component {
        Sidebar {
            header_slot: None,
            items: vec![SidebarItem {
                id: "inbox".into(),
                icon: None,
                label: BindRef::Literal(Value::Text("Inbox".into())),
                badge: None,
                active_path: None,
                action_id: None,
                local_action: Some(action),
                children: None,
            }],
            footer_slot: None,
            collapsed: None,
        }
        .into_component("nav")
        .unwrap()
    }

    #[derive(Default)]
    struct Collect {
        local: Vec<(String, u16)>,
        handlers: usize,
    }

    impl TreeVisitor for Collect {
        fn local_action(&mut self, a: &LocalAction, site: &Site<'_>, _ctx: &WalkContext) {
            let field = match site.field {
                SiteField::Field(f) => f.to_owned(),
                other => format!("{other:?}"),
            };
            self.local.push((field, a.discriminant()));
        }
        fn handler(&mut self, _: &Handler, _: &Site<'_>, _: bool, _: &WalkContext) {
            self.handlers += 1;
        }
    }

    #[test]
    fn inline_local_action_obeys_path_rules() {
        let bad = LocalAction::SetState {
            path: path(&["notes"]),
            value: Value::Null,
        };
        let root = stack("root", vec![sidebar(bad)]);
        assert!(matches!(
            validate_tree(&root, TreeScope::Panel),
            Err(TreeError::HandlerPath {
                error: HandlerPathError::LocalWriteOutsideLocalRoots,
                ..
            })
        ));
    }

    #[test]
    fn duplicate_sibling_ids_are_rejected() {
        let root = stack("root", vec![text("a"), text("b"), text("a")]);
        assert_eq!(
            validate_tree(&root, TreeScope::Panel),
            Err(TreeError::Walk(WalkError::DuplicateSiblingId {
                parent: "root".into(),
                id: "a".into(),
            }))
        );
        // The same id under two different parents is fine.
        let ok = stack(
            "root",
            vec![stack("l", vec![text("a")]), stack("r", vec![text("a")])],
        );
        assert!(validate_tree(&ok, TreeScope::Panel).is_ok());
    }

    #[test]
    fn handlers_report_actions_and_obey_rules() {
        let mut btn = text("t");
        btn.handlers = Some(HandlerMap(vec![(
            EventKind::Click,
            Handler::Backend {
                action_id: "open".into(),
                params: CborMap::default(),
                optimistic: None,
                on_failure: FailurePolicy::Toast,
                lane: ActionLane::Latest,
                include_state: vec![path(&["__ui", "sel"])],
            },
        )]));
        let report = validate_tree(&stack("root", vec![btn.clone()]), TreeScope::Panel).unwrap();
        assert_eq!(
            report.backend_actions.get("open"),
            Some(&ActionLane::Latest)
        );

        btn.handlers = Some(HandlerMap(vec![(
            EventKind::Click,
            Handler::Backend {
                action_id: "open".into(),
                params: CborMap::default(),
                optimistic: None,
                on_failure: FailurePolicy::Toast,
                lane: ActionLane::Serial,
                include_state: vec![path(&["__draft", "sel"])],
            },
        )]));
        assert!(matches!(
            validate_tree(&stack("root", vec![btn]), TreeScope::Panel),
            Err(TreeError::HandlerPath {
                error: HandlerPathError::IncludeStateOutsideUi,
                ..
            })
        ));
    }

    fn item_text(id: &str) -> Component {
        text_with(id, BindRef::Bound(path(&["__item", "title"])))
    }

    #[test]
    fn item_paths_only_in_templates() {
        assert!(matches!(
            validate_tree(&item_text("t"), TreeScope::Panel),
            Err(TreeError::ItemPathOutsideTemplate { .. })
        ));
        assert!(validate_tree(&item_text("t"), TreeScope::Template).is_ok());
    }

    #[test]
    fn unknown_tag_and_field_are_reported() {
        let mut c = text("t");
        c.tag = 0x7fff;
        assert_eq!(
            validate_tree(&c, TreeScope::Panel),
            Err(TreeError::Walk(WalkError::UnknownTag(0x7fff)))
        );
        let mut c = text("t");
        c.fields = FieldMap(vec![(200, Value::Null)]);
        assert!(matches!(
            validate_tree(&c, TreeScope::Panel),
            Err(TreeError::Walk(WalkError::UnknownField { key: 200, .. }))
        ));
    }

    #[test]
    fn depth_limit_is_enforced() {
        let mut c = text("leaf");
        for i in 0..WALK_MAX_DEPTH {
            c = stack(&format!("s{i}"), vec![c]);
        }
        // Children travel as nested `Value`s (about three CBOR levels per
        // component), so `Value`'s own nesting cap refuses the tree before the
        // walker counts WALK_MAX_DEPTH components; either way it never passes.
        assert!(matches!(
            validate_tree(&c, TreeScope::Panel),
            Err(TreeError::Walk(WalkError::DepthExceeded))
                | Err(TreeError::Walk(WalkError::Shape { .. }))
        ));
    }

    #[test]
    fn children_encoded_as_bytes_are_walked() {
        let mut root = stack("root", vec![]);
        let child = minicbor::to_vec(sidebar(set_ui("x"))).unwrap();
        // Stack.children is key 2; a child shipped as an embedded CBOR byte
        // string must be walked like a map-encoded one.
        root.fields = FieldMap(vec![(2, Value::Array(vec![Value::Bytes(child)]))]);
        let mut c = Collect::default();
        assert_eq!(walk_component(&root, false, &mut c).unwrap(), 2);
        assert_eq!(c.local.len(), 1);
    }

    fn list_with(collection: &str, template: &str) -> Component {
        crate::protocol::ui::data::List {
            items_path: StatePath::default(),
            item_template_id: template.into(),
            divider: false,
            density: crate::protocol::ui::tokens::Density::Default,
            virtualize: true,
            empty_state: None,
            max_visible: None,
            collection_id: Some(collection.into()),
            query: None,
            row_height_px: Some(48),
            selected_path: None,
            orientation: None,
        }
        .into_component("rows")
        .unwrap()
    }

    fn shell(layout: Component) -> PanelShell {
        PanelShell {
            addon_id: "a".into(),
            panel_id: "p".into(),
            panel_epoch: 1,
            layout,
            slots: vec![],
            initial_state: vec![],
            initial_commands: vec![],
            ui: None,
            templates: vec![TemplateDecl {
                id: "row".into(),
                root: item_text("title"),
            }],
            collections: vec![super::super::collection::CollectionDecl {
                id: "notes".into(),
                max_items: 100,
                derive: None,
            }],
            i18n: None,
            shortcuts: vec![],
            palette: None,
            client: None,
            client_unavailable: None,
        }
    }

    #[test]
    fn shell_references_must_resolve() {
        let report = validate_shell(&shell(list_with("notes", "row"))).unwrap();
        assert!(report.collection_refs.contains("notes"));
        assert!(report.template_refs.contains("row"));
        assert!(matches!(
            validate_shell(&shell(list_with("other", "row"))),
            Err(TreeError::Shell(_))
        ));
        assert!(matches!(
            validate_shell(&shell(list_with("notes", "missing"))),
            Err(TreeError::Shell(_))
        ));
    }

    #[test]
    fn shell_slot_ids_are_unique_and_present() {
        use crate::protocol::ui::slot::{
            CachePolicy, SlotDecl, SlotDefault, SlotSemantics, SlotVisibility,
        };
        let slot = |id: &str, semantics| SlotDecl {
            id: id.into(),
            semantics,
            default_state: SlotDefault::Empty,
            cache_policy: CachePolicy::None,
            visibility: SlotVisibility::Always,
            max_payload_bytes: None,
            owner: None,
        };
        let mut s = shell(list_with("notes", "row"));
        s.slots = vec![
            slot("main", SlotSemantics::MainContent),
            slot("main", SlotSemantics::Modal),
        ];
        let refused = |s: &PanelShell| {
            matches!(
                validate_shell(s),
                Err(TreeError::Walk(WalkError::Shape {
                    field: "PanelShell.slots",
                    ..
                }))
            )
        };
        assert!(refused(&s), "a second declaration of one id");
        s.slots = vec![slot("", SlotSemantics::Modal)];
        assert!(refused(&s), "a modal without an id");
        s.slots = vec![
            slot("main", SlotSemantics::MainContent),
            slot("dialog", SlotSemantics::Modal),
        ];
        assert!(validate_shell(&s).is_ok());
    }

    #[test]
    fn shell_shortcuts_are_checked() {
        let mut s = shell(list_with("notes", "row"));
        s.shortcuts = vec![super::super::shortcut::ShortcutDecl {
            chord: "Mod+K".into(),
            handler: Handler::Local(LocalAction::Noop),
            in_editable: false,
        }];
        assert!(matches!(
            validate_shell(&s),
            Err(TreeError::Chord {
                error: ChordError::Reserved,
                ..
            })
        ));
        s.shortcuts[0].chord = "Mod+Shift+F".into();
        s.shortcuts[0].handler = Handler::Local(LocalAction::Toggle {
            path: path(&["notes"]),
        });
        assert!(matches!(
            validate_shell(&s),
            Err(TreeError::HandlerPath { .. })
        ));
        s.shortcuts[0].handler = Handler::Local(set_ui("focus"));
        assert!(validate_shell(&s).is_ok());
        // Escape may leave a focus mode from a text field; Shift+A may not.
        s.shortcuts[0].chord = "Escape".into();
        s.shortcuts[0].in_editable = true;
        assert!(validate_shell(&s).is_ok());
        s.shortcuts[0].chord = "Shift+A".into();
        assert!(matches!(
            validate_shell(&s),
            Err(TreeError::Chord {
                error: ChordError::TypesInEditable,
                ..
            })
        ));
    }

    fn derived(id: &str, source: &str) -> super::super::collection::CollectionDecl {
        super::super::collection::CollectionDecl {
            id: id.into(),
            max_items: 50,
            derive: Some(super::super::collection::CollectionDerive {
                source: source.into(),
                field: "tags".into(),
                conditions: vec![],
            }),
        }
    }

    #[test]
    fn derived_collections_need_a_plain_declared_source() {
        let mut s = shell(list_with("tags", "row"));
        s.collections.push(derived("tags", "notes"));
        let report = validate_shell(&s).unwrap();
        assert!(report.collection_refs.contains("tags"));
        assert!(report.collection_refs.contains("notes"));

        let mut missing = shell(list_with("notes", "row"));
        missing.collections.push(derived("tags", "other"));
        assert!(matches!(validate_shell(&missing), Err(TreeError::Shell(_))));

        let mut chained = shell(list_with("notes", "row"));
        chained.collections.push(derived("tags", "notes"));
        chained.collections.push(derived("tags2", "tags"));
        assert!(matches!(validate_shell(&chained), Err(TreeError::Shell(_))));
    }

    #[test]
    fn collection_bind_refs_report_and_resolve() {
        let count = text_with(
            "count",
            BindRef::CollectionCount {
                collection_id: "notes".into(),
                conditions: vec![],
            },
        );
        let report = validate_tree(&count, TreeScope::Panel).unwrap();
        assert!(report.collection_refs.contains("notes"));
        assert!(validate_shell(&shell(stack("root", vec![count.clone()]))).is_ok());

        let elsewhere = text_with(
            "count",
            BindRef::CollectionCount {
                collection_id: "trash".into(),
                conditions: vec![],
            },
        );
        assert!(matches!(
            validate_shell(&shell(stack("root", vec![elsewhere]))),
            Err(TreeError::Shell(_))
        ));

        // A field read by an `__item` id is template content only.
        let title = text_with(
            "title",
            BindRef::CollectionField {
                collection_id: "notes".into(),
                id_path: path(&["__item", "id"]),
                field: "title".into(),
            },
        );
        assert!(matches!(
            validate_tree(&title, TreeScope::Panel),
            Err(TreeError::ItemPathOutsideTemplate { .. })
        ));
        let report = validate_tree(&title, TreeScope::Template).unwrap();
        assert!(report.collection_refs.contains("notes"));
    }

    fn tab_click(action: LocalAction) -> Component {
        let mut c = text("tab");
        c.handlers = Some(HandlerMap(vec![(EventKind::Click, Handler::Local(action))]));
        c
    }

    #[test]
    fn list_ops_write_local_roots_and_read_items_in_templates() {
        let open = LocalAction::ListAdd {
            path: path(&["__ui", "tabs"]),
            value: BindRef::Bound(path(&["__item", "id"])),
            max_len: 12,
            select_path: Some(path(&["__ui", "active_tab"])),
        };
        let report = validate_tree(&tab_click(open.clone()), TreeScope::Template).unwrap();
        assert!(report
            .local_actions
            .contains(&crate::protocol::ui::handler::local_action::ListAdd));
        assert!(matches!(
            validate_tree(&tab_click(open), TreeScope::Panel),
            Err(TreeError::ItemPathOutsideTemplate { .. })
        ));
        let into_item = LocalAction::ListRemove {
            path: path(&["__item", "tabs"]),
            value: BindRef::Literal(Value::Text("x".into())),
            select_path: None,
        };
        assert!(validate_tree(&tab_click(into_item), TreeScope::Template).is_err());
        let too_long = LocalAction::ListAdd {
            path: path(&["__ui", "tabs"]),
            value: BindRef::Literal(Value::Text("x".into())),
            max_len: 0,
            select_path: None,
        };
        assert!(matches!(
            validate_tree(&tab_click(too_long), TreeScope::Panel),
            Err(TreeError::Handler { .. })
        ));
    }

    fn palette() -> PaletteDecl {
        use super::super::palette::{PaletteBackend, PaletteCommand, PaletteSource};
        PaletteDecl {
            sources: vec![PaletteSource {
                id: "notes".into(),
                label: BindRef::I18n {
                    key: "notes.palette.notes".into(),
                    args: vec![],
                },
                collection_id: "notes".into(),
                title_field: "title".into(),
                subtitle_field: None,
                conditions: vec![],
                handler: Handler::Local(LocalAction::ListAdd {
                    path: path(&["__ui", "tabs"]),
                    value: BindRef::Bound(path(&["__item", "id"])),
                    max_len: 12,
                    select_path: Some(path(&["__ui", "active_tab"])),
                }),
            }],
            commands: vec![PaletteCommand {
                id: "focus".into(),
                label: BindRef::I18n {
                    key: "notes.palette.focus".into(),
                    args: vec![],
                },
                handler: Handler::Local(set_ui("__focus_mode")),
            }],
            backend: Some(PaletteBackend {
                label: BindRef::I18n {
                    key: "notes.palette.fts".into(),
                    args: vec![],
                },
                action_id: "palette_fts".into(),
                results_path: path(&["palette", "fts"]),
                min_query_chars: 2,
                handler: Handler::Local(LocalAction::ListAdd {
                    path: path(&["__ui", "tabs"]),
                    value: BindRef::Bound(path(&["__item", "id"])),
                    max_len: 12,
                    select_path: None,
                }),
            }),
        }
    }

    #[test]
    fn palette_is_walked_and_checked() {
        let mut s = shell(list_with("notes", "row"));
        s.palette = Some(palette());
        let report = validate_shell(&s).unwrap();
        assert_eq!(
            report.backend_actions.get("palette_fts"),
            Some(&ActionLane::Latest)
        );
        assert!(report.i18n_keys.contains("notes.palette.fts"));
        assert!(report
            .local_actions
            .contains(&crate::protocol::ui::handler::local_action::ListAdd));

        // A source handler reads `__item`; a command handler may not.
        let mut s2 = s.clone();
        s2.palette.as_mut().unwrap().commands[0].handler = Handler::Local(LocalAction::ListAdd {
            path: path(&["__ui", "tabs"]),
            value: BindRef::Bound(path(&["__item", "id"])),
            max_len: 12,
            select_path: None,
        });
        assert!(matches!(
            validate_shell(&s2),
            Err(TreeError::ItemPathOutsideTemplate { .. })
        ));

        let mut s3 = s.clone();
        s3.palette.as_mut().unwrap().sources[0].collection_id = "missing".into();
        assert!(matches!(validate_shell(&s3), Err(TreeError::Shell(_))));

        let mut s4 = s.clone();
        s4.palette.as_mut().unwrap().commands[0].label = BindRef::CollectionField {
            collection_id: "notes".into(),
            id_path: StatePath::default(),
            field: "title".into(),
        };
        assert!(matches!(
            validate_shell(&s4),
            Err(TreeError::Walk(WalkError::Shape { .. }))
        ));

        let mut s5 = s;
        s5.palette.as_mut().unwrap().commands[0].id = "notes".into();
        assert!(matches!(validate_shell(&s5), Err(TreeError::Shell(_))));
    }

    #[test]
    fn walk_shell_visits_every_part_once() {
        #[derive(Default)]
        struct Count {
            handlers: usize,
            declared: Vec<String>,
        }
        impl TreeVisitor for Count {
            fn handler(&mut self, _: &Handler, _: &Site<'_>, nested: bool, _: &WalkContext) {
                if !nested {
                    self.handlers += 1;
                }
            }
            fn declared_action(&mut self, id: &str, _: ActionLane, _: &Site<'_>, _: &WalkContext) {
                self.declared.push(id.to_owned());
            }
        }
        let mut s = shell(list_with("notes", "row"));
        s.shortcuts = vec![super::super::shortcut::ShortcutDecl {
            chord: "Mod+Backslash".into(),
            handler: Handler::Local(set_ui("side_open")),
            in_editable: false,
        }];
        s.palette = Some(palette());
        let mut c = Count::default();
        let components = walk_shell(&s, &mut c).unwrap();
        assert_eq!(components, 2, "layout list + template text");
        assert_eq!(c.handlers, 4, "shortcut + source + command + backend");
        assert_eq!(c.declared, vec!["palette_fts".to_owned()]);
    }

    /// Rules across a List's fields hold for a tree built from raw wire
    /// fields too, not only for one built through `List::into_component`.
    #[test]
    fn list_rules_hold_for_wire_built_trees() {
        let valid = list_with("notes", "row");
        assert!(validate_shell(&shell(valid.clone())).is_ok());

        let set = |c: &Component, key: u8, v: Value| {
            let mut c = c.clone();
            c.fields.0.retain(|(k, _)| *k != key);
            c.fields.0.push((key, v));
            c
        };
        let outside_ui =
            crate::protocol::ui::typed_field::encode_to_value(&path(&["sel"])).unwrap();
        let bad_selection = set(&valid, 10, outside_ui);
        assert!(matches!(
            validate_shell(&shell(bad_selection)),
            Err(TreeError::Walk(WalkError::Shape { field: "List", .. }))
        ));

        let query = crate::protocol::ui::inline::CollectionQuery {
            conditions: vec![],
            sort: vec![],
            text_fields: vec![],
            text: None,
            sort_presets: vec![crate::protocol::ui::inline::QuerySortPreset {
                id: "recent".into(),
                sort: vec![crate::protocol::ui::inline::QuerySortKey {
                    field: "updated_at".into(),
                    direction: crate::protocol::ui::tokens::SortDirection::Desc,
                }],
            }],
            sort_preset_path: Some(path(&["sort"])),
        };
        let bad_sort = set(
            &valid,
            8,
            crate::protocol::ui::typed_field::encode_to_value(&query).unwrap(),
        );
        assert!(matches!(
            validate_tree(&bad_sort, TreeScope::Panel),
            Err(TreeError::Walk(WalkError::Shape { field: "List", .. }))
        ));
    }

    /// Core refuses what the browser projection would refuse for the whole
    /// envelope: an enum not as a known number (an old text enum) and a union
    /// with a key its variant does not have. Field 1 of Text is
    /// `Enum<TextStyle>`, field 6 `Option<Inline<ValueFormat>>`.
    #[test]
    fn a_text_enum_or_an_unknown_union_key_is_refused() {
        let base = text("t");
        assert!(validate_tree(&base, TreeScope::Panel).is_ok());
        let with = |key: u8, value: Value| {
            let mut c = base.clone();
            c.fields.0.retain(|(k, _)| *k != key);
            c.fields.0.push((key, value));
            c.fields.0.sort_by_key(|(k, _)| *k);
            c
        };
        let text_enum = with(1, Value::Text("body".into()));
        assert!(matches!(
            validate_tree(&text_enum, TreeScope::Panel),
            Err(TreeError::Walk(WalkError::Shape { field: "style", .. }))
        ));
        let unknown_number = with(1, Value::U64(u64::from(u16::MAX)));
        assert!(validate_tree(&unknown_number, TreeScope::Panel).is_err());
        let plain = crate::protocol::ui::value_format::ValueFormat::Plain;
        let mut format = crate::protocol::ui::typed_field::encode_to_value(&plain).unwrap();
        let Value::Map(entries) = &mut format else {
            panic!("a union is a map")
        };
        entries.push((Value::U64(9), Value::Bool(true)));
        assert!(matches!(
            validate_tree(&with(6, format), TreeScope::Panel),
            Err(TreeError::Walk(WalkError::Shape {
                field: "format",
                ..
            }))
        ));
    }

    /// Core refuses only what the component catalog forbids; a value the
    /// catalog allows reaches the browser, which degrades a component it
    /// cannot display instead of failing the panel. Over-broad id and order
    /// rules refused legal panels (`totalUSD`, `c++`), so each rule left in
    /// `limits.rs` cites its catalog line.
    #[test]
    fn only_catalog_limits_are_refused() {
        use crate::protocol::ui::data::{Avatar, CodeBlock, Heading};
        use crate::protocol::ui::inline::AvatarRef;
        use crate::protocol::ui::tokens::{AvatarShape, AvatarSize};
        let refused = |c: &Component| validate_tree(c, TreeScope::Template).is_err();
        let heading = |level: u8| {
            Heading {
                content: BindRef::Literal(Value::Text("Title".into())),
                level,
                tone: None,
                align: None,
            }
            .into_component("h")
            .unwrap()
        };
        assert!(!refused(&heading(6)));
        assert!(refused(&heading(7)), "catalog: level 1-6");
        let avatar = |initials: &str| {
            Avatar {
                source: AvatarRef::Initials {
                    initials: initials.into(),
                },
                size: AvatarSize::Md,
                shape: AvatarShape::Circle,
                status: None,
                tone: None,
            }
            .into_component("a")
            .unwrap()
        };
        assert!(!refused(&avatar("ŁŻĆ")), "three characters, not bytes");
        assert!(refused(&avatar("ABCD")), "catalog: initials 1-3 chars");
        assert!(refused(&avatar("")));
        let code = CodeBlock {
            content: BindRef::Literal(Value::Text("int main() {}".into())),
            language: "c++".into(),
            show_line_numbers: false,
            copyable: true,
            max_height_px: None,
            highlight_lines: vec![],
        }
        .into_component("c")
        .unwrap();
        assert!(!refused(&code), "an open language list");
        let gallery = |columns: u8| {
            crate::protocol::ui::specialized::ImageGallery {
                images_path: StatePath::new(vec![PathSegment::Key("images".into())]),
                columns,
                aspect_ratio: crate::protocol::ui::inline::AspectRatio::R1To1,
                gap: Spacing::Md,
                lightbox: true,
                lazy_load: true,
            }
            .into_component("g")
            .unwrap()
        };
        assert!(!refused(&gallery(6)));
        assert!(refused(&gallery(7)), "catalog: columns 1-6");
        assert!(refused(&gallery(0)));
        // `stats` min 2, `columns` 2 | 3 | 4 | 5 | 6 when sent; an absent field
        // holds its default: no stats, columns = stats.len().
        let card = |id: &str| {
            crate::protocol::ui::data::StatCard {
                label: BindRef::Literal(Value::Text("L".into())),
                icon: None,
                value: BindRef::Literal(Value::U64(1)),
                value_suffix: None,
                format: None,
                trend: None,
                footnote: None,
                accent: None,
                clickable: false,
            }
            .into_component(id)
            .unwrap()
        };
        let group = |stats: usize, columns: Option<u8>| {
            let mut c = crate::protocol::ui::molecules::StatGroup {
                stats: (0..stats).map(|i| card(&format!("s{i}"))).collect(),
                columns: columns.unwrap_or(0),
                density: crate::protocol::ui::tokens::Density::Default,
            }
            .into_component("sg")
            .unwrap();
            if columns.is_none() {
                c.fields.0.retain(|(k, _)| *k != 1);
            }
            c
        };
        assert!(!refused(&group(5, None)), "columns absent: stats.len()");
        assert!(!refused(&group(3, Some(3))));
        assert!(!refused(&group(5, Some(5))), "five stats in five columns");
        assert!(refused(&group(3, Some(0))), "catalog: columns 2 | 3 | 4 | 5 | 6");
        assert!(refused(&group(3, Some(7))));
        assert!(refused(&group(3, Some(255))));
        let mut no_stats = group(2, None);
        no_stats.fields.0.retain(|(k, _)| *k != 0);
        assert!(refused(&no_stats), "an absent stats list has none: min 2");
    }
}
