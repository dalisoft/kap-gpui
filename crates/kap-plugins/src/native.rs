//! The Rust functions behind `kap.native`.

use crate::{
    compile::ImportKind,
    config, http, js,
    resolve::{self, Resolved},
    runtime::{self, State},
};
use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig, general_purpose},
};
use hmac::{Hmac, KeyInit, Mac};
use rquickjs::{Ctx, Exception, Function, Object, Result, TypedArray, Value, function::Opt};
use sha2::Digest;
use std::{
    fs,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    rc::Rc,
};

type Bytes<'js> = TypedArray<'js, u8>;

/// Copies the bytes, as JavaScript may change or detach them later.
fn copy(bytes: &Bytes<'_>) -> Vec<u8> {
    // SAFETY: the slice is copied before any JavaScript runs again.
    unsafe { bytes.as_bytes() }
        .map(<[u8]>::to_vec)
        .unwrap_or_default()
}

/// Throws an `Error` with extra properties.
fn throw<'js>(ctx: &Ctx<'js>, message: &str, properties: &[(&str, &str)]) -> rquickjs::Error {
    let error = match Exception::from_message(ctx.clone(), message) {
        Ok(error) => error,
        Err(error) => return error,
    };
    for (name, value) in properties {
        if let Err(error) = error.as_object().set(*name, *value) {
            return error;
        }
    }
    error.throw()
}

pub fn evaluate<'js, T: rquickjs::FromJs<'js>>(
    ctx: &Ctx<'js>,
    source: &str,
    name: &str,
) -> Result<T> {
    let mut options = rquickjs::context::EvalOptions::default();
    options.global = true;
    options.strict = false;
    options.filename = Some(name.to_owned());
    ctx.eval_with_options(source, options)
}

/// Node's code, number and text for an I/O error.
fn describe(error: &io::Error) -> (&'static str, i32, &'static str) {
    use io::ErrorKind as K;
    #[cfg(unix)]
    match error.raw_os_error() {
        Some(libc::EPERM) => return ("EPERM", 1, "operation not permitted"),
        Some(libc::ENOBUFS) => return ("ENOBUFS", 105, "no buffer space available"),
        Some(libc::ELOOP) => return ("ELOOP", 40, "too many symbolic links encountered"),
        Some(libc::EMFILE) => return ("EMFILE", 24, "too many open files"),
        Some(libc::EBADF) => return ("EBADF", 9, "bad file descriptor"),
        _ => {}
    }
    match error.kind() {
        K::NotFound => ("ENOENT", 2, "no such file or directory"),
        K::PermissionDenied => ("EACCES", 13, "permission denied"),
        K::AlreadyExists => ("EEXIST", 17, "file already exists"),
        K::NotADirectory => ("ENOTDIR", 20, "not a directory"),
        K::IsADirectory => ("EISDIR", 21, "illegal operation on a directory"),
        K::DirectoryNotEmpty => ("ENOTEMPTY", 39, "directory not empty"),
        K::InvalidInput => ("EINVAL", 22, "invalid argument"),
        K::StorageFull => ("ENOSPC", 28, "no space left on device"),
        K::ReadOnlyFilesystem => ("EROFS", 30, "read-only file system"),
        K::CrossesDevices => ("EXDEV", 18, "cross-device link not permitted"),
        K::BrokenPipe => ("EPIPE", 32, "broken pipe"),
        _ => ("EIO", 5, "i/o error"),
    }
}

fn throw_io(
    ctx: &Ctx<'_>,
    error: &io::Error,
    syscall: &str,
    path: Option<&str>,
) -> rquickjs::Error {
    let (code, number, text) = describe(error);
    let text = if code == "EIO" {
        error.to_string()
    } else {
        text.to_owned()
    };
    let mut message = format!("{code}: {text}, {syscall}");
    if let Some(path) = path {
        message.push_str(&format!(" '{path}'"));
    }
    let thrown = match Exception::from_message(ctx.clone(), &message) {
        Ok(thrown) => thrown,
        Err(error) => return error,
    };
    let object = thrown.as_object();
    let set = || -> Result<()> {
        object.set("errno", -number)?;
        object.set("code", code)?;
        object.set("syscall", syscall)?;
        if let Some(path) = path {
            object.set("path", path)?;
        }
        Ok(())
    };
    match set() {
        Ok(()) => thrown.throw(),
        Err(error) => error,
    }
}

