//! Child processes for `child_process`.

use crate::runtime::{Emitter, Payload, error_json};
use serde::Deserialize;
use shared_child::SharedChild;
use std::{
    cell::RefCell,
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(untagged)]
enum Pipe {
    Kind(String),
    Descriptor(u32),
}

#[derive(Deserialize)]
struct Spec {
    file: String,
    args: Vec<String>,
    argv0: Option<String>,
    cwd: Option<PathBuf>,
    env: HashMap<String, String>,
    stdio: [Pipe; 3],
    verbatim: bool,
}

impl Spec {
    fn command(&self, files: &HashMap<u32, File>) -> io::Result<Command> {
        let mut command = Command::new(&self.file);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            if self.verbatim {
                for argument in &self.args {
                    command.raw_arg(argument);
                }
            } else {
                command.args(&self.args);
            }
            // No console window.
            command.creation_flags(0x0800_0000);
        }
        #[cfg(not(windows))]
        {
            let _ = self.verbatim;
            command.args(&self.args);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Its own group, so canceling also reaches what it starts.
            command.process_group(0);
            if let Some(name) = &self.argv0 {
                command.arg0(name);
            }
        }
        #[cfg(not(unix))]
        let _ = &self.argv0;
        if let Some(directory) = &self.cwd {
            // Otherwise the error would look like a missing program.
            if !directory.is_dir() {
                return Err(io::ErrorKind::NotFound.into());
            }
            command.current_dir(directory);
        }
        command.env_clear().envs(&self.env);
        let pipe = |pipe: &Pipe| -> io::Result<Stdio> {
            Ok(match pipe {
                Pipe::Kind(kind) => match kind.as_str() {
                    "pipe" => Stdio::piped(),
                    "inherit" => Stdio::inherit(),
                    _ => Stdio::null(),
                },
                Pipe::Descriptor(id) => files
                    .get(id)
                    .ok_or(io::ErrorKind::InvalidInput)?
                    .try_clone()?
                    .into(),
            })
        };
        command
            .stdin(pipe(&self.stdio[0])?)
            .stdout(pipe(&self.stdio[1])?)
            .stderr(pipe(&self.stdio[2])?);
        Ok(command)
    }
}

fn parse(spec: &str) -> io::Result<Spec> {
    serde_json::from_str(spec).map_err(io::Error::other)
}

fn status(status: ExitStatus) -> (Option<i32>, Option<i32>) {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        (status.code(), status.signal())
    }
    #[cfg(not(unix))]
    {
        (status.code(), None)
    }
}

pub fn signal_number(name: &str) -> i32 {
    if let Ok(number) = name.parse() {
        return number;
    }
    #[cfg(unix)]
    match name {
        "SIGHUP" => return libc::SIGHUP,
        "SIGINT" => return libc::SIGINT,
        "SIGQUIT" => return libc::SIGQUIT,
        "SIGKILL" => return libc::SIGKILL,
        "SIGUSR1" => return libc::SIGUSR1,
        "SIGUSR2" => return libc::SIGUSR2,
        "SIGSTOP" => return libc::SIGSTOP,
        "SIGCONT" => return libc::SIGCONT,
        _ => {}
    }
    15
}

fn signal(child: &SharedChild, number: i32) -> bool {
    #[cfg(unix)]
    {
        use shared_child::unix::SharedChildExt;
        // Checks for an exit first, so the number can't belong to another process by now.
        matches!(child.try_wait(), Ok(None)) && child.send_signal(number).is_ok()
    }
    #[cfg(not(unix))]
    {
        let running = matches!(child.try_wait(), Ok(None));
        running && (number == 0 || child.kill().is_ok())
    }
}

