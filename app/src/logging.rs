//! `stash.log`: 1 MB per file, one previous generation (`stash.log.1`).

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tracing_subscriber::EnvFilter;

pub const MAX_LOG_BYTES: u64 = 1 << 20;

/// Appends to the log and rotates it to `.1` when the next write would pass `max`.
pub struct RotatingFile {
    path: PathBuf,
    file: File,
    written: u64,
    max: u64,
}

impl RotatingFile {
    pub fn open(path: &Path, max: u64) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut me = Self { path: path.to_path_buf(), file, written, max };
        if me.written >= max {
            me.rotate()?;
        }
        Ok(me)
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file.flush()?;
        let old = self.path.with_extension("log.1");
        let _ = std::fs::remove_file(&old);
        std::fs::rename(&self.path, &old)?;
        self.file = OpenOptions::new().create(true).append(true).open(&self.path)?;
        self.written = 0;
        Ok(())
    }
}

impl Write for RotatingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written + buf.len() as u64 > self.max {
            self.rotate()?;
        }
        let n = self.file.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Log to `path` (`STASH_LOG=debug` etc. overrides the level). Falls back to stderr.
pub fn init(path: &Path) {
    let filter = EnvFilter::try_from_env("STASH_LOG").unwrap_or_else(|_| EnvFilter::new("info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_target(false);
    match RotatingFile::open(path, MAX_LOG_BYTES) {
        Ok(f) => {
            let _ = builder.with_writer(Mutex::new(f)).try_init();
        }
        Err(e) => {
            let _ = builder.with_writer(io::stderr).try_init();
            tracing::warn!("cannot open {}: {e}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_when_full() {
        let dir = std::env::temp_dir().join(format!("stash-log-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("stash.log");
        let mut f = RotatingFile::open(&path, 100).unwrap();
        f.write_all(&[b'a'; 80]).unwrap();
        f.write_all(&[b'b'; 40]).unwrap();
        f.flush().unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 40);
        assert_eq!(std::fs::metadata(path.with_extension("log.1")).unwrap().len(), 80);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
