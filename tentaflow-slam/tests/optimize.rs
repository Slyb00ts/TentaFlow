// Integration tests for chunk 0d: pose-graph optimization + loop-closure gating.
// The optimizer tests use a pure pose graph (no lidar → fast). The loop-closure
// tests build submaps manually with a known overlap.

use nalgebra::Matrix6;
use tentaflow_slam::{
    optimize, Constraint, ConstraintId, ConstraintKind, ConstraintSource,
    ConstraintStatus, OptConfig, Pose, PoseGraph, SubmapId,
};

fn tx(x: f64, y: f64, z: f64) -> Pose {
    Pose::from_parts([x, y, z], [0.0, 0.0, 0.0, 1.0])
}

fn odom(id: u32, from: SubmapId, to: SubmapId, rel: Pose) -> Constraint {
    Constraint {
        id: ConstraintId::new(0, id),
        kind: ConstraintKind::Odometry { from, to, relative: rel, information: Matrix6::identity() },
        status: ConstraintStatus::Confirmed,
        source: ConstraintSource::LidarOdometry,
    }
}

fn close(a: &Pose, b: &Pose, t_tol: f64, r_tol: f64, msg: &str) {
    let (dt, da) = a.relative_to(b).magnitude();
    assert!(dt <= t_tol && da <= r_tol, "{msg}: off by {dt} m / {da} rad");
}

#[test]
fn loop_closure_distributes_drift() {
    // A→B→C→D odometry forms an L; a loop closure D→A pins the loop. Initialize
    // nodes by integrating odometry (so D is wherever the chain lands); the loop
    // closure says D→A's TRUE relative, which should be satisfied after optimization
    // (final cost drops to ~0 because all edges are mutually consistent here).
    let ids: Vec<SubmapId> = (0..4).map(|s| SubmapId::new(0, s)).collect();
    let mut g = PoseGraph::new();

    // True square: A(0,0) B(1,0) C(1,1) D(0,1).
    let truth = [tx(0.0, 0.0, 0.0), tx(1.0, 0.0, 0.0), tx(1.0, 1.0, 0.0), tx(0.0, 1.0, 0.0)];
    for (i, id) in ids.iter().enumerate() {
        g.ensure_node(*id);
        // Initialize off-truth (except gauge) to give the optimizer work.
        let init = if i == 0 { truth[0] } else { Pose::identity() };
        g.set_node(*id, init, Matrix6::identity());
    }
    // Odometry edges = true relatives.
    for i in 0..3 {
        let rel = truth[i].relative_to(&truth[i + 1]);
        g.add_constraint(odom(i as u32, ids[i], ids[i + 1], rel));
    }
    // Loop closure D→A = true relative.
    let loop_rel = truth[3].relative_to(&truth[0]);
    g.add_constraint(Constraint {
        id: ConstraintId::new(0, 100),
        kind: ConstraintKind::LoopClosure {
            from: ids[3],
            to: ids[0],
            relative: loop_rel,
            information: Matrix6::identity() * 10.0,
        },
        status: ConstraintStatus::Confirmed,
        source: ConstraintSource::LidarLoopClosure,
    });

    let report = optimize(&mut g, &OptConfig { max_iters: 50, ..OptConfig::default() });
    assert!(report.final_cost < 1e-6, "consistent loop → ~0 cost, got {}", report.final_cost);
    for (i, id) in ids.iter().enumerate() {
        close(&g.node(*id).unwrap().pose, &truth[i], 1e-3, 1e-3, "node recovered to truth");
    }
}

// ---- loop closure verification + gating ----
