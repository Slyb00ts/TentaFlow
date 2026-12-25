//! How busy the engines of an Intel card are, by `intel_gpu_top`. The driver
//! tells it to the administrator only.

use serde_json::Value;
use tentaflow_protocol::profiling::EventPayload;

use crate::profiling::record::Book;

#[cfg(target_os = "linux")]
pub async fn units(cx: super::Cx) -> Result<(), String> {
    use crate::mesh::peer_store::GpuVendor;
    use crate::profiling::{shell::quote, tools};

    let top = tools::path("intel_gpu_top")?;
    let file = cx.dir.join("engines.json");
    let mut sh = cx.shell().await?;
    // It measures until it is told to stop; the waiting program of
    // `Shell::start` says when.
    let tool = format!(
        "env TOP={top} OUT={} sh -c '\"$TOP\" -J -s 1000 -o \"$OUT\" & t=$!; sleep 1; \
         kill -0 $t || exit 1; \"$@\"; kill -INT $t; (sleep 3; kill $t) 2>/dev/null & wait $t' intel",
        quote(&file.to_string_lossy())
    );
    let job = sh.start(&tool, &cx.dir, "engines").await?;
    let from = cx.now();
    cx.ready();
    cx.ended().await;
    sh.stop(job).await?;
    sh.hand_over(&cx.dir).await;
    let said = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
    let card = cx.machine.nth_of(GpuVendor::Intel, 0).unwrap_or(0);
    cx.write(|book| read(&said, from, card, book));
    Ok(())
}

/// One list of readings, which is not closed when the tool was stopped.
fn read(said: &str, from: u64, card: u32, book: &mut Book) {
    let mut rest = said.trim_start().trim_start_matches('[');
    let mut at = from;
    loop {
        rest = rest.trim_start_matches(|c: char| c == ',' || c.is_whitespace());
        let mut one = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let Some(Ok(reading)) = one.next() else { return };
        rest = &rest[one.byte_offset()..];
        let ms = reading["period"]["duration"].as_f64().unwrap_or(0.0);
        at += (ms * 1e6) as u64;
        for (engine, told) in reading["engines"].as_object().into_iter().flatten() {
            if let Some(value) = told["busy"].as_f64() {
                let name_id = book.name(engine);
                book.reading(at, card, EventPayload::Custom { name_id, value });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiling::record::Recorder;

    /// As `intel_gpu_top -J` writes it when stopped in the middle.
    #[test]
    fn readings_of_a_stopped_tool_are_read_up_to_the_broken_one() {
        let said = r#"[
{ "period": { "duration": 1000.0, "unit": "ms" }, "rc6": { "value": 91.0, "unit": "%" },
  "engines": { "Render/3D": { "busy": 12.5, "sema": 0.0, "wait": 0.0, "unit": "%" },
               "Video": { "busy": 0.0, "sema": 0.0, "wait": 0.0, "unit": "%" } } },
{ "period": { "duration": 500.0, "unit": "ms" },
  "engines": { "Render/3D": { "busy": 50.0, "unit": "%" } } },
{ "period": { "dura"#;
        let recorder = Recorder::new();
        recorder.write(0, |book| read(said, 0, 1, book));
        let got = recorder.finish(0);
        assert_eq!(got.names, ["Render/3D", "Video"]);
        let busy: Vec<_> = got
            .events
            .iter()
            .filter_map(|e| match e.payload {
                EventPayload::Custom { name_id: 0, value } => Some((e.t_start_ns, value)),
                _ => None,
            })
            .collect();
        assert_eq!(busy, [(1_000_000_000, 12.5), (1_500_000_000, 50.0)]);
    }
}
