//! Writing results into place without ever replacing something by accident.

use kap_core::{CancelToken, Error, Result};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

/// Makes a recording's title usable as a file name on every OS.
pub fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let mut name = name.trim().trim_end_matches('.').trim_start_matches('.');
    // File systems allow 255 bytes; leave room for a counter and the extension.
    if name.len() > 200 {
        let mut end = 200;
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        name = name[..end].trim_end();
    }
    let stem = name.split('.').next().unwrap_or_default().trim();
    let is_reserved = ["CON", "PRN", "AUX", "NUL"]
        .iter()
        .any(|word| stem.eq_ignore_ascii_case(word))
        || (stem.len() == 4
            && stem.is_ascii()
            && ["COM", "LPT"]
                .iter()
                .any(|word| stem[..3].eq_ignore_ascii_case(word))
            && stem.as_bytes()[3].is_ascii_digit());
    if name.is_empty() {
        "Kapture".into()
    } else if is_reserved {
        format!("_{name}")
    } else {
        name.into()
    }
}

/// `name.ext`, then `name (1).ext` and so on.
pub fn candidate(title: &str, extension: &str, attempt: u32) -> String {
    let name = file_name(title);
    if attempt == 0 {
        format!("{name}.{extension}")
    } else {
        format!("{name} ({attempt}).{extension}")
    }
}

/// Appends the extension unless the path has it. `v1.2` must not turn into `v1.mp4`.
pub fn with_extension(path: PathBuf, extension: &str) -> PathBuf {
    let has_it = path
        .extension()
        .is_some_and(|current| current.eq_ignore_ascii_case(extension));
    if has_it {
        return path;
    }
    let mut name = path.into_os_string();
    name.push(".");
    name.push(extension);
    name.into()
}

fn copy(source: &Path, target: &mut File, cancel: &CancelToken) -> Result<()> {
    let mut source = File::open(source)?;
    let mut buffer = vec![0; 1 << 20];
    loop {
        cancel.check()?;
        match source.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => target.write_all(&buffer[..count])?,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error.into()),
        }
    }
    target.flush()?;
    Ok(())
}

/// Copies into `dir` under the first free name. The file is created exclusively, so another
/// program creating the same name at the same time is not overwritten either.
pub fn save_unique(
    source: &Path,
    dir: &Path,
    title: &str,
    extension: &str,
    cancel: &CancelToken,
) -> Result<PathBuf> {
    fs::create_dir_all(dir).map_err(|source| Error::File {
        path: dir.into(),
        source,
    })?;
    for attempt in 0..10_000 {
        let path = dir.join(candidate(title, extension, attempt));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if let Err(error) = copy(source, &mut file, cancel) {
                    drop(file);
                    let _ = fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(source) => return Err(Error::File { path, source }),
        }
    }
    Err(Error::other("Could not find a free file name"))
}

/// Writes to the path the user picked in a dialog, which already asked about replacing it.
pub fn save_as(
    source: &Path,
    target: &Path,
    original: &Path,
    cancel: &CancelToken,
) -> Result<PathBuf> {
    if let (Ok(target), Ok(original)) = (target.canonicalize(), original.canonicalize())
        && target == original
    {
        return Err(Error::other(
            "Choose another name. This one belongs to the original recording",
        ));
    }
    let dir = target
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let file_error = |source| Error::File {
        path: target.into(),
        source,
    };
    // tempfile makes private files; a saved video should get normal permissions.
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o666));
    }
    let mut temporary = builder.tempfile_in(dir).map_err(file_error)?;
    copy(source, temporary.as_file_mut(), cancel)?;
    temporary
        .persist(target)
        .map_err(|error| file_error(error.error))?;
    Ok(target.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_names() {
        assert_eq!(file_name("a/b:c"), "a-b-c");
        assert_eq!(file_name("  .. "), "Kapture");
        assert_eq!(file_name(""), "Kapture");
        assert_eq!(file_name("nul"), "_nul");
        assert_eq!(file_name("COM1.x"), "_COM1.x");
        assert_eq!(file_name("Company"), "Company");
        let long = file_name(&"é".repeat(400));
        assert!(long.len() <= 200 && long.chars().all(|c| c == 'é'));
        assert_eq!(
            file_name("Kapture 2026-12-23 at 10.00.00"),
            "Kapture 2026-12-23 at 10.00.00"
        );
    }

    #[test]
    fn extensions() {
        assert_eq!(
            with_extension("a/v1.2".into(), "mp4"),
            Path::new("a/v1.2.mp4")
        );
        assert_eq!(with_extension("a.MP4".into(), "mp4"), Path::new("a.MP4"));
        assert_eq!(
            with_extension("a.gif".into(), "mp4"),
            Path::new("a.gif.mp4")
        );
    }

    #[test]
    fn never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::write(&source, "new").unwrap();
        let out = dir.path().join("made/for/us");
        let token = CancelToken::new();
        let save = || save_unique(&source, &out, "clip", "mp4", &token).unwrap();
        assert_eq!(save(), out.join("clip.mp4"));
        fs::write(out.join("clip.mp4"), "old").unwrap();
        fs::write(out.join("clip (1).mp4"), "old").unwrap();
        assert_eq!(save(), out.join("clip (2).mp4"));
        assert_eq!(fs::read_to_string(out.join("clip.mp4")).unwrap(), "old");
        assert_eq!(fs::read_to_string(out.join("clip (2).mp4")).unwrap(), "new");
    }

    #[test]
    fn canceled_save_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        fs::write(&source, "new").unwrap();
        let token = CancelToken::new();
        token.cancel();
        let out = dir.path().join("out");
        assert!(save_unique(&source, &out, "clip", "mp4", &token).is_err());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
    }

    #[test]
    fn save_as_replaces_but_not_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let (source, original, target) = (
            dir.path().join("source"),
            dir.path().join("original"),
            dir.path().join("target"),
        );
        for file in [&source, &original, &target] {
            fs::write(file, file.file_name().unwrap().as_encoded_bytes()).unwrap();
        }
        let token = CancelToken::new();
        save_as(&source, &target, &original, &token).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "source");
        assert!(save_as(&source, &original, &original, &token).is_err());
        assert_eq!(fs::read_to_string(&original).unwrap(), "original");
    }
}
