//! The kinds of a run, and what each one is started with.

use deskshell_pacman::review::{Digest, valid_name};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Also a state line without a kind, as an older runner sends.
    #[default]
    Install,
    AurBuild,
    AurInstall,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::AurBuild => "aur-build",
            Self::AurInstall => "aur-install",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "install" => Some(Self::Install),
            "aur-build" => Some(Self::AurBuild),
            "aur-install" => Some(Self::AurInstall),
            _ => None,
        }
    }

    pub fn asks_pin(self) -> bool {
        self != Self::AurBuild
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// `tools` are the build tools that the approved AUR packages need, by package name.
    Install {
        total: u32,
        tools: Vec<String>,
    },
    AurBuild {
        bases: Vec<(String, Digest)>,
    },
    /// `id` is `Ready::id` of what the sheet showed.
    AurInstall {
        id: Digest,
        total: u32,
    },
}

impl Launch {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Install { .. } => Kind::Install,
            Self::AurBuild { .. } => Kind::AurBuild,
            Self::AurInstall { .. } => Kind::AurInstall,
        }
    }

    pub fn total(&self) -> u32 {
        match self {
            Self::Install { total, .. } | Self::AurInstall { total, .. } => *total,
            Self::AurBuild { bases } => u32::try_from(bases.len()).unwrap_or(u32::MAX),
        }
    }

    /// The arguments of `update-run` after `--id`. The names come last, as both lists take the
    /// rest of the line.
    pub fn args(&self) -> Vec<String> {
        match self {
            Self::Install { total, tools } => {
                let mut args = vec![String::from("--total"), total.to_string()];
                if !tools.is_empty() {
                    args.push(String::from("--tools"));
                    args.extend(tools.iter().cloned());
                }
                args
            }
            Self::AurBuild { bases } => std::iter::once(String::from("--aur-build"))
                .chain(
                    bases
                        .iter()
                        .map(|(base, digest)| format!("{base}={digest}")),
                )
                .collect(),
            Self::AurInstall { id, total } => vec![
                String::from("--total"),
                total.to_string(),
                String::from("--aur-install"),
                id.to_string(),
            ],
        }
    }
}

/// One `BASE=DIGEST` argument.
pub fn parse_base(text: &str) -> Option<(String, Digest)> {
    let (base, digest) = text.split_once('=')?;
    if !valid_name(base) {
        return None;
    }
    Some((base.to_owned(), digest.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn kinds_read_back() {
        for kind in [Kind::Install, Kind::AurBuild, Kind::AurInstall] {
            assert_eq!(Kind::parse(kind.name()), Some(kind));
        }
        assert_eq!(Kind::parse(""), None);
        assert_eq!(Kind::default(), Kind::Install);
        assert!(Kind::Install.asks_pin() && Kind::AurInstall.asks_pin());
        assert!(!Kind::AurBuild.asks_pin());
    }

    #[test]
    fn a_base_argument_reads_back() {
        let digest: Digest = DIGEST.parse().unwrap();
        let bases = vec![(String::from("example-tool"), digest)];
        let args = Launch::AurBuild { bases: bases.clone() }.args();
        assert_eq!(args[0], "--aur-build");
        assert_eq!(parse_base(&args[1]), Some(bases[0].clone()));
        for bad in [
            String::from("example-tool"),
            format!("={DIGEST}"),
            format!("../x={DIGEST}"),
            format!("a/b={DIGEST}"),
            format!("-x={DIGEST}"),
            format!(".x={DIGEST}"),
            format!("a b={DIGEST}"),
            String::from("example-tool=12"),
        ] {
            assert_eq!(parse_base(&bad), None, "{bad}");
        }
    }
}
