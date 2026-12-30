//! What has to be installed before a package can be built.

use std::io::Read as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::dep::Dep;
use super::srcinfo::SrcInfo;
use crate::db::{self, Local, ReadError};
use crate::{Config, PacmanConf, aur, fetch};

const DEADLINE: Duration = Duration::from_secs(30);
const GPG_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Needs {
    /// Official packages that the Install run brings along.
    pub tools: Vec<Tool>,
    pub choices: Vec<Choice>,
    /// Dependencies as `.SRCINFO` writes them.
    pub aur_only: Vec<String>,
    /// Sentences about dependencies that the official package of that name does not help with.
    pub unfit: Vec<String>,
    /// Name and version of an update that waits too.
    pub waits_for: Vec<String>,
    /// The signing keys when none of them is there. Each is 40 hex digits.
    pub keys: Vec<String>,
    /// Why the question has no answer.
    pub unknown: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub version: String,
}

/// Several official packages fit, and the maintainer installs one by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub need: String,
    pub packages: Vec<String>,
}

impl Needs {
    /// Whether the package waits. Missing tools alone do not hold it back.
    pub fn blocks(&self) -> bool {
        !(self.choices.is_empty()
            && self.aur_only.is_empty()
            && self.unfit.is_empty()
            && self.waits_for.is_empty()
            && self.keys.is_empty()
            && self.unknown.is_none())
    }
}

/// What the approved `packages` of a base still need. Reads the databases of the last check,
/// and asks the AUR only when an installed AUR package is too old. Blocking.
pub fn needs(config: &Config, srcinfo: &SrcInfo, packages: &[String]) -> Needs {
    let mut needs = Needs::default();
    let result = depends(config, srcinfo, packages, &mut needs)
        .and_then(|()| keys(&config.gpg, GPG_LIMIT, srcinfo, &mut needs));
    needs.unknown = result.err();
    needs
}

fn depends(
    config: &Config,
    srcinfo: &SrcInfo,
    packages: &[String],
    needs: &mut Needs,
) -> Result<(), String> {
    let (conf, local) = crate::read_system(config).map_err(|err| err.to_string())?;
    let wanted = wanted(srcinfo, packages);
    let missing: Vec<&str> = wanted
        .into_iter()
        .filter(|text| {
            let dep = Dep::parse(text);
            !local.iter().any(|package| {
                dep.met_by(
                    &package.name,
                    &package.version,
                    package.provides.lines(),
                )
            })
        })
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut old = Vec::new();
    let found = official(config, &conf, &missing)?;
    for (need, found) in missing.into_iter().zip(found) {
        let name = Dep::parse(need).name;
        let (mut fitting, others): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|found| found.fits);
        // As pacman does, the package with the name goes before the ones that provide it.
        if let Some(own) = fitting
            .iter()
            .position(|found| found.name == name)
        {
            fitting.swap(0, own);
            fitting.truncate(1);
        }
        match fitting.as_slice() {
            [] if !others
                .iter()
                .any(|other| other.name == name)
                && waits(&local, name) =>
            {
                old.push(need);
            }
            [] if others.is_empty() => needs.aur_only.push(need.to_owned()),
            [] => {
                let others: Vec<String> = others
                    .iter()
                    .map(|other| format!("{} {}", other.name, other.version))
                    .collect();
                needs.unfit.push(format!(
                    "Needs {need}. The repository has {}",
                    others.join(" and ")
                ));
            }
            // `pacman -S` without questions upgrades it all the same.
            [own]
                if own.ignored
                    || local
                        .iter()
                        .any(|package| package.name == own.name && package.ignored) =>
            {
                needs.unfit.push(format!(
                    "Needs {need}. pacman.conf holds {} back",
                    own.name
                ));
            }
            [_] => needs.tools.extend(
                fitting
                    .pop()
                    .map(|found| Tool { name: found.name, version: found.version }),
            ),
            _ => needs.choices.push(Choice {
                need: need.to_owned(),
                packages: fitting
                    .into_iter()
                    .map(|found| found.name)
                    .collect(),
            }),
        }
    }
    let mut tools = std::mem::take(&mut needs.tools);
    tools.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    tools.dedup();
    needs.choices.retain(|choice| {
        !tools
            .iter()
            .any(|tool| choice.packages.contains(&tool.name))
    });
    needs.tools = tools;
    older(config, &old, needs)
}

/// The dependencies in the order to show them, each once.
fn wanted<'a>(srcinfo: &'a SrcInfo, packages: &[String]) -> Vec<&'a str> {
    let covered: Vec<_> = packages
        .iter()
        .filter_map(|name| srcinfo.package(name))
        .collect();
    // The packages of one result come together.
    let together = |text: &str| {
        let dep = Dep::parse(text);
        covered.iter().any(|package| {
            dep.met_by(
                &package.name,
                &srcinfo.version,
                package
                    .provides
                    .iter()
                    .map(String::as_str),
            )
        })
    };
    let own = covered
        .iter()
        .flat_map(|package| &package.depends)
        .filter(|text| !together(text));
    let mut wanted: Vec<&str> = Vec::new();
    for text in srcinfo
        .depends
        .iter()
        .chain(&srcinfo.make_depends)
        .chain(&srcinfo.check_depends)
        .chain(own)
    {
        if !wanted.contains(&text.as_str()) {
            wanted.push(text);
        }
    }
    wanted
}

