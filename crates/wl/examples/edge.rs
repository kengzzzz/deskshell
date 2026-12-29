//! Shows the recording edge until SIGTERM. For the guest checks.

use std::io::Write;

fn main() -> std::io::Result<()> {
    let output = std::env::args().nth(1);
    let _edge = deskshell_wl::Edge::show(output, |reason| {
        let _ = writeln!(std::io::stderr(), "edge: {reason}");
    })?;
    loop {
        std::thread::park();
    }
}
