//! How busy the graphics cards are, their memory, heat and power: the same
//! reading the server list uses, for every maker and system.

use std::time::Duration;

use tentaflow_protocol::profiling::{EventPayload, PowerDomain};

use super::Cx;
use crate::mesh::node_info_collector::detect_gpus_within;

const EVERY: Duration = Duration::from_secs(1);

pub async fn run(cx: Cx) -> Result<(), String> {
    let reader = tokio::task::spawn_blocking(move || {
        cx.ready();
        loop {
            let cards = detect_gpus_within(EVERY / 2);
            let now = cx.now();
            cx.write(|book| {
                for (id, card) in (0u32..).zip(&cards) {
                    let used = card.vram_used_mb << 20;
                    let share = 100.0 * card.vram_used_mb as f32 / card.vram_total_mb.max(1) as f32;
                    let util = EventPayload::GpuUtilSample {
                        device_id: id,
                        compute_pct: card.usage_percent,
                        mem_pct: share,
                        mem_used_bytes: used,
                        temp_c: card.temperature_c as f32,
                    };
                    book.reading(now, id, util);
                    if let Some(watts) = card.power_draw_w {
                        let domain = PowerDomain::Gpu(id);
                        book.reading(now, id, EventPayload::PowerSample { domain, watts });
                    }
                }
            });
            if !cx.sleep(EVERY) {
                return;
            }
        }
    });
    reader.await.map_err(|e| e.to_string())
}
