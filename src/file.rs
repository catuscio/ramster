//! Replacing a file whole, so a reader sees the old file or the new one.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// A temporary file, removed when dropped unless it was renamed into place.
struct Temp {
    path: PathBuf,
    placed: bool,
}

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.placed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Replaces `target` with `bytes` through a temporary file in `dir`, the
/// folder `target` is in, synced before it is renamed into place. Leaves no
/// temporary file behind, whether or not it succeeds.
pub fn replace(dir: &Path, target: &Path, bytes: &[u8]) -> io::Result<()> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let mut temp = Temp {
        path: dir.join(format!(".{name}.{}.tmp", std::process::id())),
        placed: false,
    };
    let mut file = File::create(&temp.path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temp.path, target)?;
    temp.placed = true;
    Ok(())
}
