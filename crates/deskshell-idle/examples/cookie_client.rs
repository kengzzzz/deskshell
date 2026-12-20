//! A ScreenSaver cookie holder for the idle guest rows, only in a `dev/vm` guest.

use std::process::ExitCode;
use std::time::Duration;

const GUEST_HOSTNAME: &str = "deskshell-vm";

#[zbus::proxy(
    interface = "org.freedesktop.ScreenSaver",
    default_service = "org.freedesktop.ScreenSaver",
    default_path = "/org/freedesktop/ScreenSaver"
)]
trait Saver {
    fn inhibit(&self, application_name: &str, reason_for_inhibit: &str) -> zbus::Result<u32>;
    #[zbus(name = "UnInhibit")]
    fn un_inhibit(&self, cookie: u32) -> zbus::Result<()>;
}

fn seconds(arg: Option<String>) -> Option<Duration> {
    arg?.parse()
        .ok()
        .map(Duration::from_secs)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let hostname = std::fs::read_to_string("/etc/hostname").unwrap_or_default();
    if hostname.trim() != GUEST_HOSTNAME {
        eprintln!("cookie_client: runs only in a dev/vm guest");
        return ExitCode::from(2);
    }
    let mut args = std::env::args().skip(1);
    let (Some(hold), Some(after)) = (seconds(args.next()), seconds(args.next())) else {
        eprintln!("usage: cookie_client HOLD AFTER (seconds to hold the cookie, then to stay)");
        return ExitCode::FAILURE;
    };
    let result = async {
        let conn = zbus::Connection::session().await?;
        let saver = SaverProxy::new(&conn).await?;
        let cookie = saver
            .inhibit("Guest Client", "Guest row")
            .await?;
        println!("cookie {cookie}");
        tokio::time::sleep(hold).await;
        saver.un_inhibit(cookie).await?;
        println!("dropped {cookie}");
        tokio::time::sleep(after).await;
        zbus::Result::Ok(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("cookie_client: {err}");
            ExitCode::FAILURE
        }
    }
}
