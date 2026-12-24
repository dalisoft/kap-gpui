//! One Kap per data folder. A lock file decides who is first; later launches hand their files and
//! URLs over a local socket and exit. The requests can carry secrets, such as the codes in
//! `kap://` links, so both ends make sure that the other one is the same user.
use async_channel::{Receiver, Sender};
use interprocess::local_socket::{ListenerOptions, Name, Stream, prelude::*};
use std::{
    fs::{File, TryLockError},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    sync::mpsc,
    time::Duration,
};

/// Arguments of one launch: absolute file paths and URLs. Empty when started without any.
pub type Request = Vec<String>;

const MAX_REQUEST: u64 = 1 << 20;
/// How long a later launch waits for the first one, which may hang.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

pub enum Instance {
    First {
        requests: Receiver<Request>,
        sender: Sender<Request>,
        /// Keeps the lock for the life of the process.
        lock: Option<File>,
    },
    /// Another Kap accepted the request.
    Forwarded,
}

pub fn acquire(dir: &Path, request: &Request) -> io::Result<Instance> {
    let (sender, requests) = async_channel::unbounded();
    std::fs::create_dir_all(dir)?;
    // Not truncated: nothing is written, and the file may be a link to something else.
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("instance.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            forward_within(REPLY_TIMEOUT, dir, request)?;
            return Ok(Instance::Forwarded);
        }
        // Some network file systems have no locks. Two instances are better than none.
        Err(TryLockError::Error(error)) => {
            log::warn!("Could not lock the data folder: {error}");
            return Ok(Instance::First {
                requests,
                sender,
                lock: None,
            });
        }
    }
    if let Err(error) = listen(dir, sender.clone()) {
        log::warn!("Later launches can't reach this one: {error}");
    }
    Ok(Instance::First {
        requests,
        sender,
        lock: Some(lock),
    })
}

pub enum Former {
    Nothing,
    Moved,
    /// A Kap that still uses the folder.
    Running,
}

/// Moves the data folder of version 4.0.0, unless there already is a new one.
pub fn move_former(former: &Path, dir: &Path) -> io::Result<Former> {
    if dir.exists() || !former.is_dir() {
        return Ok(Former::Nothing);
    }
    // Closed before the move, which Windows otherwise refuses.
    if let Ok(lock) = File::options()
        .write(true)
        .open(former.join("instance.lock"))
        && matches!(lock.try_lock(), Err(TryLockError::WouldBlock))
    {
        return Ok(Former::Running);
    }
    std::fs::rename(former, dir)?;
    Ok(Former::Moved)
}

/// A name for the data folder's socket or pipe, where the folder itself can't hold it.
fn id(dir: &Path) -> String {
    let mut hasher = DefaultHasher::new();
    dir.hash(&mut hasher);
    format!("kap-{:016x}", hasher.finish())
}

#[cfg(unix)]
mod os {
    use super::*;
    use interprocess::local_socket::{GenericFilePath, Listener};
    use std::{
        fs, io,
        os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        path::PathBuf,
    };

    /// Socket paths are limited to about 100 bytes.
    const MAX_PATH: usize = 100;

    fn user() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    /// Fails unless `folder` is a real folder of `user` that nobody else can enter.
    pub fn check_private(folder: &Path, user: u32) -> io::Result<()> {
        let found = fs::symlink_metadata(folder)?;
        if found.is_dir() && found.uid() == user && found.mode() & 0o077 == 0 {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} is not a private folder of this user", folder.display()),
        ))
    }

    pub fn private_folder(folder: &Path, user: u32) -> io::Result<()> {
        match fs::DirBuilder::new().mode(0o700).create(folder) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => check_private(folder, user),
        }
    }

    pub fn socket_path(dir: &Path) -> io::Result<PathBuf> {
        let local = dir.join("kap.sock");
        if local.as_os_str().len() < MAX_PATH {
            return Ok(local);
        }
        // The temporary folder is shared, so the socket goes into a folder only this user can
        // enter. Someone else could have made it first.
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute() && check_private(folder, user()).is_ok());
        let folder = match runtime {
            Some(folder) => folder,
            None => {
                let folder = std::env::temp_dir().join(format!("kap-{}", user()));
                private_folder(&folder, user())?;
                folder
            }
        };
        Ok(folder.join(id(dir)))
    }

    pub fn socket_name(dir: &Path) -> io::Result<Name<'static>> {
        socket_path(dir)?.to_fs_name::<GenericFilePath>()
    }

    pub fn listener(dir: &Path) -> io::Result<Listener> {
        let path = socket_path(dir)?;
        // The lock is ours, so a socket left here belongs to a crashed instance.
        match fs::symlink_metadata(&path) {
            Ok(found) if found.file_type().is_socket() && found.uid() == user() => {
                fs::remove_file(&path)?;
            }
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} is in the way", path.display()),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let listener = ListenerOptions::new()
            .name(path.as_path().to_fs_name::<GenericFilePath>()?)
            .create_sync()?;
        // Whatever the umask says. Until then, `check_peer` keeps others out.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }

    /// Fails unless the other end of the socket runs as `user`.
    pub fn check_user(stream: &Stream, user: u32) -> io::Result<()> {
        match stream.peer_creds()?.euid() {
            Some(peer) if peer != user => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("the other end of the socket belongs to user {peer}"),
            )),
            // Where the system can't tell, the permissions of the socket have to do.
            _ => Ok(()),
        }
    }

    pub fn check_peer(stream: &Stream) -> io::Result<()> {
        check_user(stream, user())
    }
}

