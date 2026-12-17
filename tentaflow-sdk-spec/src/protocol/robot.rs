// =============================================================================
// File: protocol/robot.rs - robot_dispatch.* host-function ABI payloads
// Wire contract for an addon that does NOT own a robot locally to route a typed,
// allowlisted control action to the node that physically owns it. The host turns
// `RobotActionWire` into the core `mesh::robot_control::RobotAction` and runs the
// existing `dispatch_robot_action` router (Local-execute / Remote-over-mesh).
//
// Encoded with minicbor (same lib as every other host-function ABI payload), so
// the addon SDK and the host share ONE serialization and there is no duplicated
// tool→action mapping outside `RobotAction::to_go2_call`.
// =============================================================================

use minicbor::{Decode, Encode};

use crate::protocol::value::Value;

wire_enum! {
    /// The complete remote-control action surface, mirrored from the core
    /// `RobotAction` allowlist (the names are its `from_kind_params` keys).
    pub enum RobotActionKind {
        Move = 0 => "move",
        Stop = 1 => "stop",
        Estop = 2 => "estop",
        ResetEstop = 3 => "reset_estop",
        RecoveryStand = 4 => "recovery_stand",
        StandUp = 5 => "stand_up",
        StandDown = 6 => "stand_down",
        BalanceStand = 7 => "balance_stand",
        Sit = 8 => "sit",
        Hello = 9 => "hello",
        Stretch = 10 => "stretch",
        Euler = 11 => "euler",
        BodyHeight = 12 => "body_height",
        FootRaiseHeight = 13 => "foot_raise_height",
        SpeedLevel = 14 => "speed_level",
        Pose = 15 => "pose",
        WiggleHips = 16 => "wiggle_hips",
        Heart = 17 => "heart",
        Dance1 = 18 => "dance1",
        Dance2 = 19 => "dance2",
        Scrape = 20 => "scrape",
        FrontFlip = 21 => "front_flip",
        FrontJump = 22 => "front_jump",
        FrontPounce = 23 => "front_pounce",
        Status = 24 => "status",
        LidarOn = 25 => "lidar_on",
        LidarOff = 26 => "lidar_off",
        ObstacleAvoidOn = 27 => "obstacle_avoid_on",
        ObstacleAvoidOff = 28 => "obstacle_avoid_off",
        LidarFrame = 29 => "lidar_frame",
        GesturesOn = 30 => "gestures_on",
        GesturesOff = 31 => "gestures_off",
    }
}

wire_enum! {
    /// Why the owning node refused a robot command before executing it.
    pub enum RobotRejectReason {
        Expired = 0 => "expired",
        FutureDated = 1 => "future_dated",
        Malformed = 2 => "malformed",
        MoveDurationTooLong = 3 => "move_duration_too_long",
        PermissionDenied = 4 => "permission_denied",
        EstopActive = 5 => "estop_active",
        UntrustedPeer = 6 => "untrusted_peer",
        UnknownRobot = 7 => "unknown_robot",
    }
}

/// One allowlisted action: the `kind` plus the optional `Move` axes and
/// generic params. A flat map keeps it the same in every SDK language, and a
/// closed `kind` means it can never become a "run any command" escape hatch.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RobotActionWire {
    #[n(0)]
    pub kind: RobotActionKind,
    /// `Move` body velocity (normalized -1..1). Ignored for non-move kinds; the
    /// host clamps these sender-side and the owner clamps again to its safety cap.
    #[n(1)]
    pub vx: f64,
    #[n(2)]
    pub vy: f64,
    #[n(3)]
    pub vyaw: f64,
    /// Generic numeric params for parametered poses/levels. Their meaning is keyed
    /// by `kind`: euler -> (roll,pitch,yaw); body_height -> (height,_,_);
    /// foot_raise_height -> (height,_,_); speed_level -> (level,_,_); pose ->
    /// (roll,pitch,yaw) with `p4` carrying the body-height delta. 0 for
    /// parameterless kinds. The owner clamps each to the documented Go2 range,
    /// so an out-of-range value never reaches the robot raw.
    #[n(4)]
    #[cbor(default)]
    pub p1: f64,
    #[n(5)]
    #[cbor(default)]
    pub p2: f64,
    #[n(6)]
    #[cbor(default)]
    pub p3: f64,
    #[n(7)]
    #[cbor(default)]
    pub p4: f64,
}

impl RobotActionWire {
    pub fn simple(kind: RobotActionKind) -> Self {
        Self::params(kind, 0.0, 0.0, 0.0, 0.0)
    }

    pub fn move_to(vx: f64, vy: f64, vyaw: f64) -> Self {
        Self {
            kind: RobotActionKind::Move,
            vx,
            vy,
            vyaw,
            p1: 0.0,
            p2: 0.0,
            p3: 0.0,
            p4: 0.0,
        }
    }

    /// A parametered pose/level action carrying up to four generic numeric params.
    pub fn params(kind: RobotActionKind, p1: f64, p2: f64, p3: f64, p4: f64) -> Self {
        Self {
            kind,
            vx: 0.0,
            vy: 0.0,
            vyaw: 0.0,
            p1,
            p2,
            p3,
            p4,
        }
    }
}

/// Input for `robot_dispatch_v1`: the logical robot id (the owning addon's robot)
/// and the action to apply. The host resolves the owner via the mesh robot
/// registry and either executes locally or forwards over the mesh.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RobotDispatchInput {
    #[n(0)]
    pub robot_id: String,
    #[n(1)]
    pub action: RobotActionWire,
}

/// Output of `robot_dispatch_v1`, mirroring the core `RobotControlResponse`. A
/// transport / robot-level refusal is still a successful host call carrying the
/// reason; only an ABI-level failure (bad payload, missing permission) returns
/// an `AbiError` code.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct RobotControlResponseWire {
    #[n(0)]
    pub ok: bool,
    /// The action's result, e.g. the `Status` snapshot. Absent also when the
    /// owner's result has no JSON form: the action ran, its result is dropped.
    #[n(1)]
    pub result: Option<Value>,
    /// Set when the command was refused before execution.
    #[n(2)]
    pub rejected: Option<RobotRejectReason>,
    /// Execution error message when the command ran but failed.
    #[n(3)]
    pub error: Option<String>,
}
