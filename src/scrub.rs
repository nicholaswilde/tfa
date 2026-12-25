use anyhow::{bail, Context, Result};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use zeroize::{Zeroize, Zeroizing};

/// Default number of cryptographic random overwrite passes before the final zero pass.
pub const DEFAULT_SCRUB_PASSES: u8 = 1;

const SCRUB_CHUNK_SIZE: usize = 64 * 1024;

/// Summary returned after securely scrubbing and removing a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrubReport {
    pub path: PathBuf,
    pub bytes_scrubbed: u64,
    pub random_passes: u8,
}

/// Validate that `path` exists and refers to a regular file (never a symlink or directory).
pub(crate) fn validate_scrub_target(path: &Path) -> Result<u64> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            bail!("File not found: '{}'", path.display());
        }
        Err(e) => {
            return Err(e).with_context(|| format!("Failed inspecting '{}'", path.display()));
        }
    };

    if meta.file_type().is_symlink() {
        bail!(
            "Refusing to scrub symlink '{}'; pass the target file path explicitly",
            path.display()
        );
    }
    if !meta.is_file() {
        bail!("Path '{}' is not a regular file", path.display());
    }

    Ok(meta.len())
}

/// Overwrite a regular file in-place with `random_passes` CSPRNG passes and an optional final zero pass.
pub(crate) fn overwrite_file(path: &Path, random_passes: u8, final_zero: bool) -> Result<u64> {
    if random_passes == 0 {
        bail!("Scrub passes must be at least 1");
    }

    let len = validate_scrub_target(path)?;
    if len == 0 {
        return Ok(0);
    }

    let mut file = OpenOptions::new()
        .write(true)
        .open(path)
        .with_context(|| format!("Failed opening '{}' for scrubbing", path.display()))?;

    let mut buf = Zeroizing::new(vec![0u8; SCRUB_CHUNK_SIZE]);

    for _ in 0..random_passes {
        file.seek(SeekFrom::Start(0))
            .with_context(|| format!("Failed seeking '{}'", path.display()))?;
        let mut remaining = len;
        while remaining > 0 {
            let chunk_len = (remaining as usize).min(buf.len());
            rand::fill(&mut buf[..chunk_len]);
            file.write_all(&buf[..chunk_len])
                .with_context(|| format!("Failed overwriting '{}'", path.display()))?;
            remaining -= chunk_len as u64;
        }
        file.sync_all()
            .with_context(|| format!("Failed syncing '{}'", path.display()))?;
    }

    if final_zero {
        buf.as_mut_slice().zeroize();
        file.seek(SeekFrom::Start(0))
            .with_context(|| format!("Failed seeking '{}'", path.display()))?;
        let mut remaining = len;
        while remaining > 0 {
            let chunk_len = (remaining as usize).min(buf.len());
            file.write_all(&buf[..chunk_len])
                .with_context(|| format!("Failed zero-filling '{}'", path.display()))?;
            remaining -= chunk_len as u64;
        }
        file.sync_all()
            .with_context(|| format!("Failed syncing '{}'", path.display()))?;
    }

    Ok(len)
}

/// Securely overwrite `path` with the default random pass plus a zero pass, truncate, and unlink.
///
/// Note: On SSDs with wear leveling or copy-on-write filesystems (e.g., Btrfs, ZFS, APFS),
/// in-place overwriting is best-effort defense-in-depth and cannot guarantee erasure of
/// previously relocated blocks.
pub fn scrub_file(path: &Path) -> Result<ScrubReport> {
    scrub_file_with_passes(path, DEFAULT_SCRUB_PASSES)
}