/// Named pipes are visible to every user. Windows lets anyone read them by default, and whoever
/// creates a name first owns it.
#[cfg(windows)]
mod os {
    use super::*;
    use interprocess::{
        local_socket::{GenericNamespaced, Listener},
        os::windows::{
            local_socket::ListenerOptionsExt as _, security_descriptor::SecurityDescriptor,
        },
    };
    use widestring::U16CString;
    use windows::{
        Win32::{
            Foundation::{HANDLE, HLOCAL, LocalFree},
            Security::{
                Authorization::ConvertSidToStringSidW, GetTokenInformation, TOKEN_QUERY,
                TOKEN_USER, TokenUser,
            },
            System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        core::{Owned, PWSTR},
    };

    /// The security identifier of the user that a process runs as.
    fn user(process: u32) -> io::Result<String> {
        // SAFETY: the handles are closed by `Owned`, the buffer is aligned for and at least as
        // large as what the system writes, and the string is freed as documented.
        unsafe {
            let process = Owned::new(OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                process,
            )?);
            let mut token = HANDLE::default();
            OpenProcessToken(*process, TOKEN_QUERY, &mut token)?;
            let token = Owned::new(token);
            // A `TOKEN_USER` and its identifier take at most 84 bytes.
            let mut buffer = [0u64; 32];
            let mut length = 0;
            GetTokenInformation(
                *token,
                TokenUser,
                Some(buffer.as_mut_ptr().cast()),
                size_of_val(&buffer) as u32,
                &mut length,
            )?;
            let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let mut text = PWSTR::null();
            ConvertSidToStringSidW(sid, &mut text)?;
            let user = text.to_string();
            LocalFree(Some(HLOCAL(text.0.cast())));
            user.map_err(io::Error::other)
        }
    }

    pub fn socket_name(dir: &Path) -> io::Result<Name<'static>> {
        id(dir).to_ns_name::<GenericNamespaced>()
    }

    /// Fails when the name is taken, and lets only this user connect.
    pub fn listener(dir: &Path) -> io::Result<Listener> {
        let rules = format!("D:P(A;;GA;;;{})", user(std::process::id())?);
        let rules = U16CString::from_str(rules).map_err(io::Error::other)?;
        ListenerOptions::new()
            .name(socket_name(dir)?)
            .security_descriptor(SecurityDescriptor::deserialize(&rules)?)
            .create_sync()
    }

    /// Fails unless the other end of the pipe runs as this user.
    pub fn check_peer(stream: &Stream) -> io::Result<()> {
        let peer = stream
            .peer_creds()?
            .pid()
            .ok_or_else(|| io::Error::other("the other end of the pipe is unknown"))?;
        if user(peer)? == user(std::process::id())? {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the other end of the pipe belongs to another user",
            ))
        }
    }
}

fn listen(dir: &Path, sender: Sender<Request>) -> io::Result<()> {
    let listener = os::listener(dir)?;
    std::thread::Builder::new()
        .name("instance".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                let sender = sender.clone();
                // A silent client must not block the next one.
                std::thread::spawn(move || match receive(stream) {
                    Ok(request) => _ = sender.send_blocking(request),
                    Err(error) => log::warn!("Ignored a launch request: {error}"),
                });
            }
        })?;
    Ok(())
}

fn receive(stream: Stream) -> io::Result<Request> {
    os::check_peer(&stream)?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.by_ref().take(MAX_REQUEST).read_line(&mut line)?;
    let request = serde_json::from_str(&line)?;
    reader.get_mut().write_all(b"ok\n")?;
    Ok(request)
}

/// [`forward`] on its own thread, because pipes have no timeouts. A thread that is still waiting
/// ends with the process.
fn forward_within(limit: Duration, dir: &Path, request: &Request) -> io::Result<()> {
    let (done, result) = mpsc::channel();
    let (dir, request) = (dir.to_path_buf(), request.clone());
    std::thread::Builder::new()
        .name("forward".into())
        .spawn(move || _ = done.send(forward(&dir, &request)))?;
    result.recv_timeout(limit).unwrap_or_else(|_| {
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("it did not answer within {} seconds", limit.as_secs()),
        ))
    })
}