/// Like Node: takes both alphabets, ignores padding, whitespace and other characters.
fn base64_decode(text: &str) -> Vec<u8> {
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new()
            .with_decode_allow_trailing_bits(true)
            .with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let mut clean: Vec<u8> = text
        .bytes()
        .take_while(|byte| *byte != b'=')
        .filter_map(|byte| match byte {
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            b'+' | b'/' => Some(byte),
            _ => byte.is_ascii_alphanumeric().then_some(byte),
        })
        .collect();
    if clean.len() % 4 == 1 {
        clean.pop();
    }
    LENIENT.decode(clean).unwrap_or_default()
}

macro_rules! hashers {
    ($($name:literal => $variant:ident, $keyed:ident, $hash:ty;)*) => {
        #[derive(Clone)]
        pub enum Hasher {
            $($variant(Box<$hash>), $keyed(Box<Hmac<$hash>>),)*
        }

        impl Hasher {
            fn new(name: &str, key: Option<&[u8]>) -> Option<Self> {
                Some(match (name, key) {
                    $(
                        ($name, None) => Self::$variant(Box::default()),
                        ($name, Some(key)) => {
                            Self::$keyed(Box::new(<Hmac<$hash>>::new_from_slice(key).ok()?))
                        }
                    )*
                    _ => return None,
                })
            }

            fn update(&mut self, data: &[u8]) {
                match self {
                    $(
                        Self::$variant(hash) => Digest::update(hash.as_mut(), data),
                        Self::$keyed(hash) => Mac::update(hash.as_mut(), data),
                    )*
                }
            }

            fn finish(self) -> Vec<u8> {
                match self {
                    $(
                        Self::$variant(hash) => hash.finalize().to_vec(),
                        Self::$keyed(hash) => hash.finalize().into_bytes().to_vec(),
                    )*
                }
            }
        }
    };
}

hashers! {
    "md5" => Md5, HmacMd5, md5::Md5;
    "sha1" => Sha1, HmacSha1, sha1::Sha1;
    "sha224" => Sha224, HmacSha224, sha2::Sha224;
    "sha256" => Sha256, HmacSha256, sha2::Sha256;
    "sha384" => Sha384, HmacSha384, sha2::Sha384;
    "sha512" => Sha512, HmacSha512, sha2::Sha512;
}

fn pbkdf2(name: &str, password: &[u8], salt: &[u8], rounds: u32, length: usize) -> Option<Vec<u8>> {
    let keyed = Hasher::new(name, Some(password))?;
    let mut output = Vec::with_capacity(length);
    let mut index = 1u32;
    while output.len() < length {
        let mut hasher = keyed.clone();
        hasher.update(salt);
        hasher.update(&index.to_be_bytes());
        let mut last = hasher.finish();
        let mut block = last.clone();
        for _ in 1..rounds {
            let mut hasher = keyed.clone();
            hasher.update(&last);
            last = hasher.finish();
            for (byte, next) in block.iter_mut().zip(&last) {
                *byte ^= next;
            }
        }
        output.extend(block);
        index += 1;
    }
    output.truncate(length);
    Some(output)
}

/// Fails with `FileTooLarge` instead of producing more than `limit` bytes: a few kilobytes can unpack
/// to gigabytes, which the memory limit of the JavaScript heap doesn't cover.
fn zlib(operation: &str, data: &[u8], level: u32, limit: u64) -> io::Result<Vec<u8>> {
    use flate2::{Compression, read};
    let level = Compression::new(level.min(9));
    // Whether a "deflate" body has its zlib header varies between servers.
    let is_zlib = |data: &[u8]| {
        data.len() > 1
            && data[0] & 0x0f == 8
            && (u16::from(data[0]) << 8 | u16::from(data[1])) % 31 == 0
    };
    let mut reader: Box<dyn Read + '_> = match operation {
        "gzip" => Box::new(read::GzEncoder::new(data, level)),
        "deflate" => Box::new(read::ZlibEncoder::new(data, level)),
        "deflateRaw" => Box::new(read::DeflateEncoder::new(data, level)),
        "gunzip" => Box::new(read::MultiGzDecoder::new(data)),
        "inflate" => Box::new(read::ZlibDecoder::new(data)),
        "inflateRaw" => Box::new(read::DeflateDecoder::new(data)),
        "unzip" if data.starts_with(&[0x1f, 0x8b]) => Box::new(read::MultiGzDecoder::new(data)),
        "unzip" if is_zlib(data) => Box::new(read::ZlibDecoder::new(data)),
        "unzip" => Box::new(read::DeflateDecoder::new(data)),
        _ => return Err(io::Error::other("unknown operation")),
    };
    let mut output = Vec::new();
    reader.by_ref().take(limit).read_to_end(&mut output)?;
    if output.len() as u64 == limit && reader.read(&mut [0])? > 0 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(output)
}

