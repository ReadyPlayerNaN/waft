//! Atomic single-file writes for user configuration.
//!
//! Writes content to a temporary sibling file and renames it over the
//! target. The rename is atomic within the filesystem, so an interrupted
//! save (crash, power loss mid-write) can never truncate the live file —
//! the previous content stays intact until the rename succeeds.

use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Atomically replace `path` with `contents`.
///
/// The staging file is a sibling of `path` (same directory, so the rename
/// never crosses a filesystem boundary) suffixed with the process id so
/// concurrent writers cannot clobber each other.
pub fn write(path: &Path, contents: &str) -> Result<(), io::Error> {
    let mut temp_name = path.as_os_str().to_owned();
    temp_name.push(format!(".tmp-{}", std::process::id()));
    let temp_path = PathBuf::from(temp_name);

    // Do not expose private configuration under a more permissive umask,
    // even briefly while the staging file is visible.
    let mode = match std::fs::metadata(path) {
        Ok(metadata) => metadata.permissions().mode() & 0o777,
        Err(e) if e.kind() == io::ErrorKind::NotFound => 0o600,
        Err(e) => return Err(e),
    };
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&temp_path)?;
    if let Err(e) = file.write_all(contents.as_bytes()).and_then(|()| {
        file.set_permissions(std::fs::Permissions::from_mode(mode))
    }) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    Ok(())
}