fn kill_group(child: &SharedChild) {
    if !matches!(child.try_wait(), Ok(None)) {
        return;
    }
    #[cfg(unix)]
    // SAFETY: the child still runs and leads its own process group.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}

struct Running {
    child: Arc<SharedChild>,
    input: Option<mpsc::Sender<Vec<u8>>>,
}

/// The children one runtime started.
#[derive(Default)]
pub struct Children(RefCell<HashMap<u32, Running>>);

impl Children {
    /// Returns the process number.
    pub fn spawn(
        &self,
        spec: &str,
        files: &HashMap<u32, File>,
        emitter: Emitter,
    ) -> io::Result<u32> {
        let child = Arc::new(SharedChild::spawn(&mut parse(spec)?.command(files)?)?);
        let id = emitter.id;
        let pid = child.id();
        let input = child.take_stdin().map(|mut stdin| {
            let (sender, parts) = mpsc::channel::<Vec<u8>>();
            let emitter = emitter.clone();
            thread::spawn(move || {
                for part in parts {
                    let payload = match stdin.write_all(&part).and_then(|()| stdin.flush()) {
                        Ok(()) => Payload::None,
                        Err(error) => Payload::Text(error_json(
                            &format!("write EPIPE: {error}"),
                            Some("EPIPE"),
                        )),
                    };
                    emitter.send("stdin", payload);
                }
            });
            sender
        });
        if let Some(stdout) = child.take_stdout() {
            forward(stdout, emitter.clone(), "stdout", "stdoutEnd");
        }
        if let Some(stderr) = child.take_stderr() {
            forward(stderr, emitter.clone(), "stderr", "stderrEnd");
        }
        let waiting = child.clone();
        thread::spawn(move || {
            let (code, signal) = waiting.wait().map(status).unwrap_or((Some(-1), None));
            let text = serde_json::json!({"code": code, "signal": signal}).to_string();
            emitter.send("exit", Payload::Text(text));
        });
        self.0.borrow_mut().insert(id, Running { child, input });
        Ok(pid)
    }

    pub fn write(&self, id: u32, bytes: Vec<u8>) {
        if let Some(input) = self.0.borrow().get(&id).and_then(|c| c.input.as_ref()) {
            let _ = input.send(bytes);
        }
    }

    pub fn close_input(&self, id: u32) {
        if let Some(running) = self.0.borrow_mut().get_mut(&id) {
            running.input = None;
        }
    }

    pub fn kill(&self, id: u32, number: i32) -> bool {
        let children = self.0.borrow();
        children
            .get(&id)
            .is_some_and(|running| signal(&running.child, number))
    }

    pub fn kill_pid(&self, pid: u32, number: i32) -> bool {
        let children = self.0.borrow();
        children
            .values()
            .find(|running| running.child.id() == pid)
            .is_some_and(|running| signal(&running.child, number))
    }

    pub fn kill_all(&self) {
        for running in self.0.borrow().values() {
            kill_group(&running.child);
        }
    }
}

fn forward(
    mut stream: impl Read + Send + 'static,
    emitter: Emitter,
    data: &'static str,
    end: &'static str,
) {
    thread::spawn(move || {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(size) => emitter.send(data, Payload::Bytes(buffer[..size].to_vec())),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        emitter.send(end, Payload::None);
    });
}

/// Most that `spawnSync` keeps of each output stream, as it holds all of it in memory.
const MAX_OUTPUT: u64 = 256 * 1024 * 1024;

pub struct Output {
    pub status: String,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Node's error for more output than it keeps.
fn too_much_output() -> io::Error {
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc::ENOBUFS);
    #[cfg(not(unix))]
    return io::Error::other("the output is too large");
}

/// Runs a child to its end. `timeout` is in milliseconds, 0 for none.
pub fn run(
    spec: &str,
    files: &HashMap<u32, File>,
    input: Option<Vec<u8>>,
    timeout: f64,
    canceled: &dyn Fn() -> bool,
) -> io::Result<Output> {
    let child = SharedChild::spawn(&mut parse(spec)?.command(files)?)?;
    let started = Instant::now();
    if let Some(mut stdin) = child.take_stdin()
        && let Some(input) = input
    {
        thread::spawn(move || stdin.write_all(&input));
    }
    let overflow = Arc::new(AtomicBool::new(false));
    let collect = |stream: Option<Box<dyn Read + Send>>| {
        let (sender, result) = mpsc::channel();
        let overflow = overflow.clone();
        thread::spawn(move || {
            let mut output = Vec::new();
            if let Some(stream) = stream {
                let _ = stream.take(MAX_OUTPUT + 1).read_to_end(&mut output);
                if output.len() as u64 > MAX_OUTPUT {
                    overflow.store(true, Ordering::Relaxed);
                    output = Vec::new();
                }
            }
            let _ = sender.send(output);
        });
        result
    };
    let stdout = collect(child.take_stdout().map(|s| Box::new(s) as _));
    let stderr = collect(child.take_stderr().map(|s| Box::new(s) as _));
    let expired = || timeout > 0.0 && started.elapsed().as_secs_f64() * 1000.0 >= timeout;
    let mut timed_out = false;
    let exit = loop {
        if let Some(exit) = child.wait_timeout(Duration::from_millis(20))? {
            break exit;
        }
        timed_out = expired();
        if timed_out || canceled() || overflow.load(Ordering::Relaxed) {
            kill_group(&child);
            break child.wait()?;
        }
    };
    let (code, signal) = status(exit);
    // A background grandchild may keep the pipes open, so don't wait past the timeout for it.
    let mut read = |result: mpsc::Receiver<Vec<u8>>| {
        loop {
            match result.recv_timeout(Duration::from_millis(50)) {
                Ok(output) => return output,
                Err(mpsc::RecvTimeoutError::Timeout) if !timed_out && !canceled() => {
                    timed_out = expired();
                }
                Err(_) => return Vec::new(),
            }
        }
    };
    let (stdout, stderr) = (read(stdout), read(stderr));
    if overflow.load(Ordering::Relaxed) {
        return Err(too_much_output());
    }
    Ok(Output {
        status: serde_json::json!({
            "pid": child.id(), "code": code, "signal": signal, "timedOut": timed_out,
        })
        .to_string(),
        stdout,
        stderr,
    })
}
