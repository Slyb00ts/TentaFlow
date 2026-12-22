// =============================================================================
// File: geo.rs - WGS84 georeference: scene-local metres → real-world lat/lon/alt.
// Purpose: turn the metric, scene-local SLAM frame into TRUE global coordinates via
// a MANUAL anchor (the operator pins the scene origin to a known lat/lon/alt +
// heading). This is how an indoor robot with NO GNSS gets real-world position
// (UNIVERSAL_POSITIONING_PLAN §5, UNIFIED_SLAM_ARCHITECTURE §6 Georef). Because all
// robots anchored to the same scene then live in ONE world frame, their maps are
// automatically shared - no separate cross-robot alignment for the common case.
//
// Chain: scene (Z-up metres) --heading--> local ENU --anchor--> ECEF --> WGS84.
// All angles in radians internally; the public `GeoAnchor` takes degrees (what a UI
// collects). Standard WGS84 ellipsoid; ECEF↔geodetic via closed-form Bowring.
// =============================================================================

/// WGS84 semi-major axis (metres).
const WGS84_A: f64 = 6_378_137.0;
/// WGS84 flattening.
const WGS84_F: f64 = 1.0 / 298.257_223_563;
/// WGS84 semi-minor axis.
const WGS84_B: f64 = WGS84_A * (1.0 - WGS84_F);
/// First eccentricity squared, e² = f(2−f).
const WGS84_E2: f64 = WGS84_F * (2.0 - WGS84_F);
/// Second eccentricity squared, e'² = (a²−b²)/b².
const WGS84_EP2: f64 = (WGS84_A * WGS84_A - WGS84_B * WGS84_B) / (WGS84_B * WGS84_B);

/// Geodetic WGS84 (lat°, lon°, alt m) → ECEF metres `[x, y, z]`.
pub fn geodetic_to_ecef(lat_deg: f64, lon_deg: f64, alt_m: f64) -> [f64; 3] {
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let (slat, clat) = lat.sin_cos();
    let (slon, clon) = lon.sin_cos();
    let n = WGS84_A / (1.0 - WGS84_E2 * slat * slat).sqrt();
    [
        (n + alt_m) * clat * clon,
        (n + alt_m) * clat * slon,
        (n * (1.0 - WGS84_E2) + alt_m) * slat,
    ]
}

/// ECEF metres → geodetic WGS84 `(lat°, lon°, alt m)`, closed-form (Bowring).
pub fn ecef_to_geodetic(ecef: [f64; 3]) -> (f64, f64, f64) {
    let [x, y, z] = ecef;
    let lon = y.atan2(x);
    let p = (x * x + y * y).sqrt();
    // Near the polar axis `p ≈ 0`: longitude is undefined and latitude is ±90°.
    if p < 1.0e-9 {
        let lat = if z >= 0.0 {
            std::f64::consts::FRAC_PI_2
        } else {
            -std::f64::consts::FRAC_PI_2
        };
        let alt = z.abs() - WGS84_B;
        return (lat.to_degrees(), lon.to_degrees(), alt);
    }
    let theta = (z * WGS84_A).atan2(p * WGS84_B);
    let (st, ct) = theta.sin_cos();
    let lat = (z + WGS84_EP2 * WGS84_B * st * st * st)
        .atan2(p - WGS84_E2 * WGS84_A * ct * ct * ct);
    let slat = lat.sin();
    let n = WGS84_A / (1.0 - WGS84_E2 * slat * slat).sqrt();
    let alt = p / lat.cos() - n;
    (lat.to_degrees(), lon.to_degrees(), alt)
}

/// ENU basis vectors (East, North, Up) expressed in ECEF at a geodetic origin.
fn enu_basis(lat0_deg: f64, lon0_deg: f64) -> ([f64; 3], [f64; 3], [f64; 3]) {
    let (slat, clat) = lat0_deg.to_radians().sin_cos();
    let (slon, clon) = lon0_deg.to_radians().sin_cos();
    let east = [-slon, clon, 0.0];
    let north = [-slat * clon, -slat * slon, clat];
    let up = [clat * clon, clat * slon, slat];
    (east, north, up)
}

