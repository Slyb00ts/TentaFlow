// =============================================================================
// File: lib.rs - tentaflow-slam crate root (unified SLAM core).
// Purpose: the shared data model for spatial + positioning as ONE SLAM loop
// (docs/UNIFIED_SLAM_ARCHITECTURE.md). Chunk 0a: frozen submaps + pose graph +
// scene, with the correctness invariants that later chunks (LIO, TSDF, backend,
// mesh) build on. Pure Rust, no GPU, off-device testable.
// =============================================================================

#![forbid(unsafe_code)]

pub mod carve;
pub mod chunk_io;
pub mod eskf;
pub mod frame;
pub mod geo;
pub mod graph;
pub mod lidar;
pub mod loop_closure;
pub mod mapping;
pub mod occupancy;
pub mod optimize;
pub mod pose;
pub mod reloc;
pub mod service;
pub mod submap;
pub mod voxel_map;

pub use graph::{
    Constraint, ConstraintId, ConstraintKind, ConstraintSource, ConstraintStatus, PoseGraph,
    PoseNode, Scene, SceneMergeError,
};
pub use eskf::{EskfConfig, EskfEngine};
pub use frame::{decode_lidar_frame, DecodedLidar};
pub use geo::{
    align_yaw_translation, ecef_to_geodetic, enu_to_geodetic, geodetic_to_ecef, geodetic_to_enu,
    GeoAnchor,
};
pub use loop_closure::{verify_loop_closure, LoopGate, LoopVerification};
pub use mapping::{MapStep, MappingFrontend, SealPolicy};
pub use optimize::{optimize, OptConfig, OptReport};
pub use service::SlamService;
pub use lidar::{
    register, voxel_downsample, IcpConfig, IcpResult, LioConfig, LioTracker, TrackResult, VoxelMap,
};
pub use pose::{rotation_pose, translation_pose, Pose};
pub use submap::{LocalPoint, Submap, SubmapBuilder, SubmapGeometry, SubmapId};
pub use voxel_map::{Cell, SceneVoxelMap};

#[cfg(test)]
mod tests {
    use super::*;

    // ---- pose algebra ----

    // ---- frozen submaps ----

    // ---- constraints: add-only, idempotent, gated ----

    // ---- deterministic gauge (mesh convergence backstop) ----

    #[test]
    fn gauge_is_insertion_order_independent() {
        // Two nodes build the same scene with submaps inserted in OPPOSITE orders;
        // the deterministic gauge + node set must be identical (mesh convergence).
        let ids = [SubmapId::new(3, 1), SubmapId::new(1, 4), SubmapId::new(2, 2)];
        let mut a = Scene::new(42);
        let mut b = Scene::new(42);
        for &id in ids.iter() {
            a.insert_submap(SubmapBuilder::new(id).seal());
        }
        for &id in ids.iter().rev() {
            b.insert_submap(SubmapBuilder::new(id).seal());
        }
        assert_eq!(a.graph.gauge_anchor(), b.graph.gauge_anchor());
        assert_eq!(a.graph.gauge_anchor(), Some(SubmapId::new(1, 4)));
        let an: Vec<_> = a.graph.nodes().map(|(k, _)| *k).collect();
        let bn: Vec<_> = b.graph.nodes().map(|(k, _)| *k).collect();
        assert_eq!(an, bn, "node order is deterministic regardless of insertion");
    }
}
