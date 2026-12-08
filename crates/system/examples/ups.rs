//! Reads a Megatec UPS once or watches it. Sends only `F` and `Q1`, which change nothing.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use deskshell_system::ups::{Query, SerialUps, UpsOpener, megatec};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: cargo run -p deskshell-system --example ups -- <port> [watch seconds]");
        return ExitCode::FAILURE;
    };
    let watch: u64 = args
        .next()
        .and_then(|seconds| seconds.to_str()?.parse().ok())
        .unwrap_or(0);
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
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(watch) {
        std::thread::sleep(Duration::from_secs(1));
        let at = started.elapsed().as_secs();
        match port.exchange(Query::Status) {
            Ok(reply) => {
                let status = megatec::parse_status(&reply);
                let charge = status
                    .and_then(|status| status.battery_volts)
                    .and_then(|volts| megatec::charge(volts, rating.as_ref()));
                println!(
                    "{at:>4}s {:?} on_battery={:?} low={:?} charge={charge:?}",
                    String::from_utf8_lossy(&reply),
                    status.map(|status| status.has(megatec::Status::ON_BATTERY)),
                    status.map(|status| status.has(megatec::Status::BATTERY_LOW)),
                );
            }
            Err(err) => println!("{at:>4}s {err}"),
        }
    }
    ExitCode::SUCCESS
}