/// Geodetic WGS84 → local ENU metres relative to a geodetic origin (the fusion
/// engine's nav frame). Used to fold a GNSS fix into the local filter.
pub fn geodetic_to_enu(
    lat_deg: f64,
    lon_deg: f64,
    alt_m: f64,
    lat0_deg: f64,
    lon0_deg: f64,
    alt0_m: f64,
) -> [f64; 3] {
    let p = geodetic_to_ecef(lat_deg, lon_deg, alt_m);
    let o = geodetic_to_ecef(lat0_deg, lon0_deg, alt0_m);
    let d = [p[0] - o[0], p[1] - o[1], p[2] - o[2]];
    let (e, n, u) = enu_basis(lat0_deg, lon0_deg);
    [
        e[0] * d[0] + e[1] * d[1] + e[2] * d[2],
        n[0] * d[0] + n[1] * d[1] + n[2] * d[2],
        u[0] * d[0] + u[1] * d[1] + u[2] * d[2],
    ]
}

/// Local ENU metres at a geodetic origin → geodetic WGS84 `(lat°, lon°, alt m)`.
/// Inverse of [`geodetic_to_enu`]; turns the engine's ENU pose into a global fix.
pub fn enu_to_geodetic(
    enu: [f64; 3],
    lat0_deg: f64,
    lon0_deg: f64,
    alt0_m: f64,
) -> (f64, f64, f64) {
    let (e, n, u) = enu_basis(lat0_deg, lon0_deg);
    let o = geodetic_to_ecef(lat0_deg, lon0_deg, alt0_m);
    let [de, dn, du] = enu;
    let ecef = [
        o[0] + e[0] * de + n[0] * dn + u[0] * du,
        o[1] + e[1] * de + n[1] * dn + u[1] * du,
        o[2] + e[2] * de + n[2] * dn + u[2] * du,
    ];
    ecef_to_geodetic(ecef)
}

/// Gravity-aligned rigid alignment between two metric frames from corresponding
/// position pairs `(a, b)` where `b ≈ R(yaw)·a + t`. BOTH frames are Z-up (a device
/// AR-world frame and the ENU nav frame are each gravity-aligned), so the rotation is
/// yaw-only - solved in closed form (2-D Procrustes on the horizontal plane) and the
/// Up offset as the mean Δz. Returns `(yaw_rad, t)` or `None` if the points are
/// degenerate (too few, or no horizontal spread → yaw unobservable). The caller
/// gates on enough motion before trusting it.
pub fn align_yaw_translation(pairs: &[([f64; 3], [f64; 3])]) -> Option<(f64, [f64; 3])> {
    let n = pairs.len();
    if n < 2 {
        return None;
    }
    let nf = n as f64;
    // Centroids.
    let mut ca = [0.0; 3];
    let mut cb = [0.0; 3];
    for (a, b) in pairs {
        for k in 0..3 {
            ca[k] += a[k] / nf;
            cb[k] += b[k] / nf;
        }
    }
    // Horizontal cross-covariance terms for the yaw (Kabsch in 2-D):
    //   yaw = atan2(Σ(ax·by − ay·bx), Σ(ax·bx + ay·by)) on centered points.
    let mut s = 0.0; // Σ (ax·by − ay·bx)
    let mut c = 0.0; // Σ (ax·bx + ay·by)
    let mut spread = 0.0;
    for (a, b) in pairs {
        let (ax, ay) = (a[0] - ca[0], a[1] - ca[1]);
        let (bx, by) = (b[0] - cb[0], b[1] - cb[1]);
        s += ax * by - ay * bx;
        c += ax * bx + ay * by;
        spread += ax * ax + ay * ay;
    }
    if spread < 1.0 {
        return None; // <1 m² horizontal spread → yaw not observable yet
    }
    let yaw = s.atan2(c);
    // t = cb − R(yaw)·ca  (Up component is a plain mean offset).
    let (sin, cos) = yaw.sin_cos();
    let rax = cos * ca[0] - sin * ca[1];
    let ray = sin * ca[0] + cos * ca[1];
    Some((yaw, [cb[0] - rax, cb[1] - ray, cb[2] - ca[2]]))
}

