//! The version of Kap. It isn't compiled in, so that a release without changes in the code can use the
//! program of an earlier one.
use std::sync::LazyLock;

const MARK: &[u8; 16] = b"KAP-VERSION-HERE";

/// scripts/stamp-version.sh finds the first 16 bytes in the program and writes the version after them.
#[used]
static STAMP: [u8; 64] = {
    let mut stamp = [0; 64];
    let (mark, _) = stamp.split_at_mut(MARK.len());
    mark.copy_from_slice(MARK);
    stamp
};

static VERSION: LazyLock<String> = LazyLock::new(|| {
    // SAFETY: a plain read of a static. The compiler would otherwise use the value that it knows.
    let stamp = unsafe { std::ptr::read_volatile(&raw const STAMP) };
    read(&stamp).unwrap_or_else(|| env!("CARGO_PKG_VERSION").into())
});

/// The version of the release, or in a build without one the version in Cargo.toml.
pub fn version() -> &'static str {
    &VERSION
}

fn read(stamp: &[u8]) -> Option<String> {
    let version = stamp[MARK.len()..].split(|&byte| byte == 0).next()?;
    let version = std::str::from_utf8(version).ok()?;
    (!version.is_empty()).then(|| version.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_has_its_own_version() {
        assert_eq!(version(), env!("CARGO_PKG_VERSION"));
        let mut stamp = STAMP;
        stamp[MARK.len()..][..6].copy_from_slice(b"4.12.0");
        assert_eq!(read(&stamp).as_deref(), Some("4.12.0"));
    }
}
