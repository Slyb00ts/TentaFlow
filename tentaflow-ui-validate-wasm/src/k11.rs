// =============================================================================
// File: k11.rs - the state write boundary of client code (SPEC K11)
// Purpose: a tree visitor that refuses, in a fragment a client module
// renders, every write outside `__ui` / `__draft` / `__optimistic` (local
// actions, two-way binds, optimistic ops and the paths a control writes as a
// bound edit), every backend action the panel did not declare (handlers and
// `*_action_id` fields), and a `StatePath` field nobody classified.
// =============================================================================

use std::collections::BTreeSet;

use tentaflow_sdk_spec::protocol::ui::bind::{roots, StatePath};
use tentaflow_sdk_spec::protocol::ui::handler::{ActionLane, Handler};
use tentaflow_sdk_spec::protocol::ui::typed_field::decode_from_value;
use tentaflow_sdk_spec::protocol::ui::walk::{
    PathUse, ShapedFields, Site, TreeVisitor, WalkContext, WalkError,
};

/// Roots client code and the fragments it renders may write.
pub const LOCAL_ROOTS: [&str; 3] = [roots::UI, roots::DRAFT, roots::OPTIMISTIC];

pub fn is_local(path: &StatePath) -> bool {
    path.root_key()
        .is_some_and(|root| LOCAL_ROOTS.contains(&root))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathField {
    /// Only read by the renderer (data a chart, table or list shows).
    Read,
    /// Written by the browser: a control's bound path (sent as a bound edit
    /// with a backend action), a selection, view state.
    Written,
}

use PathField::{Read, Written};

/// Every `StatePath` field of the catalog: `(owner, variant, field, use)`.
/// Components and inline structs have an empty variant; union fields name
/// their Rust variant. A new field must be added here (the schema test
/// fails otherwise), and a field whose use is unclear is `Written`.
pub const STATE_PATH_FIELDS: &[(&str, &str, &str, PathField)] = &[
    ("Split", "", "size_path", Written),
    ("Sparkline", "", "data_path", Read),
    ("PieChart", "", "data_path", Read),
    ("Heatmap", "", "cells_path", Read),
    ("JsonViewer", "", "value_path", Read),
    ("Diff", "", "before_path", Read),
    ("Diff", "", "after_path", Read),
    ("CalendarMonth", "", "events_path", Read),
    ("Table", "", "rows_path", Read),
    ("List", "", "items_path", Read),
    ("List", "", "selected_path", Written),
    ("Tree", "", "nodes_path", Read),
    ("Toggle", "", "bind_path", Written),
    ("Checkbox", "", "bind_path", Written),
    ("Radio", "", "bind_path", Written),
    ("DatePicker", "", "bind_path", Written),
    ("DateRangePicker", "", "from_path", Written),
    ("DateRangePicker", "", "to_path", Written),
    ("TimePicker", "", "bind_path", Written),
    ("DateTimePicker", "", "bind_path", Written),
    ("FileInput", "", "bind_path", Written),
    ("ColorPicker", "", "bind_path", Written),
    ("RadioGroup", "", "bind_path", Written),
    ("RadioCardGroup", "", "bind_path", Written),
    ("Input", "", "bind_path", Written),
    ("Textarea", "", "bind_path", Written),
    ("SearchBox", "", "bind_path", Written),
    ("TagInput", "", "values_path", Written),
    ("MentionInput", "", "bind_path", Written),
    ("MentionInput", "", "mentions_path", Written),
    ("NumericInput", "", "bind_path", Written),
    ("CurrencyInput", "", "bind_path", Written),
    ("Slider", "", "bind_path", Written),
    ("RangeSlider", "", "bind_path_min", Written),
    ("RangeSlider", "", "bind_path_max", Written),
    ("SliderRow", "", "bind_path", Written),
    ("Select", "", "bind_path", Written),
    ("MultiSelect", "", "selected_path", Written),
    ("Combobox", "", "bind_path", Written),
    ("Autocomplete", "", "bind_path", Written),
    ("SegmentedControl", "", "bind_path", Written),
    ("FilterChips", "", "selected_ids", Written),
    ("MenuButton", "", "selected_path", Written),
    ("ImageGallery", "", "images_path", Read),
    ("Carousel", "", "items_path", Read),
    ("Carousel", "", "current_index_path", Written),
    ("PdfViewer", "", "page_path", Written),
    ("VirtualizedLog", "", "events_path", Read),
    ("MapView", "", "center_path", Written),
    ("MapView", "", "zoom_path", Written),
    ("MapView", "", "markers_path", Read),
    ("MapView", "", "polygons_path", Read),
    ("MapView", "", "heatmap_path", Read),
    ("AudioCapture", "", "recording_path", Written),
    ("AudioCapture", "", "active_path", Written),
    ("FpsCounter", "", "source_path", Read),
    ("Stopwatch", "", "started_at_path", Read),
    ("CodeEditor", "", "bind_path", Written),
    ("RichEditor", "", "doc_path", Read),
    ("RichEditor", "", "mode_path", Written),
    ("RichEditor", "", "status_path", Written),
    ("RichEditor", "", "link_target_path", Written),
    ("RichEditor", "", "version_path", Written),
    ("RichEditor", "", "focus_path", Written),
    // The editor and history consume the same server-issued handle map.
    ("RichEditor", "", "handles_path", Read),
    ("RichEditor", "", "version_map_path", Written),
    ("RichEditor", "", "access_path", Written),
    ("RichEditor", "", "creating_path", Written),
    ("RichEditor", "", "dictation_prompt_path", Written),
    ("DocHistory", "", "doc_path", Read),
    ("DocHistory", "", "version_path", Written),
    ("DocHistory", "", "handles_path", Read),
    ("DocHistory", "", "version_map_path", Written),
    ("StepProgress", "", "current_id_path", Read),
    ("RelationGraph", "", "nodes_path", Read),
    ("RelationGraph", "", "edges_path", Read),
    ("RelationGraph", "", "selected_path", Written),
    ("KnowledgeView", "", "handle_path", Read),
    ("ShareDialog", "", "dialog_path", Read),
    ("ShareDialog", "", "suggestions_path", Read),
    ("ShareDialog", "", "progress_path", Read),
    ("SidebarItem", "", "active_path", Read),
    ("FilterChipDef", "", "count_path", Read),
    ("ChartSeries", "", "data_path", Read),
    ("TablePagination", "", "current_page_path", Written),
    ("CollectionQuery", "", "sort_preset_path", Written),
    ("ResponsiveRule", "", "hidden_unless", Read),
];

pub fn classify(owner: &str, variant: &str, field: &str) -> Option<PathField> {
    STATE_PATH_FIELDS
        .iter()
        .find(|(o, v, f, _)| *o == owner && *v == variant && *f == field)
        .map(|entry| entry.3)
}

/// The wire forms of a `StatePath` field `shaped_fields` checks.
pub fn is_state_path_wire(wire: &str) -> bool {
    wire == "StatePath" || wire == "Option<StatePath>"
}

fn path_text(path: &StatePath) -> String {
    path.root_key().unwrap_or("").to_owned()
}

/// Second walk over a fragment `validate_tree` accepted: the rules of K11
/// that depend on the panel (its declared actions) and on who rendered it.
pub struct ClientTreeCheck<'a> {
    pub declared: &'a BTreeSet<String>,
    pub error: Option<String>,
}

