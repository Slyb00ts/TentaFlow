//! One open `sh` per source that needs a tool: the administrator's when a
//! password was given, otherwise the account TentaFlow runs as. The password is
//! typed once; whatever the tool left running ends with the shell, also when
//! TentaFlow itself is killed.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

use crate::elevation::{sudo, type_password, ElevationError, ElevationToken};

/// Ends the output of one command; the exit status follows it on the line.
const END: &str = "@tentaflow-end@";
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);

pub fn is_root() -> bool {
    // SAFETY: no arguments, cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Quotes one word for `sh`.
pub fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Shell {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    root: bool,
    _child: Child,
}

/// A tool running in the background of a `Shell`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct Job {
    tool: u32,
    wait: u32,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl Shell {
    pub async fn open(password: Option<&ElevationToken>) -> Result<Self, ElevationError> {
        // Everything up to END is thrown away: `sudo` that did not ask for the
        // password leaves it on the input, and it must not run as a command.
        let first = format!(
            r#"while IFS= read -r l; do [ "$l" = {END} ] && break; done; exec sh"#
        );
        let mut child = match password.filter(|_| !is_root()) {
            Some(_) => sudo(&["-S", "--", "sh", "-c", &first], &[("LC_ALL", "C")])?,
            None => Command::new("sh")
                .args(["-c", &first])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?,
        };
        let gone = || std::io::Error::other("the shell has no input or output");
        let mut input = child.stdin.take().ok_or_else(gone)?;
        let output = BufReader::new(child.stdout.take().ok_or_else(gone)?);
        if let Some(token) = password.filter(|_| !is_root()) {
            type_password(&mut input, token).await?;
        }
        input.write_all(format!("{END}\n").as_bytes()).await?;
        let mut shell = Self {
            input,
            output,
            root: password.is_some() || is_root(),
            _child: child,
        };
        let ready = shell.run("export LC_ALL=C; W=; trap 'kill $W 2>/dev/null' EXIT");
        match tokio::time::timeout(OPEN_TIMEOUT, ready).await {
            Ok(Ok(_)) => Ok(shell),
            Ok(Err(_)) => Err(ElevationError::InvalidPassword),
            Err(_) => Err(ElevationError::Timeout),
        }
    }

    pub fn root(&self) -> bool {
        self.root
    }

    /// Runs a command and gives its output (both kinds). `Err` holds what it
    /// said when it failed.
    pub async fn run(&mut self, command: &str) -> Result<String, String> {
        let mut said = String::new();
        let ok = self
            .each(command, |line| {
                said.push_str(line);
                said.push('\n');
            })
            .await?;
        let said = said.trim().to_owned();
        if ok {
            Ok(said)
        } else {
            Err(said)
        }
    }

    /// Runs a command and hands over its output line by line. Gives whether it
    /// succeeded; `Err` = the shell is gone.
    pub async fn each(
        &mut self,
        command: &str,
        mut line: impl FnMut(&str),
    ) -> Result<bool, String> {
        let gone = |e: std::io::Error| format!("shell: {e}");
        let script = format!("{{ {command}\n}} </dev/null 2>&1; printf '\\n{END} %s\\n' $?\n");
        self.input.write_all(script.as_bytes()).await.map_err(gone)?;
        self.input.flush().await.map_err(gone)?;
        let mut raw = Vec::new();
        loop {
            raw.clear();
            if self.output.read_until(b'\n', &mut raw).await.map_err(gone)? == 0 {
                return Err("shell: closed".into());
            }
            let text = String::from_utf8_lossy(&raw);
            let text = text.trim_end_matches('\n');
            if let Some(status) = text.strip_prefix(END) {
                return Ok(status.trim() == "0");
            }
            line(text);
        }
    }

    /// Starts a measuring tool in the background. The tool is given a program
    /// that only waits (`tool … -- wait`), which it starts once it really
    /// measures and after whose end it writes everything down by itself: so a
    /// tool that could not start is an error here, with the reason it gave.
    pub async fn start(&mut self, tool: &str, dir: &Path, name: &str) -> Result<Job, String> {
        let pid = quote(&dir.join(format!("{name}.pid")).to_string_lossy());
        let log = quote(&dir.join(format!("{name}.log")).to_string_lossy());
        let script = format!(
            r#"rm -f {pid}
{tool} sh -c 'echo $$ >"$0"; exec sleep 86400' {pid} >{log} 2>&1 & t=$!
i=0; while [ ! -s {pid} ] && kill -0 $t 2>/dev/null && [ $i -lt 300 ]; do sleep 0.1; i=$((i+1)); done
if [ -s {pid} ]; then w=$(cat {pid}); W="$W $w"; rm -f {pid}; echo "$t $w"
else kill $t 2>/dev/null; tail -n 12 {log}; false; fi"#
        );
        let said = self.run(&script).await?;
        let mut ids = said.split_whitespace().filter_map(|w| w.parse().ok());
        match (ids.next(), ids.next()) {
            (Some(tool), Some(wait)) => Ok(Job { tool, wait }),
            _ => Err(said),
        }
    }

    /// Ends the measurement and waits until the tool has written its files.
    pub async fn stop(&mut self, job: Job) -> Result<(), String> {
        let Job { tool, wait } = job;
        self.run(&format!(
            "kill {wait}; (sleep 180; kill -KILL {tool}) >/dev/null 2>&1 & k=$!; \
             wait {tool}; kill $k 2>/dev/null; true"
        ))
        .await
        .map(drop)
    }

    /// Files a root tool wrote belong to the account TentaFlow runs as.
    pub async fn hand_over(&mut self, dir: &Path) {
        // SAFETY: no arguments, cannot fail.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        if self.root && uid != 0 {
            let dir = quote(&dir.to_string_lossy());
            let _ = self.run(&format!("chown -R {uid}:{gid} {dir}")).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_command_gives_its_output_and_whether_it_worked() {
        let mut sh = Shell::open(None).await.unwrap();
        assert_eq!(sh.run("echo a; echo b >&2").await, Ok("a\nb".into()));
        assert_eq!(sh.run("printf 'no line end'").await, Ok("no line end".into()));
        assert_eq!(sh.run("echo why; false").await, Err("why".into()));
        assert_eq!(sh.run(&format!("echo {}", quote("it's $HOME"))).await, Ok("it's $HOME".into()));
        // A command must not eat the ones that follow it.
        assert_eq!(sh.run("cat").await, Ok(String::new()));
        assert_eq!(sh.run("echo still here").await, Ok("still here".into()));
    }

    #[tokio::test]
    async fn a_tool_runs_until_it_is_stopped_and_then_writes_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let done = dir.path().join("done");
        let mut sh = Shell::open(None).await.unwrap();
        // Stands in for `perf record … -- program`.
        let tool = format!("sh -c '\"$@\"; echo wrote >{}' tool", done.display());
        let job = sh.start(&tool, dir.path(), "tool").await.unwrap();
        assert!(!done.exists());
        sh.stop(job).await.unwrap();
        assert_eq!(std::fs::read_to_string(done).unwrap(), "wrote\n");
    }

    #[tokio::test]
    async fn a_tool_that_cannot_start_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let mut sh = Shell::open(None).await.unwrap();
        let said = sh.start("sh -c 'echo no right to measure; exit 1'", dir.path(), "tool").await;
        assert_eq!(said.err().as_deref(), Some("no right to measure"));
    }

    #[tokio::test]
    async fn what_a_shell_started_ends_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut sh = Shell::open(None).await.unwrap();
        let job = sh.start("env", dir.path(), "tool").await.unwrap();
        let alive = |pid: u32| unsafe { libc::kill(pid as i32, 0) } == 0;
        assert!(alive(job.wait));
        drop(sh);
        for _ in 0..50 {
            if !alive(job.wait) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the tool outlived its shell");
    }
}
