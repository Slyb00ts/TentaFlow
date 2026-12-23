// ===== File: services/deploy/engine_stop.rs - why an engine ended before it was ready =====
//
// The engine says it in its own log, often a hundred lines before the end. The error of the deploy
// carries the cause as a code, which the console words, and the line it was read from.

use std::time::Duration;

use super::{DeployError, LogSink};
use crate::services_repo::deployments;

/// What engines write, in lower case, when they cannot start. The words are those of vLLM, SGLang,
/// llama.cpp, Transformers and the Hugging Face client.
const CAUSES: [(&str, &[&str]); 9] = [
    // Another program took or gave back memory of the card while vLLM was measuring it.
    ("gpu_shared", &["error in memory profiling"]),
    (
        "gpu_memory",
        &[
            "out of memory",
            "no available memory for the cache blocks",
            "can be stored in kv cache",
            "less than the desired gpu memory utilization",
            "failed to allocate",
            "unable to allocate",
        ],
    ),
    (
        "model_access",
        &[
            "gated repo",
            "401 client error",
            "403 client error",
            "access to model",
        ],
    ),
    (
        "model_missing",
        &[
            "repositorynotfounderror",
            "404 client error",
            "is not a valid model identifier",
            "failed to open gguf file",
        ],
    ),
    (
        "model_unsupported",
        &[
            "are not supported for now",
            "unknown model architecture",
            "does not recognize this architecture",
        ],
    ),
    ("disk", &["no space left on device"]),
    ("port", &["address already in use"]),
    (
        "no_gpu",
        &[
            "no cuda gpus are available",
            "found no nvidia driver",
            "failed to infer device type",
            "nvidia driver on your system is too old",
        ],
    ),
    (
        "network",
        &[
            "failed to resolve 'huggingface.co'",
            "couldn't connect to 'https://huggingface.co'",
        ],
    ),
];

/// The system ends a process that takes the last of the memory with SIGKILL, and nothing is written.
const KILLED: i32 = 137;
const LINE_MAX_CHARS: usize = 300;

/// The error of a deploy whose engine ended with `code` before it was ready.
pub(super) async fn stopped(log: Option<&LogSink>, code: Option<i32>) -> DeployError {
    let mut written = String::new();
    if let Some(sink) = log {
        // The last lines may still be on their way when the end is noticed.
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Ok(Some(row)) = deployments::get_by_slug(&sink.db, &sink.slug) {
            written = row.log_tail;
        }
    }
    DeployError::EngineStopped(cause(&written, code))
}

/// `(<code>): <line>`, or `(<code>)` when no line tells it.
fn cause(log: &str, code: Option<i32>) -> String {
    let known = log.lines().rev().find_map(|line| {
        let lower = line.to_lowercase();
        let (cause, _) = CAUSES
            .iter()
            .find(|(_, words)| words.iter().any(|word| lower.contains(word)))?;
        Some((*cause, line))
    });
    let (cause, line) = match known {
        Some((cause, line)) => (cause, Some(line)),
        None if code == Some(KILLED) => ("killed", None),
        None => ("other", log.lines().rev().find(|line| names_an_error(line))),
    };
    match line {
        Some(line) => {
            let said: String = line.trim().chars().take(LINE_MAX_CHARS).collect();
            format!("({cause}): {said}")
        }
        None => format!("({cause})"),
    }
}

/// A line of the engine about an error of its own. TentaFlow begins its lines with its own name for
/// the step in brackets, and vLLM ends with a line that only sends its reader further up.
fn names_an_error(line: &str) -> bool {
    let lower = line.to_lowercase();
    let by_engine = !line.starts_with('[') || line.starts_with("[rank");
    by_engine && lower.contains("error") && !lower.contains("see root cause above")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cause_is_read_from_what_the_engine_wrote_before_it_ended() {
        let end = "RuntimeError: Engine core initialization failed. See root cause above.\n\
                   [python-bundle] engine process exited - see /srv/engine.log";
        let shared = "AssertionError: Error in memory profiling. Initial free memory 20 GiB";
        assert_eq!(
            cause(&format!("INFO loading\n{shared}\nfoo\n{end}"), None),
            format!("(gpu_shared): {shared}")
        );
        let memory = "torch.OutOfMemoryError: CUDA out of memory. Tried to allocate 2.00 GiB.";
        assert_eq!(
            cause(&format!("{memory}\n{end}"), Some(1)),
            format!("(gpu_memory): {memory}")
        );
        let odd = "ValueError: rope_scaling must be a dictionary";
        assert_eq!(
            cause(&format!("{odd}\n{end}"), Some(1)),
            format!("(other): {odd}")
        );
        assert_eq!(cause("INFO loading", Some(KILLED)), "(killed)");
        assert_eq!(cause("INFO loading", None), "(other)");
        let long = format!("Error: {}", "ż".repeat(2 * LINE_MAX_CHARS));
        assert!(cause(&long, None).chars().count() < LINE_MAX_CHARS + 20);
    }
}
