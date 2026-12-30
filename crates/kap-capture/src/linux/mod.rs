//! Linux: X11 is recorded by ffmpeg, Wayland through the desktop portal and GStreamer.

mod audio;
mod wayland;
mod x11;

use crate::*;
use std::{
    io,
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::Path,
    process::{Child, Command},
    sync::{OnceLock, mpsc},
};

pub use audio::audio_inputs;

/// The same rule GPUI uses to pick its backend.
fn is_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|display| !display.is_empty())
}

pub fn capabilities() -> Capabilities {
    let x11 = !is_wayland();
    Capabilities {
        region_selection: x11,
        window_list: x11,
        highlight_clicks: false,
        record_keys: false,
        pause: true,
    }
}

/// X11 has no permissions, and on Wayland the portal asks for every recording.
pub fn permission() -> Permission {
    Permission::Granted
}

pub fn request_permission() -> Permission {
    Permission::Granted
}

pub fn open_permission_settings() -> Result<()> {
    Ok(())
}

/// On Wayland this lists what Xwayland reports, for information only: the portal picks the
/// display to record and `CaptureOptions::display_id` is ignored.
pub fn displays() -> Result<Vec<Display>> {
    if is_wayland() && std::env::var_os("DISPLAY").is_none() {
        return Ok(Vec::new());
    }
    x11::displays()
}

pub fn windows() -> Result<Vec<WindowInfo>> {
    if is_wayland() {
        return Ok(Vec::new());
    }
    x11::windows()
}

pub fn start(options: CaptureOptions) -> Result<Box<dyn Recording>> {
    start_with(options, &kap_core::ffmpeg::ffmpeg_path()?)
}

fn start_with(options: CaptureOptions, ffmpeg: &Path) -> Result<Box<dyn Recording>> {
    if is_wayland() {
        wayland::start(options, ffmpeg)
    } else {
        x11::start(options, ffmpeg)
    }
}

/// Starts a child that the kernel kills when Kap dies. `fd` stays open in it.
///
/// The kernel sends the "parent died" signal when the *thread* that started the child ends, not
/// the process. Callers come from thread pools, so one thread that never ends starts them all.
pub(crate) fn spawn(command: Command, fd: Option<OwnedFd>) -> io::Result<Child> {
    type Job = (Command, Option<OwnedFd>, mpsc::Sender<io::Result<Child>>);
    static SPAWNER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

    let spawner = SPAWNER.get_or_init(|| {
        let (jobs, queue) = mpsc::channel::<Job>();
        std::thread::spawn(move || {
            for (command, fd, reply) in queue {
                let _ = reply.send(spawn_here(command, fd));
            }
        });
        jobs
    });
    let (reply, result) = mpsc::channel();
    let gone = || io::Error::other("the process starter is gone");
    spawner.send((command, fd, reply)).map_err(|_| gone())?;
    result.recv().map_err(|_| gone())?
}

fn spawn_here(mut command: Command, fd: Option<OwnedFd>) -> io::Result<Child> {
    // Ctrl+C in a terminal should reach Kap only, which then finalizes the recording.
    command.process_group(0);
    let parent = std::process::id() as libc::pid_t;
    let raw_fd = fd.as_ref().map(AsRawFd::as_raw_fd);
    // SAFETY: only async-signal-safe calls between fork and exec, and no allocation.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
                return Err(io::Error::last_os_error());
            }
            // Kap may have died before the line above.
            if libc::getppid() != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            // Cleared after the fork, so no other child can inherit the descriptor.
            if let Some(fd) = raw_fd
                && libc::fcntl(fd, libc::F_SETFD, 0) == -1
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command.spawn()
}

#[cfg(test)]
mod tests;