fn url_parts(url: &url::Url) -> String {
    use url::quirks;
    serde_json::json!({
        "href": quirks::href(url),
        "origin": quirks::origin(url),
        "protocol": quirks::protocol(url),
        "username": quirks::username(url),
        "password": quirks::password(url),
        "host": quirks::host(url),
        "hostname": quirks::hostname(url),
        "port": quirks::port(url),
        "pathname": quirks::pathname(url),
        "search": quirks::search(url),
        "hash": quirks::hash(url),
    })
    .to_string()
}

fn url_set(href: &str, name: &str, value: &str) -> Option<String> {
    use url::quirks;
    let mut url = url::Url::parse(href).ok()?;
    // Setters ignore invalid values, as in browsers.
    match name {
        "protocol" => quirks::set_protocol(&mut url, value).ok()?,
        "username" => quirks::set_username(&mut url, value).ok()?,
        "password" => quirks::set_password(&mut url, value).ok()?,
        "host" => quirks::set_host(&mut url, value).ok()?,
        "hostname" => quirks::set_hostname(&mut url, value).ok()?,
        "port" => quirks::set_port(&mut url, value).ok()?,
        "pathname" => quirks::set_pathname(&mut url, value),
        "search" => quirks::set_search(&mut url, value),
        "hash" => quirks::set_hash(&mut url, value),
        _ => return None,
    }
    Some(url_parts(&url))
}

fn metadata(data: &fs::Metadata) -> String {
    let millis = |time: io::Result<std::time::SystemTime>| {
        time.ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0.0, |time| time.as_secs_f64() * 1000.0)
    };
    #[cfg(unix)]
    let (mode, ino, dev, nlink, uid, gid, changed) = {
        use std::os::unix::fs::MetadataExt;
        (
            data.mode(),
            data.ino(),
            data.dev(),
            data.nlink(),
            data.uid(),
            data.gid(),
            data.ctime() as f64 * 1000.0 + data.ctime_nsec() as f64 / 1e6,
        )
    };
    #[cfg(not(unix))]
    let (mode, ino, dev, nlink, uid, gid, changed) = {
        let kind = if data.is_dir() {
            0o040_777
        } else if data.is_symlink() {
            0o120_777
        } else {
            0o100_666
        };
        (kind, 0, 0, 1, 0, 0, millis(data.modified()))
    };
    let modified = millis(data.modified());
    serde_json::json!({
        "dev": dev, "ino": ino, "mode": mode, "nlink": nlink, "uid": uid, "gid": gid, "rdev": 0,
        "size": data.len(), "blksize": 4096, "blocks": data.len().div_ceil(512),
        "atimeMs": millis(data.accessed()), "mtimeMs": modified, "ctimeMs": changed,
        "birthtimeMs": data.created().map_or(modified, |time| millis(Ok(time))),
    })
    .to_string()
}

fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))
    }
    #[cfg(not(unix))]
    {
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_readonly(mode & 0o200 == 0);
        fs::set_permissions(path, permissions)
    }
}

