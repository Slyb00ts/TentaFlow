// Integration tests for chunk 0e: canonical LiDAR frame → SLAM → GlobalPose.
// Encodes synthetic sensor-frame scans as the EXACT wire format the Go2 addon emits
// (tentaflow_sdk_spec::LidarFrameHeader) and feeds them through SlamService.

use tentaflow_slam::decode_lidar_frame;
use tentaflow_sdk_spec::{
    LidarFrameHeader, LIDAR_FRAME_VERSION, LIDAR_LAYOUT_XYZ,
    };

/// Encode points as a canonical f32 XYZ LiDAR frame (the wire format).
fn encode_xyz(points: &[[f32; 3]], ts: i64) -> Vec<u8> {
    let h = LidarFrameHeader {
        version: LIDAR_FRAME_VERSION,
        layout: LIDAR_LAYOUT_XYZ,
        flags: 0,
        point_count: points.len() as u32,
        frame_seq: 0,
        timestamp_us: ts,
        host_send_us: 0,
        resolution: 0.05,
        origin: [0.0; 3],
    };
    let mut b = h.encode_header().to_vec();
    for p in points {
        for c in p {
            b.extend_from_slice(&c.to_le_bytes());
        }
    }
    b
}

#[test]
fn decode_rejects_non_finite_points() {
    let frame = encode_xyz(&[[1.0, f32::NAN, 3.0]], 1);
    assert!(decode_lidar_frame(&frame).is_none(), "NaN coordinate must be rejected");
    let frame = encode_xyz(&[[1.0, 2.0, f32::INFINITY]], 1);
    assert!(decode_lidar_frame(&frame).is_none(), "Inf coordinate must be rejected");
}
