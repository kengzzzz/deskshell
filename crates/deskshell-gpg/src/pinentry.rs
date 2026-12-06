//! gpg-agent's pinentry, found in `/proc` for ssh signatures, whose protocol never reports one.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

use crate::sys;
use crate::waits::{Block, Event, OpId, Waits};

const POLL: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub struct Pinentries {
    proc: PathBuf,
    uid: u32,
}

impl Pinentries {
    pub fn new(proc: &Path) -> Self {
        Self { proc: proc.to_path_buf(), uid: sys::uid() }
    }

    /// This user's gpg-agent processes.
    fn agents(&self) -> Vec<i32> {
        let Ok(entries) = fs::read_dir(&self.proc) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| {
                let pid = entry
                    .ok()?
                    .file_name()
                    .to_str()?
                    .parse()
                    .ok()?;
                (self.name_is(pid, "gpg-agent") && self.owned(pid)).then_some(pid)
            })
            .collect()
    }

    /// gpg-agent forks a pinentry from whichever thread asks, so every thread's children count.
    fn find(&self, agents: &[i32], skip: Option<i32>) -> Option<i32> {
        for agent in agents {
            let Ok(tasks) = fs::read_dir(self.pid_dir(*agent).join("task")) else {
                continue;
            };
            for task in tasks.flatten() {
                let Ok(children) = fs::read_to_string(task.path().join("children")) else {
                    continue;
                };
                let found = children
                    .split_ascii_whitespace()
                    .filter_map(|pid| pid.parse().ok())
                    .find(|&pid| Some(pid) != skip && self.name_starts(pid, "pinentry"));
                if found.is_some() {
                    return found;
                }
            }
        }
        None
    }

    fn pid_dir(&self, pid: i32) -> PathBuf {
        self.proc.join(pid.to_string())
    }

    fn name(&self, pid: i32) -> Option<String> {
        fs::read_to_string(self.pid_dir(pid).join("comm")).ok()
    }

    fn name_is(&self, pid: i32, name: &str) -> bool {
        self.name(pid)
            .is_some_and(|comm| comm.trim_end() == name)
    }

    fn name_starts(&self, pid: i32, prefix: &str) -> bool {
        self.name(pid)
            .is_some_and(|comm| comm.starts_with(prefix))
    }

    /// The real uid from `status`, since a process that is not dumpable has root's files.
    fn owned(&self, pid: i32) -> bool {
        let Ok(status) = fs::read_to_string(self.pid_dir(pid).join("status")) else {
            return false;
        };
        status
            .lines()
            .find_map(|line| line.strip_prefix("Uid:"))
            .and_then(|ids| ids.split_ascii_whitespace().next())
            .and_then(|uid| uid.parse::<u32>().ok())
            == Some(self.uid)
    }
}

/// Blocks `op` while one of gpg-agent's pinentries runs. Runs until aborted.
pub async fn watch(pinentries: Arc<Pinentries>, op: OpId, waits: Waits) {
    let mut agents = Vec::new();
    let mut done = None;
    loop {
        if agents.is_empty() {
            agents = pinentries.agents();
        }
        // An exited pinentry stays listed until gpg-agent reaps it.
        if let Some(pid) = pinentries.find(&agents, done) {
            let block = Block::Pinentry(pid);
            waits.send(Event::Block(op, block));
            process_exit(pid).await;
            waits.send(Event::Unblock(op, block));
            done = Some(pid);
        }
        tokio::time::sleep(POLL).await;
    }
}