/// Operations with a path and up to one more text argument.
fn file_operation(name: &str, path: &str, argument: &str) -> io::Result<Option<String>> {
    let target = Path::new(path);
    let mode = argument.parse::<u32>().unwrap_or(0o777);
    let create = |recursive: bool| {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(recursive);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, mode);
        builder.create(target)
    };
    let text = |path: std::path::PathBuf| Some(path.to_string_lossy().into_owned());
    match name {
        "access" => {
            let data = fs::metadata(target)?;
            let _ = &data;
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                let path = std::ffi::CString::new(target.as_os_str().as_bytes())?;
                // SAFETY: `path` is a valid C string for the duration of the call.
                if unsafe { libc::access(path.as_ptr(), mode as i32 & 7) } != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            #[cfg(not(unix))]
            if mode & 2 != 0 && data.is_file() && data.permissions().readonly() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
        }
        "chmod" => set_mode(target, mode)?,
        "copyfile" => {
            fs::copy(target, argument)?;
        }
        "link" => fs::hard_link(target, argument)?,
        "lstat" => return Ok(Some(metadata(&fs::symlink_metadata(target)?))),
        "stat" => return Ok(Some(metadata(&fs::metadata(target)?))),
        "mkdir" => create(false)?,
        "mkdirp" => {
            let first = target
                .ancestors()
                .take_while(|path| !path.as_os_str().is_empty() && !path.exists())
                .last()
                .map(Path::to_owned);
            create(true)?;
            // Node returns the first directory it made.
            return Ok(first.and_then(text));
        }
        "readdir" => {
            let mut entries = Vec::new();
            for entry in fs::read_dir(target)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                let kind = if kind.is_dir() {
                    "directory"
                } else if kind.is_symlink() {
                    "link"
                } else {
                    "file"
                };
                entries.push((entry.file_name().to_string_lossy().into_owned(), kind));
            }
            entries.sort();
            return Ok(Some(serde_json::to_string(&entries)?));
        }
        "readlink" => return Ok(text(fs::read_link(target)?)),
        "realpath" => return Ok(text(resolve::canonicalize(target)?)),
        "rename" => fs::rename(target, argument)?,
        "rmdir" => fs::remove_dir(target)?,
        "rmrf" => {
            if fs::symlink_metadata(target)?.is_dir() {
                fs::remove_dir_all(target)?;
            } else {
                fs::remove_file(target)?;
            }
        }
        "symlink" => {
            // `path` is what the link contains, `argument` where it goes.
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, argument)?;
            #[cfg(windows)]
            if target.is_dir() {
                std::os::windows::fs::symlink_dir(target, argument)?;
            } else {
                std::os::windows::fs::symlink_file(target, argument)?;
            }
        }
        "unlink" => fs::remove_file(target)?,
        "utimes" => {
            let (accessed, modified): (f64, f64) = serde_json::from_str(argument)?;
            let time = |seconds: f64| {
                std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(seconds.max(0.0))
            };
            let times = fs::FileTimes::new()
                .set_accessed(time(accessed))
                .set_modified(time(modified));
            fs::File::options()
                .write(true)
                .open(target)?
                .set_times(times)?;
        }
        _ => return Err(io::Error::other("unknown operation")),
    }
    Ok(None)
}

