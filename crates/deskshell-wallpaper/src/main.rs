//! deskshell-wallpaper: draws the desktop wallpaper on a background layer of every output.

mod client;
mod geometry;
mod model;
mod picture;
mod sd_notify;

use std::io;
use std::process::ExitCode;

use tracing::error;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    // A fixed threshold stops glibc from raising it after the picture's bytes are freed and
    // then keeping the scaled pixels in its heap for the life of the process.
    // SAFETY: mallopt only changes malloc settings and is called before other threads exist.
    unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024) };
    init_logging();
    let Err(err) = client::run(picture::path());
    error!(%err, "the wallpaper stops");
    ExitCode::FAILURE
}

fn init_logging() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .without_time()
        .with_ansi(false)
        .with_writer(io::stderr)
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);
}