/// Securely overwrite `path` with `random_passes` CSPRNG passes plus a final zero pass,
/// truncate to 0 bytes, and unlink it.
///
/// Note: On SSDs with wear leveling or copy-on-write filesystems (e.g., Btrfs, ZFS, APFS),
/// in-place overwriting is best-effort defense-in-depth and cannot guarantee erasure of
/// previously relocated blocks.
pub fn scrub_file_with_passes(path: &Path, random_passes: u8) -> Result<ScrubReport> {
    let bytes_scrubbed = overwrite_file(path, random_passes, true)?;

    if bytes_scrubbed > 0 {
        let file = OpenOptions::new()
            .write(true)
            .open(path)
            .with_context(|| format!("Failed opening '{}' to truncate", path.display()))?;
        file.set_len(0)
            .with_context(|| format!("Failed truncating '{}'", path.display()))?;
        file.sync_all()
            .with_context(|| format!("Failed syncing truncated '{}'", path.display()))?;
    }

    fs::remove_file(path).with_context(|| format!("Failed removing '{}'", path.display()))?;

    Ok(ScrubReport {
        path: path.to_path_buf(),
        bytes_scrubbed,
        random_passes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn test_overwrite_random_pass_replaces_plaintext() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("secret.json");
        let plaintext = b"{\"github\":\"JBSWY3DPEHPK3PXP\"}";
        fs::write(&path, plaintext).unwrap();

        let written = overwrite_file(&path, 1, false).unwrap();
        assert_eq!(written, plaintext.len() as u64);

        let after = fs::read(&path).unwrap();
        assert_eq!(after.len(), plaintext.len());
        assert_ne!(after.as_slice(), plaintext);
    }

    #[test]
    fn test_overwrite_final_zero_pass_fills_zeros() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("secret.json");
        let plaintext = b"TOP_SECRET_SEED_1234567890";
        fs::write(&path, plaintext).unwrap();

        let written = overwrite_file(&path, 2, true).unwrap();
        assert_eq!(written, plaintext.len() as u64);

        let after = fs::read(&path).unwrap();
        assert_eq!(after.len(), plaintext.len());
        assert!(after.iter().all(|&b| b == 0));
    }

    #[test]
    fn test_scrub_file_removes_file_and_reports_bytes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("credentials.json");
        let payload = b"super-sensitive-vault-data";
        fs::write(&path, payload).unwrap();

        let report = scrub_file(&path).unwrap();
        assert_eq!(report.path, path);
        assert_eq!(report.bytes_scrubbed, payload.len() as u64);
        assert_eq!(report.random_passes, DEFAULT_SCRUB_PASSES);
        assert!(!path.exists());
    }

    #[test]
    fn test_scrub_file_multi_chunk_large_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("large.bin");
        let size = 150 * 1024;
        let payload = vec![0xA5u8; size];
        fs::write(&path, &payload).unwrap();

        let written = overwrite_file(&path, 1, true).unwrap();
        assert_eq!(written, size as u64);
        let after = fs::read(&path).unwrap();
        assert_eq!(after.len(), size);
        assert!(after.iter().all(|&b| b == 0));

        let report = scrub_file_with_passes(&path, 2).unwrap();
        assert_eq!(report.bytes_scrubbed, size as u64);
        assert_eq!(report.random_passes, 2);
        assert!(!path.exists());
    }

    #[test]
    fn test_scrub_empty_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("empty.json");
        fs::write(&path, b"").unwrap();

        let report = scrub_file(&path).unwrap();
        assert_eq!(report.bytes_scrubbed, 0);
        assert_eq!(report.random_passes, DEFAULT_SCRUB_PASSES);
        assert!(!path.exists());
    }

    #[test]
    fn test_scrub_rejects_missing_file() {
        let dir = tempdir().unwrap();
        let missing = dir.path().join("nope.json");
        let err = scrub_file(&missing).unwrap_err();
        assert!(err.to_string().contains("File not found"));
    }

    #[test]
    fn test_scrub_rejects_directory() {
        let dir = tempdir().unwrap();
        let err = scrub_file(dir.path()).unwrap_err();
        assert!(err.to_string().contains("not a regular file"));
    }

    #[test]
    fn test_scrub_rejects_zero_passes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("file.json");
        fs::write(&path, b"data").unwrap();
        let err = scrub_file_with_passes(&path, 0).unwrap_err();
        assert!(err.to_string().contains("at least 1"));
        assert!(path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn test_scrub_rejects_symlink() {
        use std::os::unix::fs::symlink;

        let dir = tempdir().unwrap();
        let target = dir.path().join("target.json");
        let link = dir.path().join("link.json");
        fs::write(&target, b"keep-me").unwrap();
        symlink(&target, &link).unwrap();

        let err = scrub_file(&link).unwrap_err();
        assert!(err.to_string().contains("Refusing to scrub symlink"));
        assert!(link.exists());
        assert_eq!(fs::read(&target).unwrap(), b"keep-me");
    }
}
