// =============================================================================
// File: protocol/ui/schema/data_unions.rs - tagged-union registry
// Purpose: lists the `META` that `wire_union_meta!` declares next to each
// union. `ALL_TAGGED_UNIONS` are the unions catalog fields name (walker,
// generated SDKs); `ALL_WIRE_UNIONS` adds the message-level ones, so the
// numbers of every union on the wire are pinned by `wire-numbers.lock`.
// `ALL_MESSAGE_STRUCTS` are the key-mapped structs a message-level union
// names (`Inline<X>`) that are no catalog type: the browser projection and
// the registry checks resolve them, the generated addon SDKs never see them.
// =============================================================================

use super::types::{InlineMeta, UnionMeta};
use crate::protocol::{collab, control, file_store, services, ui, web_research};

pub const ALL_TAGGED_UNIONS: &[&UnionMeta] = &[
    &control::ResumeStatus::META,
    &control::RejectReason::META,
    &control::RateLimitScope::META,
    &ui::action::ActionStatus::META,
    &ui::bind::BindRef::META,
    &ui::bind::BindSpec::META,
    &ui::form::wrappers::FormValidator::META,
    &ui::handler::FailurePolicy::META,
    &ui::handler::LocalAction::META,
    &ui::handler::Handler::META,
    &ui::inline::IconRef::META,
    &ui::inline::AvatarRef::META,
    &ui::inline::SelectValue::META,
    &ui::inline::DimensionToken::META,
    &ui::inline::AspectRatio::META,
    &ui::inline::TableColumnWidth::META,
    &ui::inline::HeatmapScale::META,
    &ui::inline::DatePresetResolve::META,
    &ui::inline::BorderToken::META,
    &ui::inline::SpaceValue::META,
    &ui::inline::RadiusValue::META,
    &ui::inline::ContainerWidth::META,
    &ui::inline::SplitSize::META,
    &ui::inline::GridCol::META,
    &ui::inline::GridTrack::META,
    &ui::patch::PatchOpKind::META,
    &ui::validation::ValidationRule::META,
    &ui::validation::StateCondition::META,
    &ui::value_format::ValueFormat::META,
];

pub const ALL_WIRE_UNIONS: &[&UnionMeta] = &[
    &control::ResumeStatus::META,
    &control::RejectReason::META,
    &control::RateLimitScope::META,
    &ui::action::ActionStatus::META,
    &ui::bind::BindRef::META,
    &ui::bind::BindSpec::META,
    &ui::form::wrappers::FormValidator::META,
    &ui::handler::FailurePolicy::META,
    &ui::handler::LocalAction::META,
    &ui::handler::Handler::META,
    &ui::inline::IconRef::META,
    &ui::inline::AvatarRef::META,
    &ui::inline::SelectValue::META,
    &ui::inline::DimensionToken::META,
    &ui::inline::AspectRatio::META,
    &ui::inline::TableColumnWidth::META,
    &ui::inline::HeatmapScale::META,
    &ui::inline::DatePresetResolve::META,
    &ui::inline::BorderToken::META,
    &ui::inline::SpaceValue::META,
    &ui::inline::RadiusValue::META,
    &ui::inline::ContainerWidth::META,
    &ui::inline::SplitSize::META,
    &ui::inline::GridCol::META,
    &ui::inline::GridTrack::META,
    &ui::patch::PatchOpKind::META,
    &ui::validation::ValidationRule::META,
    &ui::validation::StateCondition::META,
    &ui::value_format::ValueFormat::META,
    &ui::command::Command::META,
    &ui::event::TopicSegment::META,
    &ui::slot::SlotDefault::META,
    &ui::slot::CachePolicy::META,
    &ui::slot::SlotVisibility::META,
    &ui::panel::PersistShape::META,
    &web_research::WebSearchProvider::META,
    &web_research::WebResearchInput::META,
    &services::ServiceRequestInput::META,
    &collab::CollabContent::META,
    &collab::CollabFrame::META,
    &file_store::FileDeleteTarget::META,
    &<ui::client_module::ServerFnResult>::META,
];

pub const ALL_MESSAGE_STRUCTS: &[&InlineMeta] = &[
    &collab::VersionEntry::META,
    &collab::VersionAuthor::META,
    &ui::panel::PersistField::META,
];
