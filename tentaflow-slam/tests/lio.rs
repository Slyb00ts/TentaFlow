// Integration tests for chunk 0b: LiDAR-inertial odometry (voxel + ICP + tracker).
// Synthetic scene = 3 orthogonal planes (constrains all 6 DoF). We synthesize each
// scan as the scene seen FROM a known sensor pose, then check the tracker/ICP
// recovers that pose.

use nalgebra::Point3;
use tentaflow_slam::{
    register, IcpConfig, Pose, VoxelMap,
};

/// Deterministic pseudo-random jitter in [-amp, amp] from an integer seed (no rng
/// dependency). Breaks the regular grid so point-to-point correspondences are
/// unique at the solution - real lidar scans are never perfectly gridded.
fn jitter(seed: u64, amp: f64) -> f64 {
    // splitmix64-ish hash → [0,1) → [-amp, amp].
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let u = (z >> 11) as f64 / (1u64 << 53) as f64; // [0,1)
    (u * 2.0 - 1.0) * amp
}

/// 3 orthogonal plane patches (floor z=0, wall y=0, wall x=0) with per-point jitter
/// so the cloud constrains all 6 DoF and isn't a degenerate regular grid.
fn scene() -> Vec<[f64; 3]> {
    let mut pts = Vec::new();
    let mut i: u64 = 0;
    let j = |p: [f64; 3], s: u64| [
        p[0] + jitter(s, 0.02),
        p[1] + jitter(s.wrapping_mul(3).wrapping_add(1), 0.02),
        p[2] + jitter(s.wrapping_mul(7).wrapping_add(2), 0.02),
    ];
    let mut a = -1.5;
    while a <= 1.5 + 1e-9 {
        let mut b = -1.5;
        while b <= 1.5 + 1e-9 {
            pts.push(j([a, b, 0.0], i)); // floor
            pts.push(j([a, 0.0, b + 1.6], i + 1_000_000)); // wall y=0
            pts.push(j([0.0, a, b + 1.6], i + 2_000_000)); // wall x=0
            i += 1;
            b += 0.1;
        }
        a += 0.1;
    }
    pts
}

/// Pose with a Z-axis rotation `theta` and translation `t`.
fn pose_tz(t: [f64; 3], theta: f64) -> Pose {
    let (s, c) = (theta / 2.0).sin_cos();
    Pose::from_parts(t, [0.0, 0.0, s, c])
}

/// Assert two poses are within tolerances (translation metres, rotation radians).
fn assert_pose_close(got: &Pose, want: &Pose, t_tol: f64, r_tol: f64) {
    let (dt, da) = got.relative_to(want).magnitude();
    assert!(dt <= t_tol, "translation off by {dt} m (tol {t_tol})");
    assert!(da <= r_tol, "rotation off by {da} rad (tol {r_tol})");
}

#[test]
fn icp_recovers_known_rigid_transform() {
    let world = scene();
    let mut map = VoxelMap::new(0.5, 50);
    for w in &world {
        map.add_point(Point3::new(w[0] as f32, w[1] as f32, w[2] as f32));
    }
    // Ground-truth G; source = G⁻¹·world so that the optimal T == G (T·source≈map).
    let g = pose_tz([0.12, -0.08, 0.05], 0.06);
    let g_inv = g.inverse();
    let source: Vec<Point3<f32>> = world
        .iter()
        .map(|w| {
            let p = g_inv.transform_point(*w);
            Point3::new(p[0] as f32, p[1] as f32, p[2] as f32)
        })
        .collect();

    let cfg = IcpConfig { max_corr_dist: 1.0, ..IcpConfig::default() };
    let res = register(&source, &map, Pose::identity(), &cfg);
    assert!(res.inliers > 100, "should match most points, got {}", res.inliers);
    assert_pose_close(&res.pose, &g, 0.01, 0.01);
}
