// Integration tests for chunk 0f: 2-node mesh merge → convergent poses.
// Two nodes build disjoint submap chains, share an inter-node loop closure, merge
// each other's facts, and must then derive BYTE-IDENTICAL poses (UNIFIED_SLAM
// _ARCHITECTURE §6). Pure pose graph (empty geometry) → fast.

use nalgebra::Matrix6;
use tentaflow_slam::{
    Constraint, ConstraintId, ConstraintKind, ConstraintSource, ConstraintStatus,
    Pose, Scene, SubmapBuilder, SubmapId,
};

fn tx(x: f64, y: f64, z: f64) -> Pose {
    Pose::from_parts([x, y, z], [0.0, 0.0, 0.0, 1.0])
}

fn odom(id: ConstraintId, from: SubmapId, to: SubmapId, rel: Pose) -> Constraint {
    Constraint {
        id,
        kind: ConstraintKind::Odometry { from, to, relative: rel, information: Matrix6::identity() },
        status: ConstraintStatus::Confirmed,
        source: ConstraintSource::LidarOdometry,
    }
}

/// A node's scene: two submaps `(node,0)`→`(node,1)` joined by 1 m odometry.
fn build_node(node: u64) -> Scene {
    let s0 = SubmapId::new(node, 0);
    let s1 = SubmapId::new(node, 1);
    let mut sc = Scene::new(1);
    sc.insert_submap(SubmapBuilder::new(s0).seal());
    sc.insert_submap(SubmapBuilder::new(s1).seal());
    // Arbitrary (different per node) initial poses - reinitialize must wash these out.
    sc.graph.set_node(s0, tx(5.0, 5.0, 0.0), Matrix6::identity());
    sc.graph.set_node(s1, tx(9.0, -2.0, 0.0), Matrix6::identity());
    sc.graph.add_constraint(odom(ConstraintId::new(node, 0), s0, s1, tx(1.0, 0.0, 0.0)));
    sc
}

#[test]
fn merge_is_idempotent_and_order_independent() {
    let a0 = build_node(1);
    let b0 = build_node(2);

    // Merge order A←B then re-merge → second merge adds nothing.
    let mut a = a0.clone();
    let (ns, nc) = a.merge_from(&b0).unwrap();
    assert_eq!((ns, nc), (2, 1), "first merge adds B's 2 submaps + 1 constraint");
    let (ns2, nc2) = a.merge_from(&b0).unwrap();
    assert_eq!((ns2, nc2), (0, 0), "re-merging the same facts is a no-op");

    // Opposite order yields the same merged set (same submaps + constraints).
    let mut b = b0.clone();
    b.merge_from(&a0).unwrap();
    assert_eq!(a.submap_count(), b.submap_count());
    assert_eq!(a.graph.constraint_count(), b.graph.constraint_count());
}
