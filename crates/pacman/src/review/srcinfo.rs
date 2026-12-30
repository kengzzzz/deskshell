//! `.SRCINFO`, the values of a PKGBUILD as text.

use super::files::Files;

pub const NAME: &str = ".SRCINFO";
/// makepkg's `known_hash_algos`.
const SUMS: [&str; 8] = [
    "cksums",
    "md5sums",
    "sha1sums",
    "sha224sums",
    "sha256sums",
    "sha384sums",
    "sha512sums",
    "b2sums",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SrcInfo {
    pub base: String,
    /// With the epoch and the release, as pacman shows it.
    pub version: String,
    /// `pkgver` alone.
    pub pkgver: String,
    pub packages: Vec<SrcPackage>,
    /// What stands outside of the packages. makepkg wants it before it builds.
    pub depends: Vec<String>,
    pub make_depends: Vec<String>,
    pub check_depends: Vec<String>,
    pub sources: Vec<String>,
    /// For each source whether a checksum is given, so not `SKIP`.
    pub summed: Vec<bool>,
    pub keys: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SrcPackage {
    pub name: String,
    pub install: Option<String>,
    pub depends: Vec<String>,
    pub provides: Vec<String>,
}

/// The lines of one section. An empty value stands for "none".
struct Section<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Section<'a> {
    fn last(&self, key: &str) -> Option<&'a str> {
        self.0
            .iter()
            .rev()
            .find(|(own, _)| *own == key)
            .map(|(_, value)| *value)
    }

    fn all(&self, key: &str) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .filter(move |(own, _)| *own == key)
            .map(|(_, value)| *value)
    }
}

fn owned<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    values
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect()
}

impl SrcInfo {
    /// `machine` picks the keys for one architecture, such as `depends_x86_64`.
    pub fn parse(text: &str, machine: &str) -> Result<Self, String> {
        let mut base = Section(Vec::new());
        let mut packages: Vec<Section<'_>> = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(format!("line {} has no value", index + 1));
            };
            let (key, value) = (key.trim(), value.trim());
            if (key == "pkgbase") != base.0.is_empty() {
                return Err(format!(
                    "line {} is not where pkgbase belongs",
                    index + 1
                ));
            }
            if key == "pkgname" {
                if packages
                    .iter()
                    .any(|package| package.last("pkgname") == Some(value))
                {
                    return Err(format!("line {} repeats a package", index + 1));
                }
                packages.push(Section(Vec::new()));
            }
            packages
                .last_mut()
                .unwrap_or(&mut base)
                .0
                .push((key, value));
        }
        let need = |section: &Section<'_>, key: &str| {
            section
                .last(key)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| format!("{key} is missing"))
        };
        let name = need(&base, "pkgbase")?;
        let pkgver = need(&base, "pkgver")?;
        let pkgrel = need(&base, "pkgrel")?;
        let version = match base.last("epoch") {
            None | Some("" | "0") => format!("{pkgver}-{pkgrel}"),
            Some(epoch) => format!("{epoch}:{pkgver}-{pkgrel}"),
        };
        if packages.is_empty() {
            return Err(String::from("pkgname is missing"));
        }
        let suffixed = |key: &str| [key.to_owned(), format!("{key}_{machine}")];
        let both = |key: &str| {
            let keys = suffixed(key);
            owned(
                keys.iter()
                    .flat_map(|key| base.all(key)),
            )
        };
        // A package's own list replaces the one of the base, for each key alone.
        let own = |package: &Section<'_>, key: &str| {
            let keys = suffixed(key);
            owned(keys.iter().flat_map(|key| {
                let section = if package.last(key).is_some() { package } else { &base };
                section.all(key).collect::<Vec<_>>()
            }))
        };
        let packages = packages
            .iter()
            .map(|package| {
                Ok(SrcPackage {
                    name: need(package, "pkgname")?,
                    install: package
                        .last("install")
                        .or(base.last("install"))
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned),
                    depends: own(package, "depends"),
                    provides: own(package, "provides"),
                })
            })
            .collect::<Result<_, String>>()?;
        let mut sources = Vec::new();
        let mut summed = Vec::new();
        for suffix in ["", &format!("_{machine}")] {
            let start = summed.len();
            sources.extend(
                base.all(&format!("source{suffix}"))
                    .map(str::to_owned),
            );
            summed.resize(sources.len(), false);
            for sums in SUMS {
                for (summed, sum) in summed[start..]
                    .iter_mut()
                    .zip(base.all(&format!("{sums}{suffix}")))
                {
                    *summed |= !matches!(sum, "" | "SKIP");
                }
            }
        }
        Ok(Self {
            base: name,
            version,
            pkgver,
            packages,
            depends: both("depends"),
            make_depends: both("makedepends"),
            check_depends: both("checkdepends"),
            sources,
            summed,
            keys: owned(base.all("validpgpkeys")),
        })
    }

    pub fn of(files: &Files, machine: &str) -> Result<Self, String> {
        let file = files
            .get(NAME)
            .ok_or_else(|| format!("{NAME} is missing"))?;
        let text = file
            .text()
            .ok_or_else(|| format!("{NAME} is not text"))?;
        Self::parse(text, machine).map_err(|error| format!("{NAME}: {error}"))
    }

    pub fn package(&self, name: &str) -> Option<&SrcPackage> {
        self.packages
            .iter()
            .find(|package| package.name == name)
    }
}

