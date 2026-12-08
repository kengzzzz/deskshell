//! The serial port: raw 2400 8N1 with DTR on and RTS off, one request and its `\r`-ended reply.

use std::ffi::c_int;
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{Mode, OFlags};
use rustix::io::Errno;
use rustix::ioctl::{Opcode, Setter, ioctl};
use rustix::termios::{
    self, ControlModes, InputModes, OptionalActions, QueueSelector, SpecialCodeIndex,
};

const BAUD: u32 = 2400;
pub(crate) const REPLY_TIMEOUT: Duration = Duration::from_secs(1);
/// A `Q1` reply is 47 bytes.
const REPLY_MAX: usize = 64;

const TIOCMBIS: Opcode = 0x5416;
const TIOCMBIC: Opcode = 0x5417;
const TIOCM_DTR: c_int = 0x002;
const TIOCM_RTS: c_int = 0x004;

/// Without `O_NOCTTY` the port would become the shell's controlling tty, and pulling the
/// adapter would send it SIGHUP.
pub(crate) fn open(path: &Path) -> io::Result<OwnedFd> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    configure(&fd)?;
    set_lines(&fd)?;
    Ok(fd)
}

pub(crate) fn configure(fd: impl AsFd) -> io::Result<()> {
    let mut tio = termios::tcgetattr(&fd)?;
    tio.make_raw();
    tio.set_speed(BAUD)?;
    tio.control_modes -=
        ControlModes::CSIZE | ControlModes::CSTOPB | ControlModes::PARENB | ControlModes::CRTSCTS;
    tio.control_modes |= ControlModes::CS8 | ControlModes::CREAD | ControlModes::CLOCAL;
    tio.input_modes -= InputModes::IXON
        | InputModes::IXOFF
        | InputModes::IXANY
        | InputModes::IGNPAR
        | InputModes::PARMRK;
    // A byte the adapter flags with a framing or parity error then reads as NUL, which no
    // reply may hold, instead of passing through as a valid digit.
    tio.input_modes |= InputModes::INPCK;
    // With VMIN 0 a read of an empty port returns 0, the same as a hang-up. With VMIN 1 and
    // O_NONBLOCK it fails with EAGAIN.
    tio.special_codes[SpecialCodeIndex::VMIN] = 1;
    tio.special_codes[SpecialCodeIndex::VTIME] = 0;
    termios::tcsetattr(&fd, OptionalActions::Now, &tio)?;
    Ok(())
}

fn set_lines(fd: impl AsFd) -> io::Result<()> {
    // SAFETY: TIOCMBIS and TIOCMBIC read one int of modem bits from the pointer that Setter
    // passes. The fd is an open tty.
    unsafe {
        ioctl(&fd, Setter::<TIOCMBIS, c_int>::new(TIOCM_DTR))?;
        ioctl(&fd, Setter::<TIOCMBIC, c_int>::new(TIOCM_RTS))?;
    }
    Ok(())
}

/// Drops stale input, writes the request and returns the bytes before the first `\r` of the
/// first line that starts with `start`. Other lines are skipped.
pub(crate) fn exchange(
    fd: impl AsFd,
    request: &[u8],
    start: u8,
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    let fd = fd.as_fd();
    let deadline = Instant::now() + timeout;
    termios::tcflush(fd, QueueSelector::IFlush)?;
    let mut left = request;
    while !left.is_empty() {
        match rustix::io::write(fd, left) {
            Ok(written) => left = &left[written..],
            Err(Errno::AGAIN) => wait(fd, PollFlags::OUT, deadline)?,
            Err(Errno::INTR) => past(deadline)?,
            Err(err) => return Err(err.into()),
        }
    }
    let mut line = Vec::with_capacity(REPLY_MAX);
    // A line with another first byte is dropped as it comes, so its length never matters.
    let mut skipping = false;
    let mut chunk = [0; REPLY_MAX];
    loop {
        match rustix::io::read(fd, &mut chunk) {
            Ok(0) => return Err(hung_up()),
            Ok(read) => {
                for &byte in &chunk[..read] {
                    if byte == b'\r' {
                        if !skipping && !line.is_empty() {
                            return Ok(line);
                        }
                        skipping = false;
                        line.clear();
                    } else if skipping || (line.is_empty() && byte != start) {
                        skipping = true;
                    } else {
                        line.push(byte);
                        if line.len() > REPLY_MAX {
                            return Err(overlong());
                        }
                    }
                }
                past(deadline)?;
            }
            Err(Errno::AGAIN) => wait(fd, PollFlags::IN, deadline)?,
            Err(Errno::INTR) => past(deadline)?,
            Err(err) => return Err(err.into()),
        }
    }
}

fn past(deadline: Instant) -> io::Result<()> {
    if Instant::now() < deadline { Ok(()) } else { Err(timed_out()) }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "no reply")
}

fn hung_up() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the port hung up")
}

fn overlong() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "overlong reply")
}

