// =============================================================================
// File: protocol/mod.rs - typed protocol primitives
// Purpose: envelopes, channels, IDs, generic CBOR Value, and channel-specific
// payload modules: control (§5), ui (§6), stream (§7). host_fn (§host_fn doc)
// and mesh (existing MESH_PROTOCOL_v1.md) land in later chunks. See
// docs/ADDON_BINARY_PROTOCOL_v1.md.
// =============================================================================

#[macro_use]
pub mod macros;

pub mod alias;
pub mod bus;
pub mod camera;
pub mod camera_metadata;
pub mod canonical;
pub mod collab;
pub mod control;
pub mod directory;
pub mod doc_parse;
pub mod document;
pub mod envelope;
pub mod events;
pub mod export;
pub mod file_store;
pub mod flow;
pub mod frame;
pub mod gate;
pub mod global_pose;
pub mod http;
pub mod identity;
pub mod ids;
pub mod inference;
pub mod ingest;
pub mod job;
pub mod knowledge;
pub mod lidar;
pub mod process_records;
pub mod recording;
pub mod robot;
pub mod robot_joints;
pub mod sensors;
pub mod services;
pub mod sql;
pub mod state;
pub mod storage;
pub mod stream;
pub mod streaming;
pub mod sync_acl;
pub mod tool;
pub mod ui;
pub mod value;
#[cfg(feature = "json")]
pub mod value_json;
pub mod vector;
pub mod vector_query;
pub mod web_research;
pub mod webrtc;
pub mod wire_union;