fn forward(dir: &Path, request: &Request) -> io::Result<()> {
    let mut attempts = 0;
    let stream = loop {
        match Stream::connect(os::socket_name(dir)?) {
            Ok(stream) => break stream,
            // The first instance may still be starting.
            Err(_) if attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error),
        }
    };
    // Before anything is sent: someone else may be listening under this name.
    os::check_peer(&stream)?;
    let mut reader = BufReader::new(stream);
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    reader.get_mut().write_all(line.as_bytes())?;
    line.clear();
    reader.read_line(&mut line)?;
    if line == "ok\n" {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "it did not accept the request",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn former_data_is_moved_once_and_never_while_in_use() {
        let parent = tempfile::tempdir().unwrap();
        let (former, dir) = (parent.path().join("former"), parent.path().join("new"));
        let move_it = || move_former(&former, &dir).unwrap();
        assert!(matches!(move_it(), Former::Nothing));

        std::fs::create_dir(&former).unwrap();
        std::fs::write(former.join("settings.json"), "old").unwrap();
        let running = acquire(&former, &vec![]).unwrap();
        assert!(matches!(move_it(), Former::Running));
        assert!(!dir.exists());

        // Without a listener, which would keep the folder in use.
        drop(running);
        std::fs::remove_dir_all(&former).ok();
        std::fs::create_dir_all(&former).unwrap();
        std::fs::write(former.join("settings.json"), "old").unwrap();
        assert!(matches!(move_it(), Former::Moved));
        assert!(!former.exists());

        // The new data stays, even if the former version ran again.
        std::fs::create_dir(&former).unwrap();
        assert!(matches!(move_it(), Former::Nothing));
        assert_eq!(std::fs::read(dir.join("settings.json")).unwrap(), b"old");
    }

    #[test]
    fn later_launches_are_forwarded() {
        let dir = tempfile::tempdir().unwrap();
        // Left behind by a crash.
        std::fs::write(dir.path().join("instance.lock"), "").unwrap();
        let Instance::First {
            requests,
            lock: Some(_lock),
            ..
        } = acquire(dir.path(), &vec![]).unwrap()
        else {
            panic!("the first launch owns the folder");
        };
        let request = vec!["/tmp/a video.mp4".to_string(), "kap://plugins/x".into()];
        assert!(matches!(
            acquire(dir.path(), &request).unwrap(),
            Instance::Forwarded
        ));
        assert_eq!(requests.recv_blocking().unwrap(), request);
    }

    #[test]
    fn a_stuck_first_instance_is_given_up_on() {
        let dir = tempfile::tempdir().unwrap();
        // Accepts connections but never reads or answers them.
        let _listener = os::listener(dir.path()).unwrap();
        let limit = Duration::from_millis(200);
        let error = forward_within(limit, dir.path(), &vec![]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_request_without_a_reply_fails() {
        let dir = tempfile::tempdir().unwrap();
        let listener = os::listener(dir.path()).unwrap();
        let server = std::thread::spawn(move || {
            let mut reader = BufReader::new(listener.accept().unwrap());
            reader.read_line(&mut String::new()).unwrap();
        });
        let limit = Duration::from_secs(5);
        let error = forward_within(limit, dir.path(), &vec![]).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::ConnectionAborted);
        server.join().unwrap();
    }

    #[cfg(unix)]
    mod unix {
        use super::*;
        use std::{
            fs,
            os::unix::fs::{MetadataExt, PermissionsExt, symlink},
        };

        fn mode(path: &Path) -> u32 {
            fs::symlink_metadata(path).unwrap().mode() & 0o777
        }

        fn me() -> u32 {
            rustix::process::geteuid().as_raw()
        }

        #[test]
        fn only_this_user_can_use_the_socket() {
            let dir = tempfile::tempdir().unwrap();
            let _listener = os::listener(dir.path()).unwrap();
            let path = dir.path().join("kap.sock");
            assert_eq!(mode(&path), 0o600);
            let stream = Stream::connect(os::socket_name(dir.path()).unwrap()).unwrap();
            os::check_user(&stream, me()).unwrap();
            let refused = os::check_user(&stream, me() + 1).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        }

        #[test]
        fn leftovers_are_replaced_only_when_they_are_sockets() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("kap.sock");
            let target = dir.path().join("notes");
            fs::write(&target, "mine").unwrap();
            symlink(&target, &path).unwrap();
            assert!(os::listener(dir.path()).is_err());
            assert_eq!(fs::read_to_string(&target).unwrap(), "mine");
            fs::remove_file(&path).unwrap();
            // Dropping a listener of the standard library leaves its socket behind.
            drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
            os::listener(dir.path()).unwrap();
        }

        #[test]
        fn shared_folders_are_refused() {
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path().join("kap");
            os::private_folder(&folder, me()).unwrap();
            assert_eq!(mode(&folder), 0o700);
            os::private_folder(&folder, me()).unwrap();
            assert!(os::check_private(&folder, me() + 1).is_err());
            let link = dir.path().join("link");
            symlink(&folder, &link).unwrap();
            assert!(os::private_folder(&link, me()).is_err());
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
            assert!(os::private_folder(&folder, me()).is_err());
        }

        #[test]
        fn long_folders_get_a_private_socket_elsewhere() {
            let dir = tempfile::tempdir().unwrap();
            let long = dir.path().join("x".repeat(100));
            let path = os::socket_path(&long).unwrap();
            assert!(!path.starts_with(&long));
            os::check_private(path.parent().unwrap(), me()).unwrap();
        }
    }
}
