//! Plays a built-in sound: `sound alert` or `sound attention`.

use std::path::PathBuf;

use deskshell_media::sound::{Sound, play};

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let sound = match std::env::args().nth(1).as_deref() {
        Some("alert") => Sound::Alert,
        Some("attention") => Sound::Attention,
        _ => panic!("say alert or attention"),
    };
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR");
    let start = std::time::Instant::now();
    play(
        &PathBuf::from(runtime).join("pulse/native"),
        sound,
    )
    .await;
    println!("{:.3} s", start.elapsed().as_secs_f64());
}