impl ClientTreeCheck<'_> {
    fn fail(&mut self, reason: String) {
        if self.error.is_none() {
            self.error = Some(reason);
        }
    }

    fn require_declared(&mut self, action_id: &str) {
        if !self.declared.contains(action_id) {
            self.fail(format!("action {action_id:?} is not declared by the panel"));
        }
    }
}

impl TreeVisitor for ClientTreeCheck<'_> {
    fn handler(&mut self, h: &Handler, _site: &Site<'_>, _nested: bool, _ctx: &WalkContext) {
        if let Handler::Backend { action_id, .. } | Handler::Both { action_id, .. } = h {
            self.require_declared(action_id);
        }
    }

    fn state_path(
        &mut self,
        path: &StatePath,
        usage: PathUse,
        _site: &Site<'_>,
        _ctx: &WalkContext,
    ) {
        let writes = matches!(
            usage,
            PathUse::LocalWrite | PathUse::TwoWayWrite | PathUse::OptimisticWrite
        );
        if writes && !is_local(path) {
            self.fail(format!(
                "writes under {:?}, outside __ui, __draft and __optimistic",
                path_text(path)
            ));
        }
    }

    fn declared_action(
        &mut self,
        action_id: &str,
        _lane: ActionLane,
        _site: &Site<'_>,
        _ctx: &WalkContext,
    ) {
        if !action_id.is_empty() {
            self.require_declared(action_id);
        }
    }

    fn shaped_fields(&mut self, fields: &ShapedFields<'_>) -> Result<(), WalkError> {
        for meta in fields.metas {
            if !is_state_path_wire(meta.wire) {
                continue;
            }
            let Some(value) = (fields.value)(meta.name) else {
                continue;
            };
            match classify(fields.owner, fields.variant, meta.name) {
                Some(Read) => {}
                Some(Written) => {
                    let path: StatePath =
                        decode_from_value(value).map_err(|e| WalkError::Shape {
                            field: meta.name,
                            detail: e.to_string(),
                        })?;
                    if !is_local(&path) {
                        return Err(WalkError::Shape {
                            field: meta.name,
                            detail: format!(
                                "{}.{} is written by the browser and must stay under __ui, __draft or __optimistic",
                                fields.owner, meta.name
                            ),
                        });
                    }
                }
                None => {
                    return Err(WalkError::Shape {
                        field: meta.name,
                        detail: format!("{}.{} has no K11 classification", fields.owner, meta.name),
                    });
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tentaflow_sdk_spec::protocol::ui::schema::{
        FieldMeta, ALL_COMPONENTS, ALL_INLINE_STRUCTS, ALL_WIRE_UNIONS,
    };

    /// Types the walk decodes typed and reports through its own callbacks
    /// (handlers, local actions, binds): their paths reach `state_path` with
    /// a `PathUse` and their actions `handler`, never `shaped_fields`.
    const TYPED: &[&str] = &["Handler", "LocalAction", "BindRef", "BindSpec"];

    fn inline_names(wire: &str) -> Vec<&str> {
        wire.match_indices("Inline<")
            .filter_map(|(i, m)| {
                let rest = &wire[i + m.len()..];
                rest.find('>').map(|end| &rest[..end])
            })
            .collect()
    }

    /// Every field the walk hands `shaped_fields` in a component tree, as
    /// (owner, variant, field, wire): component fields and the inline
    /// structs and unions they reach, minus what is decoded typed.
    fn tree_fields() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
        let mut out = Vec::new();
        let mut queue: Vec<&'static str> = Vec::new();
        let mut push =
            |owner, variant, fields: &'static [FieldMeta], queue: &mut Vec<&'static str>| {
                for f in fields {
                    out.push((owner, variant, f.name, f.wire));
                    queue.extend(inline_names(f.wire));
                }
            };
        for c in ALL_COMPONENTS {
            push(c.name, "", c.fields, &mut queue);
        }
        let mut seen = BTreeSet::new();
        while let Some(name) = queue.pop() {
            if TYPED.contains(&name) || !seen.insert(name) {
                continue;
            }
            if let Some(s) = ALL_INLINE_STRUCTS.iter().find(|s| s.name == name) {
                push(s.name, "", s.fields, &mut queue);
            } else if let Some(u) = ALL_WIRE_UNIONS.iter().find(|u| u.name == name) {
                for v in u.variants {
                    push(u.name, v.rust_name, v.fields, &mut queue);
                }
            }
        }
        out
    }

    /// K11: a new state path field cannot slip past the client fragment
    /// check - it is classified, in a form `shaped_fields` reads, and no
    /// classification names a field the trees lost.
    #[test]
    fn every_state_path_field_of_the_schema_is_classified() {
        let fields = tree_fields();
        for (owner, variant, field, wire) in &fields {
            if !wire.contains("StatePath") {
                continue;
            }
            assert!(
                is_state_path_wire(wire),
                "{owner}.{variant}.{field}: wire {wire} is not a form the K11 check reads"
            );
            assert!(
                classify(owner, variant, field).is_some(),
                "{owner}.{variant}.{field} ({wire}) has no K11 classification"
            );
        }
        for (owner, variant, field, _) in STATE_PATH_FIELDS {
            assert!(
                fields.iter().any(|(o, v, f, w)| o == owner
                    && v == variant
                    && f == field
                    && is_state_path_wire(w)),
                "{owner}.{variant}.{field} is classified but no tree holds it"
            );
        }
    }

    /// K11: the walk reports a backend action named by a field (`*action_id`)
    /// only for a text field of a component or inline struct; a union walked
    /// by its schema reports none, so no such union may carry one.
    #[test]
    fn every_action_id_field_is_one_the_walk_reports() {
        for (owner, variant, field, wire) in tree_fields() {
            if !field.ends_with("action_id") {
                continue;
            }
            assert!(
                variant.is_empty(),
                "{owner}.{variant}.{field}: a union field the walk never reports as an action"
            );
            assert!(
                wire == "tstr" || wire == "Option<tstr>",
                "{owner}.{field}: wire {wire} hides the action from the K11 check"
            );
        }
    }
}