/// Whether all of `key` is the name of a checksum array, for one architecture too.
pub(super) fn is_sums(key: &str) -> bool {
    let (name, machine) = key.split_once('_').unwrap_or((key, ""));
    SUMS.contains(&name)
        && machine
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPLIT: &str = "\
# made by makepkg
pkgbase = example-tool
\tpkgdesc = A made-up tool = with more
\tpkgver = 1.2
\tpkgrel = 3
\tepoch = 2
\tinstall = example-tool.install
\tarch = x86_64
\tarch = aarch64
\tcheckdepends = python
\tmakedepends = cargo
\tmakedepends_x86_64 = nasm
\tmakedepends_aarch64 = clang
\tdepends = glibc
\tdepends_x86_64 = example-lib>=2
\tsource = example-tool-1.2.tar.gz::https://example.org/v1.2.tar.gz
\tsource = local.patch
\tsource_x86_64 = https://example.org/x86.bin
\tsource_aarch64 = https://example.org/arm.bin
\tvalidpgpkeys = 0123456789ABCDEF0123456789ABCDEF01234567
\tsha256sums = aaaaaaaa
\tsha256sums = SKIP
\tb2sums = SKIP
\tb2sums = SKIP
\tsha256sums_x86_64 = SKIP
\tsha256sums_aarch64 = bbbbbbbb

pkgname = example-tool

pkgname = example-tool-docs
\tinstall =
\tdepends =
\tprovides = example-docs=1.2
";

    #[test]
    fn reads_a_split_package_for_this_machine() {
        let info = SrcInfo::parse(SPLIT, "x86_64").unwrap();
        assert_eq!(info.base, "example-tool");
        assert_eq!(info.version, "2:1.2-3");
        assert_eq!(info.pkgver, "1.2");
        assert_eq!(info.depends, ["glibc", "example-lib>=2"]);
        assert_eq!(info.make_depends, ["cargo", "nasm"]);
        assert_eq!(info.check_depends, ["python"]);
        assert_eq!(
            info.sources,
            [
                "example-tool-1.2.tar.gz::https://example.org/v1.2.tar.gz",
                "local.patch",
                "https://example.org/x86.bin"
            ]
        );
        assert_eq!(info.summed, [true, false, false]);
        assert_eq!(
            info.keys,
            ["0123456789ABCDEF0123456789ABCDEF01234567"]
        );
        assert_eq!(
            info.packages,
            [
                SrcPackage {
                    name: String::from("example-tool"),
                    install: Some(String::from("example-tool.install")),
                    depends: vec![String::from("glibc"), String::from("example-lib>=2")],
                    provides: Vec::new(),
                },
                SrcPackage {
                    name: String::from("example-tool-docs"),
                    install: None,
                    // An empty value replaces only its own key.
                    depends: vec![String::from("example-lib>=2")],
                    provides: vec![String::from("example-docs=1.2")],
                },
            ]
        );
        let arm = SrcInfo::parse(SPLIT, "aarch64").unwrap();
        assert_eq!(arm.make_depends, ["cargo", "clang"]);
        assert_eq!(arm.summed, [true, false, true]);
    }

    #[test]
    fn an_epoch_of_zero_is_none() {
        let text = |epoch: &str| {
            format!("pkgbase = a\npkgver = 1\npkgrel = 1\nepoch = {epoch}\npkgname = a\n")
        };
        let version = |epoch| {
            SrcInfo::parse(&text(epoch), "x86_64")
                .unwrap()
                .version
        };
        assert_eq!(version("0"), "1-1");
        assert_eq!(version(""), "1-1");
        assert_eq!(version("1"), "1:1-1");
    }

    #[test]
    fn a_broken_one_names_the_reason() {
        for (text, reason) in [
            ("", "pkgbase is missing"),
            (
                "pkgver = 1\n",
                "line 1 is not where pkgbase belongs",
            ),
            (
                "pkgbase = a\npkgrel = 1\npkgname = a\n",
                "pkgver is missing",
            ),
            (
                "pkgbase = a\npkgver = 1\npkgname = a\n",
                "pkgrel is missing",
            ),
            (
                "pkgbase = a\npkgver = 1\npkgrel = 1\n",
                "pkgname is missing",
            ),
            ("pkgbase = a\npkgver\n", "line 2 has no value"),
            (
                "pkgbase = a\npkgbase = b\n",
                "line 2 is not where pkgbase belongs",
            ),
            (
                "pkgbase = a\npkgver = 1\npkgrel = 1\npkgname = a\npkgname = a\n",
                "line 5 repeats a package",
            ),
        ] {
            assert_eq!(
                SrcInfo::parse(text, "x86_64").unwrap_err(),
                reason,
                "{text}"
            );
        }
    }
}
