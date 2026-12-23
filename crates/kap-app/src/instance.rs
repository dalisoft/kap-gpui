//! One Kap per data folder. A lock file decides who is first; later launches hand their files and
//! URLs over a local socket and exit.
use async_channel::{Receiver, Sender};
use interprocess::local_socket::{ListenerOptions, Name, Stream, prelude::*};
use std::{
    fs::{File, TryLockError},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    time::Duration,
};

/// Arguments of one launch: absolute file paths and URLs. Empty when started without any.
pub type Request = Vec<String>;

const MAX_REQUEST: u64 = 1 << 20;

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
    let lock = File::create(dir.join("instance.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            forward(dir, request)?;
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

fn socket_name(dir: &Path) -> io::Result<Name<'static>> {
    let mut hasher = DefaultHasher::new();
    dir.hash(&mut hasher);
    let id = format!("kap-{:016x}", hasher.finish());
    #[cfg(windows)]
    return id.to_ns_name::<interprocess::local_socket::GenericNamespaced>();
    #[cfg(unix)]
    {
        // Socket paths are limited to about 100 bytes, so long folders fall back to a hash.
        let local = dir.join("kap.sock");
        let path = if local.as_os_str().len() < 100 {
            local
        } else {
            std::env::temp_dir().join(id)
        };
        path.to_fs_name::<interprocess::local_socket::GenericFilePath>()
    }
}

fn listen(dir: &Path, sender: Sender<Request>) -> io::Result<()> {
    // The lock is ours, so a leftover socket belongs to a crashed instance.
    let listener = ListenerOptions::new()
        .name(socket_name(dir)?)
        .try_overwrite(true)
        .create_sync()?;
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
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.by_ref().take(MAX_REQUEST).read_line(&mut line)?;
    let request = serde_json::from_str(&line)?;
    reader.get_mut().write_all(b"ok\n")?;
    Ok(request)
}

fn forward(dir: &Path, request: &Request) -> io::Result<()> {
    let mut attempts = 0;
    let stream = loop {
        match Stream::connect(socket_name(dir)?) {
            Ok(stream) => break stream,
            // The first instance may still be starting.
            Err(_) if attempts < 20 => {
                attempts += 1;
                std::thread::sleep(Duration::from_millis(100));
            }
            Err(error) => return Err(error),
        }
    };
    let mut reader = BufReader::new(stream);
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    reader.get_mut().write_all(line.as_bytes())?;
    line.clear();
    reader.read_line(&mut line)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
