//! The file of a log, which a terminal shows with `cat`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;

use rustix::fs::OFlags;

use super::parse::clean_line;
use super::runner::make_dir;

/// The file is private, so nothing gets around [`clean_line`].
pub struct LogFile(BufWriter<File>);

impl LogFile {
    /// Truncated, mode 0600 also when it existed with another mode, never through a symlink.
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            make_dir(parent)?;
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(OFlags::NOFOLLOW.bits() as i32)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(Self(BufWriter::new(file)))
    }

    pub fn line(&mut self, text: &str) {
        let _ = writeln!(self.0, "{}", clean_line(text));
    }

    pub fn flush(&mut self) {
        let _ = self.0.flush();
    }
}
