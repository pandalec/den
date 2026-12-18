//! Child processes with a deadline. A hung program (zmx, ghostty, ssh, scp)
//! must never hang the request or poll loop that waits for it.

use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::process::Command;

/// Local zmx and gdbus calls answer in milliseconds.
pub const LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Ghostty may need a moment to start before it answers.
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
/// Remote commands: ssh gives up on dead links itself (ConnectTimeout,
/// ServerAlive*); this is the backstop.
pub const REMOTE_TIMEOUT: Duration = Duration::from_secs(60);
/// Copying the zmx binary to a host over a slow link.
pub const TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProcessError {
    #[error("empty command line")]
    Empty,
    #[error("{program}: {message}")]
    Spawn { program: String, message: String },
    #[error("{program} timed out after {secs}s")]
    TimedOut { program: String, secs: u64 },
    #[error("{program}: {message}")]
    Unfed { program: String, message: String },
    #[error("{0}")]
    Message(String),
}

impl From<String> for ProcessError {
    fn from(message: String) -> Self {
        Self::Message(message)
    }
}

/// A command for `argv`, or an error for an empty one.
pub fn command(argv: &[String]) -> Result<Command, ProcessError> {
    let (program, args) = argv.split_first().ok_or(ProcessError::Empty)?;
    let mut command = Command::new(program);
    command.args(args);
    Ok(command)
}

/// Runs `command` to completion, feeding `stdin` (null when `None`) while
/// collecting its output. After `timeout` the child is killed and an error
/// returned.
pub async fn output(
    mut command: Command,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<Output, ProcessError> {
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    command
        .kill_on_drop(true)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|e| ProcessError::Spawn {
        program: program.clone(),
        message: e.to_string(),
    })?;
    let input = child.stdin.take();
    // Feed stdin concurrently with reading output: a child that writes
    // before it has read everything would otherwise deadlock on full pipes.
    let feed = async move {
        use tokio::io::AsyncWriteExt;
        if let (Some(mut handle), Some(bytes)) = (input, stdin) {
            handle.write_all(&bytes).await?;
            handle.shutdown().await?;
        }
        Ok::<(), std::io::Error>(())
    };
    let run = async move { tokio::join!(feed, child.wait_with_output()) };
    // Dropping `run` on timeout drops the child, and kill_on_drop kills it.
    let (fed, out) =
        tokio::time::timeout(timeout, run)
            .await
            .map_err(|_| ProcessError::TimedOut {
                program: program.clone(),
                secs: timeout.as_secs(),
            })?;
    let out = out.map_err(|e| ProcessError::Spawn {
        program: program.clone(),
        message: e.to_string(),
    })?;
    match fed {
        // The child exited without reading all of its input: its exit
        // status and stderr say more than EPIPE.
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(ProcessError::Unfed {
            program,
            message: e.to_string(),
        }),
        _ => Ok(out),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| (*s).to_string()).collect()
    }

    #[tokio::test]
    async fn feeds_stdin_and_collects_output() {
        let big = vec![b'x'; 1 << 20];
        let out = output(
            command(&argv(&["cat"])).unwrap(),
            Some(big.clone()),
            LOCAL_TIMEOUT,
        )
        .await
        .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, big, "a full pipe in both directions");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_hung_child_times_out_and_is_killed() {
        let dir = crate::testutil::unique_dir("process");
        std::fs::create_dir_all(&dir).unwrap();
        let pidfile = dir.join("pid");
        let script = format!("echo $$ > {}; exec sleep 30", pidfile.display());
        let error = output(
            command(&argv(&["sh", "-c", &script])).unwrap(),
            None,
            Duration::from_millis(300),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
        let pid = std::fs::read_to_string(&pidfile).unwrap();
        let proc_dir = std::path::PathBuf::from(format!("/proc/{}", pid.trim()));
        crate::testutil::eventually("the child is gone", || {
            std::fs::read_to_string(proc_dir.join("stat"))
                // Gone, or a zombie awaiting reaping by the runtime.
                .map_or(true, |stat| stat.contains(") Z "))
        })
        .await;
    }

    #[test]
    fn empty_command_is_an_error() {
        assert!(command(&[]).is_err());
    }
}
