//! Runs a child process to completion with cancellation, a time limit and a bounded error log.

use crate::{CancelToken, Error, Result, ffmpeg};
use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Child, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(20);
/// First wait for the exit status once standard output has closed; it doubles up to `POLL`.
const EXITING: Duration = Duration::from_micros(100);
/// How long to wait for the pipes after the child is gone; a grandchild may still hold them.
const DRAIN: Duration = Duration::from_millis(500);
const TAIL_BYTES: usize = 16 * 1024;
const TAIL_LINES: usize = 15;

pub(crate) struct Job<'a> {
    /// Name used in errors.
    pub tool: &'a str,
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub timeout: Option<Duration>,
    pub cancel: &'a CancelToken,
}

/// Kills and reaps the child on every exit path, including a panic in a callback.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Calls `on_line` on this thread for each line of standard output.
pub(crate) fn run(job: &Job, mut on_line: impl FnMut(&str)) -> Result<()> {
    job.cancel.check()?;
    let child = ffmpeg::command(job.program)
        .args(job.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| Error::File {
            path: job.program.into(),
            source,
        })?;
    let started = Instant::now();
    let mut child = Running(child);
    let stdout = child.0.stdout.take().expect("stdout is piped");
    let stderr = child.0.stderr.take().expect("stderr is piped");
    let (line_sender, lines) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = Vec::new();
        while matches!(reader.read_until(b'\n', &mut line), Ok(count) if count > 0) {
            let text = String::from_utf8_lossy(&line).trim_end().to_owned();
            if line_sender.send(text).is_err() {
                break;
            }
            line.clear();
        }
    });
    let (tail_sender, tail) = mpsc::channel();
    thread::spawn(move || {
        let _ = tail_sender.send(read_tail(stderr));
    });

    let mut exiting = EXITING;
    let status = loop {
        match lines.recv_timeout(POLL) {
            Ok(line) => on_line(&line),
            Err(RecvTimeoutError::Timeout) => {}
            // A child closes its pipes just before it can be reaped.
            Err(RecvTimeoutError::Disconnected) => {
                thread::sleep(exiting);
                exiting = (exiting * 2).min(POLL);
            }
        }
        job.cancel.check()?;
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        if job.timeout.is_some_and(|limit| started.elapsed() > limit) {
            return Err(Error::Process {
                tool: job.tool.into(),
                status: "timed out".into(),
                stderr: String::new(),
            });
        }
    };
    let deadline = Instant::now() + DRAIN;
    while let Ok(line) = lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        on_line(&line);
    }
    job.cancel.check()?;
    if status.success() {
        return Ok(());
    }
    Err(Error::Process {
        tool: job.tool.into(),
        status: status.to_string(),
        stderr: tail.recv_timeout(DRAIN).unwrap_or_default(),
    })
}

fn read_tail(mut reader: impl Read) -> String {
    let mut kept = Vec::new();
    let mut buffer = [0; 4096];
    while let Ok(count) = reader.read(&mut buffer) {
        if count == 0 {
            break;
        }
        kept.extend_from_slice(&buffer[..count]);
        if kept.len() > TAIL_BYTES * 2 {
            kept.drain(..kept.len() - TAIL_BYTES);
        }
    }
    let text = String::from_utf8_lossy(&kept);
    let lines: Vec<_> = text
        .split(['\n', '\r'])
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].join("\n")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str, timeout: Option<Duration>, cancel: &CancelToken) -> Result<Vec<String>> {
        let mut output = Vec::new();
        run(
            &Job {
                tool: "sh",
                program: Path::new("/bin/sh"),
                args: &["-c".into(), script.into()],
                timeout,
                cancel,
            },
            |line| output.push(line.to_owned()),
        )?;
        Ok(output)
    }

    #[test]
    fn collects_all_output_and_only_the_end_of_errors() {
        let cancel = CancelToken::new();
        let lines = shell("seq 1 5000; seq 1 90000 >&2", None, &cancel).unwrap();
        assert_eq!(lines.len(), 5000);
        let error = shell("seq 1 90000 >&2; exit 3", None, &cancel).unwrap_err();
        let Error::Process { status, stderr, .. } = error else {
            panic!("{error}")
        };
        assert!(status.contains('3'));
        assert!(stderr.ends_with("89999\n90000"));
        assert_eq!(stderr.lines().count(), TAIL_LINES);
    }

    #[test]
    fn limits_time_even_when_a_grandchild_keeps_the_pipes() {
        let started = Instant::now();
        let limit = Some(Duration::from_millis(100));
        let error = shell("sleep 20; true", limit, &CancelToken::new()).unwrap_err();
        assert!(error.to_string().contains("timed out"));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
