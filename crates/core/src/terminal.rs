//! The terminal the shell opens, and the class of its floating windows.

pub const PROGRAM: &str = "kitty";
pub const FLOATING_CLASS: &str = "deskshell-floating";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    Floating,
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Close,
    Hold,
}

pub fn argv(window: Window, exit: Exit, command: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut argv = vec![PROGRAM.to_owned()];
    if window == Window::Floating {
        argv.extend([String::from("--class"), FLOATING_CLASS.to_owned()]);
    }
    if exit == Exit::Hold {
        argv.push(String::from("--hold"));
    }
    argv.push(String::from("--"));
    argv.extend(command);
    argv
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(window: Window, exit: Exit, command: &[&str]) -> Vec<String> {
        argv(
            window,
            exit,
            command
                .iter()
                .map(|arg| (*arg).to_owned()),
        )
    }

    #[test]
    fn the_five_call_sites() {
        assert_eq!(
            run(
                Window::Floating,
                Exit::Close,
                &["/usr/bin/deskshell", "update-terminal"]
            ),
            [
                "kitty",
                "--class",
                "deskshell-floating",
                "--",
                "/usr/bin/deskshell",
                "update-terminal"
            ]
        );
        assert_eq!(
            run(
                Window::Floating,
                Exit::Hold,
                &["cat", "/cache/desktop/system-update.log"]
            ),
            [
                "kitty",
                "--class",
                "deskshell-floating",
                "--hold",
                "--",
                "cat",
                "/cache/desktop/system-update.log"
            ]
        );
        assert_eq!(
            run(Window::Floating, Exit::Close, &["nmtui"]),
            ["kitty", "--class", "deskshell-floating", "--", "nmtui"]
        );
        assert_eq!(
            run(Window::Default, Exit::Close, &["htop"]),
            ["kitty", "--", "htop"]
        );
        assert_eq!(
            run(
                Window::Default,
                Exit::Hold,
                &["/bin/zsh", "-c", "ls -la"]
            ),
            ["kitty", "--hold", "--", "/bin/zsh", "-c", "ls -la"]
        );
    }

    #[test]
    fn the_command_follows_the_separator_unchanged() {
        assert_eq!(
            run(
                Window::Default,
                Exit::Close,
                &["--hold", "--class", "x"]
            ),
            ["kitty", "--", "--hold", "--class", "x"],
            "an option-shaped first word reaches the program"
        );
        assert_eq!(
            run(
                Window::Floating,
                Exit::Hold,
                &["tool", "--flag", "two words", "-x", ""]
            ),
            [
                "kitty",
                "--class",
                "deskshell-floating",
                "--hold",
                "--",
                "tool",
                "--flag",
                "two words",
                "-x",
                ""
            ]
        );
        assert_eq!(
            run(Window::Default, Exit::Close, &[]),
            ["kitty", "--"]
        );
    }
}
