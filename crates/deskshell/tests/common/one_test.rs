//! Runs an offscreen program as one test that cargo and nextest can list.

use std::process::ExitCode;

use libtest_mimic::{Arguments, Trial};

pub fn run(test: fn()) -> ExitCode {
    let mut args = Arguments::from_args();
    // One thread means the main thread, so the variables that main sets stay safe.
    args.test_threads = Some(1);
    let trial = Trial::test("renders", move || {
        test();
        Ok(())
    });
    libtest_mimic::run(&args, vec![trial]).exit_code()
}
