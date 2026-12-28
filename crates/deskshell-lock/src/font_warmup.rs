//! Loads the system fonts on helper threads while the lock request goes out.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use iced::advanced::graphics::text::cosmic_text::fontdb::Database;
use iced::advanced::graphics::text::font_system;
use tracing::info;

const FONT_DIR: &str = "/usr/share/fonts";
const READERS: usize = 16;

/// The lock surface waits for cosmic-text to scan every system font, one by one. Right after a boot
/// the files are not in memory and that takes 0.5 s, so the readers fetch them in parallel first.
pub fn start() {
    let _ = thread::Builder::new()
        .name(String::from("font-warmup"))
        .spawn(|| {
            let started = Instant::now();
            let files = files_below(Path::new(FONT_DIR));
            read(&files);
            let read_ms = started.elapsed().as_millis();
            let _ = font_system();
            info!(
                files = files.len(),
                read_ms,
                ms = started.elapsed().as_millis(),
                "font system ready"
            );
        });
}

fn files_below(root: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => dirs.push(entry.path()),
                Ok(kind) if kind.is_file() => files.push(entry.path()),
                _ => {}
            }
        }
    }
    files
}

/// Parses each file into a database that is dropped again, which touches the same pages as the scan.
fn read(files: &[PathBuf]) {
    let share = files.len().div_ceil(READERS).max(1);
    thread::scope(|scope| {
        for part in files.chunks(share) {
            // Not `scope.spawn`, which panics without a free thread, and a panic aborts the lock.
            let _ = thread::Builder::new().spawn_scoped(scope, move || {
                let mut faces = Database::new();
                for file in part {
                    let _ = faces.load_font_file(file);
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn a_missing_font_dir_and_files_that_are_no_fonts_do_no_harm() {
        assert!(super::files_below(Path::new("/nonexistent")).is_empty());
        super::read(&[]);
        let files = super::files_below(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"));
        assert!(
            files
                .iter()
                .any(|file| file.ends_with("view/motion.rs"))
        );
        super::read(&files);
    }
}