fn open(path: &str, flag: &str, mode: u32) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    let plus = flag.contains('+');
    match flag.as_bytes().first() {
        Some(b'r') => options.read(true).write(plus),
        Some(b'w') => options.write(true).create(true).truncate(true).read(plus),
        Some(b'a') => options.append(true).create(true).read(plus),
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    if flag.contains('x') {
        options.create_new(true);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    #[cfg(not(unix))]
    let _ = mode;
    let file = options.open(path)?;
    // Rust opens directories for reading, Node's read() then fails.
    if file.metadata()?.is_dir() {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    Ok(file)
}

/// Builds the `kap.native` object.
pub fn create<'js>(ctx: &Ctx<'js>, state: &Rc<State>) -> Result<Object<'js>> {
    let object = Object::new(ctx.clone())?;
    object.set("info", runtime::info(&state.environment))?;

    macro_rules! define {
        ($name:literal, $function:expr) => {
            object.set($name, Function::new(ctx.clone(), $function)?)?;
        };
    }

    // Event loop and modules
    define!("now", {
        let state = state.clone();
        move || state.started.elapsed().as_secs_f64() * 1000.0
    });
    define!("settle", {
        let state = state.clone();
        move |ok: bool, text: String, canceled: bool| state.settle(ok, text, canceled)
    });
    define!("log", {
        let name = state.environment.name.clone();
        move |level: String, text: String| {
            let level = match level.as_str() {
                "error" => log::Level::Error,
                "warn" => log::Level::Warn,
                "debug" => log::Level::Debug,
                _ => log::Level::Info,
            };
            log::log!(target: "kap_plugins::console", level, "[{name}] {text}");
        }
    });
    define!("internalSource", |name: String| js::source(&name));
    define!("evalFunction", |ctx: Ctx<'js>,
                             code: String,
                             name: String| {
        evaluate::<Value>(&ctx, &code, &name)
    });
    define!("resolve", {
        let resolver = state.environment.resolver.clone();
        move |ctx: Ctx<'js>, from: String, specifier: String, import: bool| {
            let kind = if import {
                ImportKind::Import
            } else {
                ImportKind::Require
            };
            match resolver.resolve(Path::new(&from), &specifier, kind) {
                Ok(Resolved::File(path)) => Ok(path.to_string_lossy().into_owned()),
                Ok(Resolved::Builtin(name)) => Ok(format!("builtin:{name}")),
                Ok(Resolved::Unsupported(name)) => Err(throw(
                    &ctx,
                    &format!("The Node module '{name}' is not supported in Kap plugins"),
                    &[("code", "MODULE_NOT_FOUND")],
                )),
                Err(message) => Err(throw(&ctx, &message, &[("code", "MODULE_NOT_FOUND")])),
            }
        }
    });
    define!("compileFile", {
        let resolver = state.environment.resolver.clone();
        move |ctx: Ctx<'js>, path: String| -> Result<Object<'js>> {
            match resolver.compile(Path::new(&path)).as_ref() {
                Ok(compiled) => {
                    let result = Object::new(ctx)?;
                    result.set("code", compiled.code.as_str())?;
                    result.set("esm", compiled.esm)?;
                    result.set("typescript", compiled.typescript)?;
                    Ok(result)
                }
                Err(message) => Err(Exception::throw_syntax(&ctx, message)),
            }
        }
    });

    // Text and bytes
    define!("utf8Encode", |ctx: Ctx<'js>, text: String| {
        TypedArray::<u8>::new(ctx, text.into_bytes())
    });
    define!("encodingName", |label: String| {
        encoding_rs::Encoding::for_label(label.as_bytes())
            .map(|encoding| encoding.name().to_ascii_lowercase())
    });
    define!("decode", |label: String, bytes: Bytes<'js>, fatal: bool| {
        // SAFETY: no JavaScript runs while the slice is in use.
        let bytes = unsafe { bytes.as_bytes() }.unwrap_or_default();
        let encoding =
            encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
        let (text, errors) = encoding.decode_without_bom_handling(bytes);
        (!(fatal && errors)).then(|| text.into_owned())
    });
    define!("base64Encode", |bytes: Bytes<'js>, url: bool| {
        let bytes = copy(&bytes);
        if url {
            general_purpose::URL_SAFE_NO_PAD.encode(bytes)
        } else {
            general_purpose::STANDARD.encode(bytes)
        }
    });
    define!("base64Decode", |ctx: Ctx<'js>, text: String| {
        TypedArray::<u8>::new(ctx, base64_decode(&text))
    });
    define!("hexEncode", |bytes: Bytes<'js>| crate::hex(&copy(&bytes)));
    define!("hexDecode", |ctx: Ctx<'js>, text: String| {
        // Stops at the first invalid pair, as Node does.
        let bytes: Vec<u8> = text
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map_while(|pair| {
                let digit = |byte: u8| (byte as char).to_digit(16);
                Some((digit(pair[0])? * 16 + digit(pair[1])?) as u8)
            })
            .collect();
        TypedArray::<u8>::new(ctx, bytes)
    });

    // crypto and zlib
    define!("randomBytes", |ctx: Ctx<'js>, size: u32| {
        let mut bytes = vec![0; size as usize];
        match getrandom::fill(&mut bytes) {
            Ok(()) => TypedArray::<u8>::new(ctx, bytes),
            Err(error) => Err(throw(&ctx, &error.to_string(), &[])),
        }
    });
    define!("hashCreate", {
        let state = state.clone();
        move |ctx: Ctx<'js>, name: String, key: Opt<Option<Bytes<'js>>>| {
            let key = key.0.flatten().map(|key| copy(&key));
            let hasher = Hasher::new(&name, key.as_deref())
                .ok_or_else(|| throw(&ctx, "Digest method not supported", &[]))?;
            let id = state.next_id();
            state.hashes.borrow_mut().insert(id, hasher);
            Ok::<_, rquickjs::Error>(id)
        }
    });
    define!("hashUpdate", {
        let state = state.clone();
        move |id: u32, bytes: Bytes<'js>| {
            if let Some(hasher) = state.hashes.borrow_mut().get_mut(&id) {
                // SAFETY: no JavaScript runs while the slice is in use.
                hasher.update(unsafe { bytes.as_bytes() }.unwrap_or_default());
            }
        }
    });
    define!("hashDigest", {
        let state = state.clone();
        move |ctx: Ctx<'js>, id: u32| {
            let hasher = state.hashes.borrow_mut().remove(&id);
            TypedArray::<u8>::new(ctx, hasher.map(Hasher::finish).unwrap_or_default())
        }
    });
    define!("hashCopy", {
        let state = state.clone();
        move |id: u32| {
            let copy = state.hashes.borrow().get(&id).cloned()?;
            let id = state.next_id();
            state.hashes.borrow_mut().insert(id, copy);
            Some(id)
        }
    });
    define!("pbkdf2", |ctx: Ctx<'js>,
                       name: String,
                       password: Bytes<'js>,
                       salt: Bytes<'js>,
                       rounds: u32,
                       length: u32| {
        let output = pbkdf2(
            &name,
            &copy(&password),
            &copy(&salt),
            rounds,
            length as usize,
        );
        TypedArray::<u8>::new(ctx, output.unwrap_or_default())
    });
    define!("zlib", |ctx: Ctx<'js>,
                     operation: String,
                     bytes: Bytes<'js>,
                     level: u32,
                     limit: f64| {
        match zlib(&operation, &copy(&bytes), level, limit as u64) {
            Ok(output) => TypedArray::<u8>::new(ctx, output),
            Err(error) => {
                let (code, message) = match error.kind() {
                    io::ErrorKind::UnexpectedEof => ("Z_BUF_ERROR", error.to_string()),
                    io::ErrorKind::FileTooLarge => (
                        "ERR_BUFFER_TOO_LARGE",
                        format!("Cannot create a Buffer larger than {limit} bytes"),
                    ),
                    _ => ("Z_DATA_ERROR", error.to_string()),
                };
                Err(throw(&ctx, &message, &[("code", code)]))
            }
        }
    });

    // URLs
    define!("urlParse", |input: String, base: Opt<Option<String>>| {
        let url = match base.0.flatten() {
            Some(base) => url::Url::parse(&base).and_then(|base| base.join(&input)),
            None => url::Url::parse(&input),
        };
        url.ok().map(|url| url_parts(&url))
    });
    define!("urlSet", |href: String, name: String, value: String| {
        url_set(&href, &name, &value)
    });
    define!("formParse", |text: String| {
        let pairs: Vec<_> = url::form_urlencoded::parse(text.as_bytes()).collect();
        serde_json::to_string(&pairs).unwrap_or_default()
    });
    define!("formEncode", |pairs: String| {
        let pairs: Vec<(String, String)> = serde_json::from_str(&pairs).unwrap_or_default();
        url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish()
    });

    // Files
    define!("fs", |ctx: Ctx<'js>,
                   name: String,
                   path: String,
                   argument: Opt<String>| {
        file_operation(&name, &path, argument.0.as_deref().unwrap_or_default())
            .map_err(|error| throw_io(&ctx, &error, syscall(&name), Some(&path)))
    });
    define!("fsReadFile", |ctx: Ctx<'js>, path: String| {
        let bytes = open(&path, "r", 0)
            .and_then(|mut file| {
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                Ok(bytes)
            })
            .map_err(|error| throw_io(&ctx, &error, "open", Some(&path)))?;
        TypedArray::<u8>::new(ctx, bytes)
    });
    define!("fsOpen", {
        let state = state.clone();
        move |ctx: Ctx<'js>, path: String, flag: String, mode: u32| {
            let file = open(&path, &flag, mode)
                .map_err(|error| throw_io(&ctx, &error, "open", Some(&path)))?;
            // Above the numbers of the standard streams.
            let id = state.next_id() + 10;
            state.files.borrow_mut().insert(id, file);
            Ok::<_, rquickjs::Error>(id)
        }
    });
    define!("fsClose", {
        let state = state.clone();
        move |ctx: Ctx<'js>, fd: u32| match state.files.borrow_mut().remove(&fd) {
            Some(_) => Ok(()),
            None => Err(bad_descriptor(&ctx, "close")),
        }
    });
    define!("fsRead", {
        let state = state.clone();
        move |ctx: Ctx<'js>, fd: u32, length: u32, position: f64| {
            let mut files = state.files.borrow_mut();
            let file = files
                .get_mut(&fd)
                .ok_or_else(|| bad_descriptor(&ctx, "read"))?;
            let read = |file: &mut fs::File| -> io::Result<Vec<u8>> {
                let mut bytes = vec![0; length as usize];
                let size = at(file, position, |file| file.read(&mut bytes))?;
                bytes.truncate(size);
                Ok(bytes)
            };
            let bytes = read(file).map_err(|error| throw_io(&ctx, &error, "read", None))?;
            TypedArray::<u8>::new(ctx.clone(), bytes)
        }
    });
    define!("fsWrite", {
        let state = state.clone();
        move |ctx: Ctx<'js>, fd: u32, bytes: Bytes<'js>, position: f64| {
            let mut files = state.files.borrow_mut();
            let file = files
                .get_mut(&fd)
                .ok_or_else(|| bad_descriptor(&ctx, "write"))?;
            // SAFETY: no JavaScript runs while the slice is in use.
            let bytes = unsafe { bytes.as_bytes() }.unwrap_or_default();
            at(file, position, |file| file.write_all(bytes))
                .map_err(|error| throw_io(&ctx, &error, "write", None))
        }
    });
    define!("fsStat", {
        let state = state.clone();
        move |ctx: Ctx<'js>, fd: u32| {
            let files = state.files.borrow();
            let file = files
                .get(&fd)
                .ok_or_else(|| bad_descriptor(&ctx, "fstat"))?;
            file.metadata()
                .map(|data| metadata(&data))
                .map_err(|error| throw_io(&ctx, &error, "fstat", None))
        }
    });
    define!("fsSync", {
        let state = state.clone();
        move |ctx: Ctx<'js>, fd: u32| {
            let files = state.files.borrow();
            let file = files
                .get(&fd)
                .ok_or_else(|| bad_descriptor(&ctx, "fsync"))?;
            file.sync_all()
                .map_err(|error| throw_io(&ctx, &error, "fsync", None))
        }
    });
    define!("fsTruncate", {
        let state = state.clone();
        move |ctx: Ctx<'js>, fd: u32, length: f64| {
            let files = state.files.borrow();
            let file = files
                .get(&fd)
                .ok_or_else(|| bad_descriptor(&ctx, "ftruncate"))?;
            file.set_len(length.max(0.0) as u64)
                .map_err(|error| throw_io(&ctx, &error, "ftruncate", None))
        }
    });

    // HTTP
    define!("httpStart", {
        let state = state.clone();
        move |ctx: Ctx<'js>, options: String, body: Opt<Option<Bytes<'js>>>, streamed: Opt<bool>| {
            let emitter = state.emitter();
            let id = emitter.id;
            let body = match (streamed.0.unwrap_or(false), body.0.flatten()) {
                (true, _) => http::Body::Streamed,
                (false, Some(bytes)) => http::Body::Full(copy(&bytes)),
                (false, None) => http::Body::None,
            };
            let request = http::start(&options, body, emitter)
                .map_err(|message| throw(&ctx, &message, &[("code", "ERR_INVALID_URL")]))?;
            state.requests.borrow_mut().insert(id, request);
            Ok::<_, rquickjs::Error>(id)
        }
    });
    define!("httpWrite", {
        let state = state.clone();
        move |id: u32, bytes: Bytes<'js>| {
            if let Some(request) = state.requests.borrow().get(&id) {
                request.write(copy(&bytes));
            }
        }
    });
    define!("httpEnd", {
        let state = state.clone();
        move |id: u32| {
            if let Some(request) = state.requests.borrow_mut().get_mut(&id) {
                request.end();
            }
        }
    });
    define!("httpRead", {
        let state = state.clone();
        move |id: u32| {
            if let Some(request) = state.requests.borrow().get(&id) {
                request.read();
            }
        }
    });
    define!("httpAbort", {
        let state = state.clone();
        move |id: u32| drop(state.requests.borrow_mut().remove(&id))
    });

    // Processes
    let throw_spawn = |ctx: &Ctx<'js>, spec: &str, error: &io::Error| {
        let file = serde_json::from_str::<serde_json::Value>(spec)
            .ok()
            .and_then(|spec| Some(spec["file"].as_str()?.to_owned()))
            .unwrap_or_default();
        let (code, number, _) = describe(error);
        let thrown = throw_io(ctx, error, &format!("spawn {file}"), Some(&file));
        let caught = ctx.catch();
        if let Some(object) = caught.as_object() {
            let _ = object.set("message", format!("spawn {file} {code}"));
            let _ = object.set("errno", -number);
            return ctx.throw(caught);
        }
        thrown
    };
    define!("spawn", {
        let state = state.clone();
        move |ctx: Ctx<'js>, spec: String| {
            let emitter = state.emitter();
            let id = emitter.id;
            state
                .children
                .spawn(&spec, &state.files.borrow(), emitter)
                .map(|pid| format!("{{\"id\":{id},\"pid\":{pid}}}"))
                .map_err(|error| throw_spawn(&ctx, &spec, &error))
        }
    });
    define!("childWrite", {
        let state = state.clone();
        move |id: u32, bytes: Bytes<'js>| state.children.write(id, copy(&bytes))
    });
    define!("childCloseInput", {
        let state = state.clone();
        move |id: u32| state.children.close_input(id)
    });
    define!("childKill", {
        let state = state.clone();
        move |id: u32, signal: i32| state.children.kill(id, signal)
    });
    define!("kill", {
        let state = state.clone();
        // Only processes the plugin started itself.
        move |ctx: Ctx<'js>, pid: u32, signal: String| {
            let signal = crate::process::signal_number(&signal);
            if state.children.kill_pid(pid, signal) {
                Ok(true)
            } else {
                Err(throw(
                    &ctx,
                    "kill ESRCH",
                    &[("code", "ESRCH"), ("syscall", "kill")],
                ))
            }
        }
    });
    define!("spawnSync", {
        let state = state.clone();
        move |ctx: Ctx<'js>, spec: String, input: Opt<Option<Bytes<'js>>>, timeout: Opt<f64>| {
            let input = input.0.flatten().map(|input| copy(&input));
            let output = crate::process::run(
                &spec,
                &state.files.borrow(),
                input,
                timeout.0.unwrap_or(0.0),
                &|| state.is_canceled(),
            )
            .map_err(|error| throw_spawn(&ctx, &spec, &error))?;
            let array = rquickjs::Array::new(ctx.clone())?;
            array.set(0, output.status)?;
            array.set(1, TypedArray::<u8>::new(ctx.clone(), output.stdout)?)?;
            array.set(2, TypedArray::<u8>::new(ctx, output.stderr)?)?;
            Ok::<_, rquickjs::Error>(array)
        }
    });

    // App
    define!("host", {
        let state = state.clone();
        move |name: String, first: String, second: String| state.host_call(&name, &first, &second)
    });
    define!("hostAsync", {
        let state = state.clone();
        move |name: String, argument: String| state.host_async(&name, &argument)
    });
    define!("progress", {
        let state = state.clone();
        move |label: String, fraction: f64| state.progress(label, fraction)
    });
    define!("configRead", {
        let path = state.environment.config_path.clone();
        move || serde_json::to_string(&config::read(&path)).unwrap_or_else(|_| "{}".into())
    });
    define!("configWrite", {
        let path = state.environment.config_path.clone();
        move |ctx: Ctx<'js>, text: String| {
            serde_json::from_str(&text)
                .map_err(kap_core::Error::from)
                .and_then(|values| config::write(&path, &values))
                .map_err(|error| throw(&ctx, &error.to_string(), &[]))
        }
    });
    Ok(object)
}

