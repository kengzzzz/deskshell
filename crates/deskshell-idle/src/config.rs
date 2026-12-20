//! `idle.toml`: the step timeouts and lock before sleep.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The largest timeout whose milliseconds fit the protocol's `uint`.
pub const MAX_TIMEOUT: u32 = 4_294_967;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// Seconds of no input. 0 turns the step off.
    pub lock: u32,
    pub display_off: u32,
    pub suspend: u32,
    pub lock_before_sleep: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { lock: 600, display_off: 660, suspend: 1800, lock_before_sleep: true }
    }
}

pub fn path(config_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let config = config_home
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|home| !home.is_empty())
                .map(|home| Path::new(home).join(".config"))
        })?;
    Some(config.join("deskshell/idle.toml"))
}

/// A missing file gives the defaults. Every problem is a warning, and the key it touches keeps its
/// default, so a typo never turns the idle lock off.
pub fn load(path: Option<&Path>) -> (Config, Vec<String>) {
    let Some(path) = path else {
        return (
            Config::default(),
            vec![String::from(
                "neither XDG_CONFIG_HOME nor HOME is set, using the default timeouts",
            )],
        );
    };
    match fs::read_to_string(path) {
        Ok(text) => {
            let (config, mut warnings) = parse(&text);
            for warning in &mut warnings {
                *warning = format!("{}: {warning}", path.display());
            }
            (config, warnings)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => (Config::default(), Vec::new()),
        Err(err) => (
            Config::default(),
            vec![format!(
                "cannot read {}, using the defaults: {err}",
                path.display()
            )],
        ),
    }
}

pub fn parse(text: &str) -> (Config, Vec<String>) {
    let mut config = Config::default();
    let mut warnings = Vec::new();
    let table = match text.parse::<toml::Table>() {
        Ok(table) => table,
        Err(err) => {
            warnings.push(format!(
                "the file does not parse, using the defaults: {}",
                err.message()
            ));
            return (config, warnings);
        }
    };
    for (key, value) in &table {
        match key.as_str() {
            "lock" => timeout(key, value, &mut config.lock, &mut warnings),
            "display_off" => timeout(key, value, &mut config.display_off, &mut warnings),
            "suspend" => timeout(key, value, &mut config.suspend, &mut warnings),
            "lock_before_sleep" => match value.as_bool() {
                Some(on) => config.lock_before_sleep = on,
                None => warnings.push(format!(
                    "lock_before_sleep must be true or false, keeping {}",
                    config.lock_before_sleep
                )),
            },
            _ => warnings.push(format!("unknown key {key:?} is ignored")),
        }
    }
    (config, warnings)
}

fn timeout(key: &str, value: &toml::Value, slot: &mut u32, warnings: &mut Vec<String>) {
    match value
        .as_integer()
        .and_then(|secs| u32::try_from(secs).ok())
        .filter(|&secs| secs <= MAX_TIMEOUT)
    {
        Some(secs) => *slot = secs,
        None => warnings.push(format!(
            "{key} must be a whole number of seconds from 0 to {MAX_TIMEOUT}, keeping {slot}"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_old_hypridle_config() {
        let (config, warnings) = parse("");
        assert_eq!(config, Config::default());
        assert!(warnings.is_empty());
        assert_eq!(
            config,
            Config { lock: 600, display_off: 660, suspend: 1800, lock_before_sleep: true }
        );
    }

    #[test]
    fn each_key() {
        let (config, warnings) =
            parse("lock = 5\ndisplay_off = 8\nsuspend = 0\nlock_before_sleep = false\n");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(
            config,
            Config { lock: 5, display_off: 8, suspend: 0, lock_before_sleep: false }
        );
        assert_eq!(parse("lock = 7").0.lock, 7);
        assert_eq!(parse("display_off = 7").0.display_off, 7);
        assert_eq!(parse("suspend = 7").0.suspend, 7);
    }

    #[test]
    fn zero_and_the_upper_limit() {
        let (config, warnings) = parse("lock = 0\nsuspend = 4294967");
        assert!(warnings.is_empty());
        assert_eq!(config.lock, 0);
        assert_eq!(config.suspend, MAX_TIMEOUT);
        assert!(u64::from(MAX_TIMEOUT) * 1000 <= u64::from(u32::MAX));

        let (config, warnings) = parse("suspend = 4294968");
        assert_eq!(config.suspend, 1800);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn unknown_keys_warn_and_change_nothing() {
        let (config, warnings) = parse("lcok = 5\n[section]\nlock = 1");
        assert_eq!(config, Config::default());
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("lcok") || warnings[1].contains("lcok"));
    }

    #[test]
    fn bad_values_keep_that_key_default() {
        let (config, warnings) =
            parse("lock = -1\ndisplay_off = \"660\"\nsuspend = 1.5\nlock_before_sleep = \"no\"\n");
        assert_eq!(config, Config::default());
        assert_eq!(warnings.len(), 4, "{warnings:?}");

        let (config, warnings) = parse("lock = -5\ndisplay_off = 30");
        assert_eq!(config.lock, 600);
        assert_eq!(config.display_off, 30);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn a_broken_file_uses_every_default() {
        let (config, warnings) = parse("lock = 5\ndisplay_off = [");
        assert_eq!(config, Config::default());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("does not parse"));
    }

    #[test]
    fn path_prefers_xdg_config_home_and_treats_empty_as_unset() {
        let home = OsStr::new("/home/user");
        assert_eq!(
            path(Some(OsStr::new("/cfg")), Some(home)),
            Some(PathBuf::from("/cfg/deskshell/idle.toml"))
        );
        assert_eq!(
            path(Some(OsStr::new("")), Some(home)),
            Some(PathBuf::from(
                "/home/user/.config/deskshell/idle.toml"
            ))
        );
        assert_eq!(
            path(None, Some(home)),
            Some(PathBuf::from(
                "/home/user/.config/deskshell/idle.toml"
            ))
        );
        assert_eq!(path(None, Some(OsStr::new(""))), None);
        assert_eq!(path(None, None), None);
    }

    #[test]
    fn load_reads_a_file_and_a_missing_one_is_the_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "deskshell-idle-config-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("idle.toml");
        fs::write(&file, "lock = 5\nbogus = 1\n").unwrap();
        let (config, warnings) = load(Some(&file));
        assert_eq!(config.lock, 5);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with(&file.display().to_string()));

        let (config, warnings) = load(Some(&dir.join("missing.toml")));
        assert_eq!(config, Config::default());
        assert!(warnings.is_empty());

        let (config, warnings) = load(Some(&dir));
        assert_eq!(config, Config::default());
        assert_eq!(warnings.len(), 1);
        fs::remove_dir_all(&dir).unwrap();

        let (config, warnings) = load(None);
        assert_eq!(config, Config::default());
        assert_eq!(warnings.len(), 1);
    }
}