fn wait(fd: BorrowedFd<'_>, flags: PollFlags, deadline: Instant) -> io::Result<()> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timed_out());
        }
        let timeout =
            Timespec::try_from(left).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let mut fds = [PollFd::new(&fd, flags)];
        match poll(&mut fds, Some(&timeout)) {
            Ok(0) | Err(Errno::INTR) => {}
            Ok(_) if fds[0].revents().intersects(flags) => return Ok(()),
            Ok(_) => return Err(hung_up()),
            Err(err) => return Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::thread;

    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

    use super::*;

    /// A pty stands in for the port. Its slave takes the termios settings but not the modem
    /// lines, so the line setup runs only on a real port.
    fn pty() -> (OwnedFd, OwnedFd) {
        let master =
            openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let slave = rustix::fs::open(
            Path::new(OsStr::from_bytes(name.as_bytes())),
            OFlags::RDWR | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .unwrap();
        configure(&slave).unwrap();
        (master, slave)
    }

    /// Reads one request on the master side and answers with `reply`, in pieces.
    fn ups(master: OwnedFd, reply: &'static [u8]) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut request = Vec::new();
            let mut byte = [0];
            while !request.ends_with(b"\r") {
                let read = rustix::io::read(&master, &mut byte).unwrap();
                assert_eq!(read, 1);
                request.push(byte[0]);
            }
            for piece in reply.chunks(16) {
                rustix::io::write(&master, piece).unwrap();
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(200));
            request
        })
    }

    #[test]
    fn a_reply_ends_at_the_carriage_return() {
        let (master, slave) = pty();
        let fake = ups(
            master,
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000\r",
        );
        let reply = exchange(&slave, b"Q1\r", b'(', REPLY_TIMEOUT).unwrap();
        assert_eq!(
            reply,
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000"
        );
        assert_eq!(fake.join().unwrap(), b"Q1\r");
    }

    #[test]
    fn stale_input_is_dropped_before_the_request() {
        let (master, slave) = pty();
        rustix::io::write(&master, b"#230.0 010 48.00 60.0\r").unwrap();
        thread::sleep(Duration::from_millis(50));
        let fake = ups(master, b"#220.0 013 72.00 50.0\r");
        let reply = exchange(&slave, b"F\r", b'#', REPLY_TIMEOUT).unwrap();
        assert_eq!(reply, b"#220.0 013 72.00 50.0");
        assert_eq!(fake.join().unwrap(), b"F\r");
    }

    #[test]
    fn a_late_status_line_is_skipped_for_the_rating() {
        let (master, slave) = pty();
        let fake = ups(
            master,
            b"(000.0 000.0 229.8 000 49.8 1.80 27.0 11000000\r#220.0 013 72.00 50.0\r",
        );
        let reply = exchange(&slave, b"F\r", b'#', REPLY_TIMEOUT).unwrap();
        assert_eq!(reply, b"#220.0 013 72.00 50.0");
        fake.join().unwrap();
    }

    #[test]
    fn an_overlong_line_of_another_kind_is_skipped() {
        let (master, slave) = pty();
        let fake = ups(
            master,
            b"(000.0 000.0 229.8 000 49.8 1.80 27.0 11000000 000.0 000.0 229.8 000 49.8 1.80 27.0 \
              11000000\r#220.0 013 72.00 50.0\r",
        );
        let reply = exchange(&slave, b"F\r", b'#', REPLY_TIMEOUT).unwrap();
        assert_eq!(reply, b"#220.0 013 72.00 50.0");
        fake.join().unwrap();
    }

    #[test]
    fn a_late_rating_line_is_skipped_for_the_status() {
        let (master, slave) = pty();
        let fake = ups(
            master,
            b"#220.0 013 72.00 50.0\r(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000\r",
        );
        let reply = exchange(&slave, b"Q1\r", b'(', REPLY_TIMEOUT).unwrap();
        assert_eq!(
            reply,
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000"
        );
        fake.join().unwrap();
    }

    #[test]
    fn flagged_bytes_read_as_nul() {
        let (_master, slave) = pty();
        let input = termios::tcgetattr(&slave)
            .unwrap()
            .input_modes;
        assert!(input.contains(InputModes::INPCK));
        assert!(!input.intersects(InputModes::IGNPAR | InputModes::PARMRK));
    }

    #[test]
    fn a_reply_without_a_carriage_return_times_out() {
        let (master, slave) = pty();
        let fake = ups(master, b"(243.2 243.4 229.8");
        let started = Instant::now();
        let err = exchange(&slave, b"Q1\r", b'(', Duration::from_millis(150)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() >= Duration::from_millis(150));
        fake.join().unwrap();
    }

    #[test]
    fn a_hang_up_fails_at_once() {
        let (master, slave) = pty();
        drop(master);
        let started = Instant::now();
        let err = exchange(&slave, b"Q1\r", b'(', REPLY_TIMEOUT).unwrap_err();
        assert_ne!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn an_overlong_reply_is_refused() {
        let (master, slave) = pty();
        let fake = ups(
            master,
            b"(243.2 243.4 229.8 000 49.8 2.26 27.0 00000000 243.2 243.4 229.8 000 49.8",
        );
        let err = exchange(&slave, b"Q1\r", b'(', REPLY_TIMEOUT).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        fake.join().unwrap();
    }
}