struct Found {
    name: String,
    version: String,
    fits: bool,
    ignored: bool,
}

/// For each of `missing` the official packages that have or provide its name. The first repo
/// with a package counts, because pacman installs that one.
fn official(
    config: &Config,
    conf: &PacmanConf,
    missing: &[&str],
) -> Result<Vec<Vec<Found>>, String> {
    let deadline = Instant::now() + DEADLINE;
    let deps: Vec<Dep<'_>> = missing
        .iter()
        .map(|text| Dep::parse(text))
        .collect();
    let mut found: Vec<Vec<Found>> = missing
        .iter()
        .map(|_| Vec::new())
        .collect();
    for repo in &conf.repos {
        let path = config
            .sync_dir
            .join(format!("{}.db", repo.name));
        db::read_sync(&path, &config.limits, deadline, |desc| {
            for (dep, found) in deps.iter().zip(&mut found) {
                let named = desc.name == dep.name
                    || desc
                        .provides
                        .lines()
                        .any(|text| Dep::parse(text).name == dep.name);
                if named
                    && !found
                        .iter()
                        .any(|found| found.name == desc.name)
                {
                    found.push(Found {
                        name: desc.name.to_owned(),
                        version: desc.version.to_owned(),
                        fits: dep.met_by(desc.name, desc.version, desc.provides.lines()),
                        ignored: conf.ignored(desc.name, desc.groups),
                    });
                }
            }
        })
        .map_err(|error| {
            let error = match error {
                ReadError::TimedOut => "it took too long",
                ReadError::Bad(ref error) => error,
            };
            format!(
                "the {} database cannot be read: {error}",
                repo.name
            )
        })?;
    }
    Ok(found)
}

/// Whether the package is there and only too old. No repo has it, so it is from the AUR.
fn waits(local: &[Local], name: &str) -> bool {
    local
        .iter()
        .any(|package| package.name == name && !package.ignored)
}

/// Whether the AUR has a new enough version of the installed packages that `old` names.
fn older(config: &Config, old: &[&str], needs: &mut Needs) -> Result<(), String> {
    if old.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = old
        .iter()
        .map(|text| Dep::parse(text).name)
        .collect();
    let infos = aur::info(
        &fetch::agent(config.env_proxy),
        &config.aur,
        &names,
        Instant::now() + DEADLINE,
    )
    .map_err(|error| format!("the AUR did not answer: {error}"))?;
    for text in old {
        let dep = Dep::parse(text);
        match infos
            .iter()
            .find(|info| dep.fits(&info.name, &info.version))
        {
            Some(info) => needs
                .waits_for
                .push(format!("{} {}", info.name, info.version)),
            None => needs.aur_only.push((*text).to_owned()),
        }
    }
    Ok(())
}

/// A key goes to gpg and into a command to copy, so nothing but 40 hex digits passes.
fn keys(gpg: &Path, limit: Duration, srcinfo: &SrcInfo, needs: &mut Needs) -> Result<(), String> {
    if srcinfo.keys.is_empty() {
        return Ok(());
    }
    let keys: Vec<&String> = srcinfo
        .keys
        .iter()
        .filter(|key| {
            key.len() == 40
                && key
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
        })
        .collect();
    if keys.is_empty() {
        return Err(String::from(
            "the signing keys in .SRCINFO are not 40 hex digits",
        ));
    }
    // gpg fails when one of the keys is missing, so only its output counts.
    let output = output_within(
        Command::new(gpg)
            .args(["--batch", "--no-auto-check-trustdb", "--with-colons", "--list-keys", "--"])
            .args(&keys),
        limit,
    )
    .map_err(|error| format!("the signing keys could not be checked: {error}"))?;
    let output = String::from_utf8_lossy(&output);
    let there = output
        .lines()
        .filter_map(|line| line.strip_prefix("fpr:"))
        .filter_map(|line| line.split(':').nth(8))
        .any(|own| {
            keys.iter()
                .any(|key| key.eq_ignore_ascii_case(own))
        });
    if !there {
        needs.keys = keys.into_iter().cloned().collect();
    }
    Ok(())
}

fn output_within(gpg: &mut Command, limit: Duration) -> Result<Vec<u8>, String> {
    let mut child = gpg
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|err| format!("gpg did not start: {err}"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("gpg has no output")?;
    let (send, receive) = mpsc::channel();
    // Not joined, because a program that gpg started can hold the pipe open.
    thread::spawn(move || {
        let mut output = Vec::new();
        if stdout.read_to_end(&mut output).is_ok() {
            let _ = send.send(output);
        }
    });
    let output = receive.recv_timeout(limit);
    if output.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    output.map_err(|_| String::from("gpg did not answer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gpg_that_does_not_answer() {
        let srcinfo = SrcInfo {
            keys: vec![String::from("0123456789ABCDEF0123456789ABCDEF01234567")],
            ..SrcInfo::default()
        };
        let gpg = Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/slow-gpg"
        ));
        let mut needs = Needs::default();
        let started = Instant::now();
        assert_eq!(
            keys(
                gpg,
                Duration::from_millis(50),
                &srcinfo,
                &mut needs
            )
            .unwrap_err(),
            "the signing keys could not be checked: gpg did not answer"
        );
        assert!(started.elapsed() < Duration::from_secs(10));
        assert_eq!(
            needs,
            Needs::default(),
            "it does not say that a key is missing"
        );
    }
}
