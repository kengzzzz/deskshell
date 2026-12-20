//! A sender for systemd's notify socket, with `READY=1` and the watchdog.

use std::ffi::OsStr;
use std::io;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::time::Duration;

pub struct NotifySocket {
    socket: UnixDatagram,
    address: SocketAddr,
}

impl NotifySocket {
    pub fn open(address: &OsStr) -> io::Result<Self> {
        let address = match address.as_bytes().strip_prefix(b"@") {
            Some(name) => SocketAddr::from_abstract_name(name)?,
            None => SocketAddr::from_pathname(address)?,
        };
        Ok(Self { socket: UnixDatagram::unbound()?, address })
    }

    pub fn send(&self, state: &[u8]) -> io::Result<()> {
        self.socket
            .send_to_addr(state, &self.address)
            .map(drop)
    }
}

/// The ping interval, a third of `WATCHDOG_USEC`, when the watchdog is meant for this process.
pub fn watchdog_interval(usec: Option<&OsStr>, pid: Option<&OsStr>, own: u32) -> Option<Duration> {
    if let Some(pid) = pid
        && pid
            .to_str()
            .and_then(|pid| pid.parse::<u32>().ok())
            != Some(own)
    {
        return None;
    }
    let usec = usec?
        .to_str()?
        .parse::<u64>()
        .ok()
        .filter(|&usec| usec > 0)?;
    Some(Duration::from_micros(usec) / 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_is_a_third_of_the_timeout_for_this_pid() {
        let usec = OsStr::new("10000000");
        assert_eq!(
            watchdog_interval(Some(usec), None, 7),
            Some(Duration::from_secs(10) / 3)
        );
        assert_eq!(
            watchdog_interval(Some(usec), Some(OsStr::new("7")), 7),
            Some(Duration::from_secs(10) / 3)
        );
        assert_eq!(
            watchdog_interval(Some(usec), Some(OsStr::new("8")), 7),
            None
        );
        assert_eq!(
            watchdog_interval(Some(OsStr::new("0")), None, 7),
            None
        );
        assert_eq!(watchdog_interval(None, None, 7), None);
    }

    #[test]
    fn send_reaches_the_socket() {
        let name = format!(
            "deskshell-idle-test-notify-{}",
            std::process::id()
        );
        let address = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
        let server = UnixDatagram::bind_addr(&address).unwrap();
        let socket = NotifySocket::open(OsStr::new(&format!("@{name}"))).unwrap();
        socket.send(b"READY=1").unwrap();
        let mut buf = [0; 16];
        let len = server.recv(&mut buf).unwrap();
        assert_eq!(&buf[..len], b"READY=1");
    }
}
