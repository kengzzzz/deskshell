//! `deskshell keepalive`: the GPU keepalive helper, run by the system service during games.

use std::ffi::OsString;
use std::process::ExitCode;

use deskshell_system::keepalive;

use crate::{EXIT_USAGE, fail};

pub(crate) fn main(args: &[OsString]) -> ExitCode {
    // SAFETY: nothing in this process uses an fd above stderr yet.
    unsafe { libc::close_range(3, libc::c_uint::MAX, 0) };
    let paused = match args {
        [] => false,
        [flag] if flag == keepalive::PAUSED => true,
        _ => {
            return fail(
                EXIT_USAGE,
                &"usage: deskshell keepalive [--paused]",
            );
        }
    };
    crate::update_cmd::init_logging();
    keepalive::helper(paused)
}
