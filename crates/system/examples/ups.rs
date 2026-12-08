//! Reads a Megatec UPS once. Sends only `F` and `Q1`, which change nothing on the UPS.
//!
//! ```text
//! cargo run -p deskshell-system --example ups -- /dev/serial/by-id/<adapter>
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use deskshell_system::ups::{Query, SerialUps, UpsOpener, megatec};

fn main() -> ExitCode {
    let Some(path) = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
    else {
        eprintln!("usage: ups <port>");
        return ExitCode::FAILURE;
    };
    let mut port = match SerialUps::new(path).open() {
        Ok(port) => port,
        Err(err) => {
            eprintln!("cannot open the port: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut rating = None;
    for query in [Query::Rating, Query::Status] {
        let started = Instant::now();
        let reply = match port.exchange(query) {
            Ok(reply) => reply,
            Err(err) => {
                println!("{query:?}: {err} after {:?}", started.elapsed());
                continue;
            }
        };
        println!(
            "{query:?}: {:?} in {:?}",
            String::from_utf8_lossy(&reply),
            started.elapsed()
        );
        match query {
            Query::Rating => {
                rating = megatec::parse_rating(&reply);
                println!("  {rating:?}");
            }
            Query::Status => {
                let status = megatec::parse_status(&reply);
                println!("  {status:?}");
                if let Some(volts) = status.and_then(|status| status.battery_volts) {
                    println!(
                        "  charge if on battery: {:?}",
                        megatec::charge(volts, rating.as_ref())
                    );
                }
            }
        }
    }
    ExitCode::SUCCESS
}