/// A manual georeference: the scene origin pinned to a real-world position + heading.
/// `heading_deg` is the compass BEARING (degrees clockwise from true North) of the
/// scene's +X axis. With heading 0, scene +X points North and scene +Y points West
/// (right-handed, Z-up). This is exactly what a "set map origin" UI collects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoAnchor {
    pub lat_deg: f64,
    pub lon_deg: f64,
    pub alt_m: f64,
    pub heading_deg: f64,
}

impl GeoAnchor {
    pub fn new(lat_deg: f64, lon_deg: f64, alt_m: f64, heading_deg: f64) -> Self {
        GeoAnchor { lat_deg, lon_deg, alt_m, heading_deg }
    }

    /// True if every field is finite and the lat/lon are in range - a malformed anchor
    /// must be rejected, never applied (it would map every pose to nonsense).
    pub fn is_valid(&self) -> bool {
        self.lat_deg.is_finite()
            && self.lon_deg.is_finite()
            && self.alt_m.is_finite()
            && self.heading_deg.is_finite()
            && (-90.0..=90.0).contains(&self.lat_deg)
            && (-180.0..=180.0).contains(&self.lon_deg)
    }

    /// Scene-local point (Z-up metres) → local ENU (East, North, Up) metres, applying
    /// the heading rotation about Up. With heading β: scene +X → bearing β, scene +Y →
    /// bearing β−90° (right-handed Z-up). So E,N are the rotated horizontal components.
    fn scene_to_enu(&self, scene: [f64; 3]) -> [f64; 3] {
        let b = self.heading_deg.to_radians();
        let (sb, cb) = b.sin_cos();
        let [x, y, z] = scene;
        [
            x * sb - y * cb, // East
            x * cb + y * sb, // North
            z,               // Up
        ]
    }

    /// Scene-local point (Z-up metres) → ECEF metres, via local ENU at the anchor.
    pub fn scene_to_ecef(&self, scene: [f64; 3]) -> [f64; 3] {
        let [e, n, u] = self.scene_to_enu(scene);
        let lat = self.lat_deg.to_radians();
        let lon = self.lon_deg.to_radians();
        let (slat, clat) = lat.sin_cos();
        let (slon, clon) = lon.sin_cos();
        let origin = geodetic_to_ecef(self.lat_deg, self.lon_deg, self.alt_m);
        // ENU basis expressed in ECEF (columns East, North, Up).
        let east = [-slon, clon, 0.0];
        let north = [-slat * clon, -slat * slon, clat];
        let up = [clat * clon, clat * slon, slat];
        [
            origin[0] + east[0] * e + north[0] * n + up[0] * u,
            origin[1] + east[1] * e + north[1] * n + up[1] * u,
            origin[2] + east[2] * e + north[2] * n + up[2] * u,
        ]
    }

    /// Scene-local point (Z-up metres) → real-world WGS84 `(lat°, lon°, alt m)`.
    pub fn scene_to_wgs84(&self, scene: [f64; 3]) -> (f64, f64, f64) {
        ecef_to_geodetic(self.scene_to_ecef(scene))
    }

    /// Build the anchor for a device-local (e.g. ARKit/ARCore world) scene from an
    /// AR→ENU alignment (`align_yaw_translation`) and the ENU nav origin's geodetic
    /// position (the ESKF's first-GNSS fix). `yaw_rad` + `t` satisfy
    /// `enu = R(yaw)·scene + t` (t in metres relative to `gnss_origin`).
    /// Heading is `90° − yaw` so the GeoAnchor's `scene_to_enu` reproduces `R(yaw)`,
    /// and the anchor's geodetic origin is where the scene origin (0,0,0) lands.
    pub fn from_alignment(
        yaw_rad: f64,
        t: [f64; 3],
        gnss_origin: (f64, f64, f64),
    ) -> GeoAnchor {
        let (lat0, lon0, alt0) = gnss_origin;
        let (lat, lon, alt) = enu_to_geodetic(t, lat0, lon0, alt0);
        GeoAnchor::new(lat, lon, alt, 90.0 - yaw_rad.to_degrees())
    }
}