fn bad_descriptor(ctx: &Ctx<'_>, syscall: &str) -> rquickjs::Error {
    throw(
        ctx,
        &format!("EBADF: bad file descriptor, {syscall}"),
        &[("code", "EBADF"), ("syscall", syscall)],
    )
}

/// Runs an operation at an absolute position without moving the file's own one.
fn at<T>(
    file: &mut fs::File,
    position: f64,
    run: impl FnOnce(&mut fs::File) -> io::Result<T>,
) -> io::Result<T> {
    if position < 0.0 {
        return run(file);
    }
    let before = file.stream_position()?;
    file.seek(SeekFrom::Start(position as u64))?;
    let result = run(file);
    file.seek(SeekFrom::Start(before))?;
    result
}

/// The system call Node names in its errors.
fn syscall(name: &str) -> &str {
    match name {
        "mkdirp" => "mkdir",
        "rmrf" => "rm",
        "readdir" => "scandir",
        "utimes" => "utime",
        name => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_like_node() {
        assert_eq!(base64_decode("aGk="), b"hi");
        assert_eq!(base64_decode("aG k\n"), b"hi");
        assert_eq!(base64_decode("_-8"), [0xff, 0xef]);
        assert_eq!(base64_decode("a"), b"");
    }

    #[test]
    fn derives_keys() {
        // RFC 6070
        let key = pbkdf2("sha1", b"password", b"salt", 2, 20).unwrap();
        assert_eq!(crate::hex(&key), "ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957");
    }
}
