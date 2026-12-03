//! Atomic single-file writes for user configuration.
//!
//! Writes content to a temporary sibling file and renames it over the
//! target. The rename is atomic within the filesystem, so an interrupted
//! save (crash, power loss mid-write) can never truncate the live file —
//! the previous content stays intact until the rename succeeds.

use std::io;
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

    if let Err(e) = std::fs::write(&temp_path, contents) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(e);
    }
    Ok(())
}