pub async fn process_exit(pid: i32) {
    if let Ok(pidfd) = sys::pidfd_open(pid)
        // SAFETY: the AsyncFd owns the OwnedFd, which stays open and keeps its number
        // until the AsyncFd drops it.
        && let Ok(pidfd) = unsafe { AsyncFd::register_with_interest(pidfd, Interest::READABLE) }
        && pidfd.readable().await.is_ok()
    {
        return;
    }
    while sys::process_exists(pid) {
        tokio::time::sleep(POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use std::process::{Child, Command};

    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::test_dir::{TempDir, forking};

    const AGENT: i32 = 4242;
    const ROOT_AGENT: i32 = 4343;

    fn process(proc: &Path, pid: i32, comm: &str, uid: u32) {
        let dir = proc.join(pid.to_string());
        fs::create_dir_all(dir.join("task")).unwrap();
        fs::write(dir.join("comm"), format!("{comm}\n")).unwrap();
        fs::write(
            dir.join("status"),
            format!("Name:\t{comm}\nUmask:\t0077\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
        )
        .unwrap();
    }

    fn children(proc: &Path, pid: i32, task: i32, list: &[i32]) {
        let dir = proc.join(format!("{pid}/task/{task}"));
        fs::create_dir_all(&dir).unwrap();
        let text: String = list
            .iter()
            .map(|child| format!("{child} "))
            .collect();
        fs::write(dir.join("children"), text).unwrap();
    }

    fn sleeper(seconds: &str) -> Child {
        let _fork = forking();
        Command::new("sleep")
            .arg(seconds)
            .spawn()
            .unwrap()
    }

    #[test]
    fn finds_a_pinentry_of_this_users_agent_on_any_thread() {
        let dir = TempDir::new("pinentry-find");
        let proc = dir.path();
        let uid = sys::uid();
        process(proc, AGENT, "gpg-agent", uid);
        process(proc, ROOT_AGENT, "gpg-agent", uid + 1);
        process(proc, 10, "scdaemon", uid);
        process(proc, 11, "pinentry-gnome3", uid);
        process(proc, 12, "pinentry-curses", uid + 1);
        process(proc, 13, "pinentry-qt", uid);
        fs::create_dir(proc.join("self")).unwrap();
        children(proc, AGENT, AGENT, &[10]);
        children(proc, ROOT_AGENT, ROOT_AGENT, &[12]);
        let pinentries = Pinentries::new(proc);
        let agents = pinentries.agents();
        assert_eq!(agents, [AGENT]);
        assert_eq!(pinentries.find(&agents, None), None);

        children(proc, AGENT, AGENT + 1, &[11]);
        assert_eq!(pinentries.find(&agents, None), Some(11));
        assert_eq!(pinentries.find(&agents, Some(11)), None);
        children(proc, AGENT, AGENT + 1, &[11, 13]);
        assert_eq!(pinentries.find(&agents, Some(11)), Some(13));
        assert_eq!(pinentries.find(&[], None), None);
    }

    fn drain(events: &mut UnboundedReceiver<Event>) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(event) = events.try_recv() {
            out.push(event);
        }
        out
    }

    async fn next(events: &mut UnboundedReceiver<Event>) -> Event {
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_watch_blocks_while_a_pinentry_runs() {
        let dir = TempDir::new("pinentry-watch");
        let proc = dir.path();
        process(proc, AGENT, "gpg-agent", sys::uid());
        children(proc, AGENT, AGENT, &[]);
        let (waits, mut events) = Waits::channel();
        let task = tokio::spawn(watch(Arc::new(Pinentries::new(proc)), 7, waits));
        tokio::time::sleep(POLL * 2).await;
        assert_eq!(drain(&mut events), []);

        let mut pinentry = sleeper("0.3");
        let pid = pinentry.id() as i32;
        process(proc, pid, "pinentry-gnome3", sys::uid());
        children(proc, AGENT, AGENT, &[pid]);
        assert_eq!(
            next(&mut events).await,
            Event::Block(7, Block::Pinentry(pid))
        );
        pinentry.wait().unwrap();
        assert_eq!(
            next(&mut events).await,
            Event::Unblock(7, Block::Pinentry(pid))
        );
        tokio::time::sleep(POLL * 3).await;
        assert_eq!(
            drain(&mut events),
            [],
            "a pinentry still listed counts once"
        );
        task.abort();
    }
}
