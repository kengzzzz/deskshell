//! The shell's side of the event sounds.

use deskshell_media::sound::{self, Sound};
use iced::Task;

use super::screenshot_link::locked;
use super::{Message, Shell};

impl Shell {
    pub(super) fn play(&self, sound: Sound) -> Task<Message> {
        match self.bar.links().sounds.clone() {
            Some(socket) => {
                Task::future(async move { sound::play(&socket, sound).await }).discard()
            }
            None => Task::none(),
        }
    }

    pub(super) fn touch_sound(&mut self) -> Task<Message> {
        let auth = &self.auth.state;
        let silent = self.bar.dnd() || auth.wait_locked();
        match self
            .touch_sound
            .follow(auth.touch(), silent)
        {
            Some(generation) => {
                let systemd = self.systemd.clone();
                Task::future(async move {
                    Message::TouchSound { generation, locked: locked(systemd).await }
                })
            }
            None => Task::none(),
        }
    }

    pub(super) fn touch_sound_read(&mut self, generation: u64, locked: bool) -> Task<Message> {
        if self
            .touch_sound
            .answer(generation, locked)
            && !self.bar.dnd()
        {
            self.play(Sound::Attention)
        } else {
            Task::none()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;
    use std::path::PathBuf;
    use std::time::Duration;

    use deskshell_auth::touch::TouchState;
    use deskshell_notify::{Command as NotifyCommand, Extra, State as NotifyState, Urgency};
    use deskshell_system::Effect as SystemEffect;
    use iced::futures::StreamExt;
    use iced_test::runtime::Action;
    use iced_test::runtime::task::into_stream;
    use tokio::sync::{mpsc, watch};

    use super::*;
    use crate::auth;
    use crate::services::Links;
    use crate::shell::Boot;
    use crate::shell::bars::{self, BarState, Event};

    const WAITING: TouchState =
        TouchState { gpg: None, u2f: Some(true), gpg_overdue: false, u2f_overdue: false };
    const OVERDUE: TouchState = TouchState { u2f_overdue: true, ..WAITING };

    /// A pulse socket that hangs up on everyone. Each try to play is one connection.
    struct Speaker {
        dir: PathBuf,
        listener: UnixListener,
    }

    impl Speaker {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("dsh-sound-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            let listener = UnixListener::bind(dir.join("pulse")).unwrap();
            listener.set_nonblocking(true).unwrap();
            Self { dir, listener }
        }

        async fn plays(&self, task: Task<Message>) -> usize {
            let run = messages(task);
            tokio::pin!(run);
            let mut plays = 0;
            loop {
                tokio::select! {
                    messages = &mut run => {
                        assert!(messages.is_empty(), "{messages:?}");
                        return plays + usize::from(self.listener.accept().is_ok());
                    }
                    () = tokio::time::sleep(Duration::from_millis(5)) => {
                        plays += usize::from(self.listener.accept().is_ok());
                    }
                }
            }
        }
    }

    impl Drop for Speaker {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn messages(task: Task<Message>) -> Vec<Message> {
        let mut messages = Vec::new();
        if let Some(mut stream) = into_stream(task) {
            while let Some(action) = stream.next().await {
                if let Action::Output(message) = action {
                    messages.push(message);
                }
            }
        }
        messages
    }

    fn shell(speaker: &Speaker, dnd: bool) -> (Shell, mpsc::UnboundedReceiver<NotifyCommand>) {
        let mut shell = Shell::new(Boot::inert());
        let (commands, posts) = mpsc::unbounded_channel();
        shell.notify = Some(commands);
        let (_, state) = watch::channel(NotifyState { dnd, ..NotifyState::default() });
        let links = Links { sounds: Some(speaker.dir.join("pulse")), ..Links::default() };
        shell.bar = BarState::new(links, None, Some(&state), None);
        (shell, posts)
    }

    fn touch(shell: &mut Shell, touch: TouchState) {
        let _ = shell.update(Message::AuthEvent(auth::Event::Touch(touch)));
    }

    fn began(shell: &mut Shell, locked: bool) {
        touch(shell, WAITING);
        let _ = shell.update(Message::AuthEvent(auth::Event::SessionLocked {
            generation: 1,
            locked,
        }));
    }

    fn alarm(sound: bool) -> SystemEffect {
        SystemEffect::Alarm {
            summary: String::from("UPS on battery"),
            body: String::from("Mains power is out."),
            sound,
        }
    }

    #[tokio::test]
    async fn a_ups_alarm_shows_and_plays_under_do_not_disturb() {
        let speaker = Speaker::new("ups");
        let (mut shell, mut posts) = shell(&speaker, true);
        let effects = vec![alarm(false), alarm(true)];
        let task = shell.update(Message::Bars(Event::SystemEffects(effects)));
        assert_eq!(
            speaker.plays(task).await,
            1,
            "one sound for the reading"
        );
        for _ in 0..2 {
            let Ok(NotifyCommand::PostWith(post, extra)) = posts.try_recv() else {
                panic!("no toast");
            };
            assert_eq!(post.urgency, Urgency::Critical);
            assert!(extra.through_dnd);
        }
    }

    #[tokio::test]
    async fn other_critical_toasts_are_silent_and_respect_do_not_disturb() {
        let speaker = Speaker::new("other");
        let (mut shell, mut posts) = shell(&speaker, false);
        let effect = SystemEffect::Notify {
            summary: String::from("Cannot switch"),
            body: String::new(),
            critical: true,
        };
        let task = shell.update(Message::Bars(Event::SystemEffects(vec![effect])));
        assert_eq!(speaker.plays(task).await, 0);
        assert!(matches!(
            posts.try_recv(),
            Ok(NotifyCommand::Post(_))
        ));
    }

    #[tokio::test]
    async fn an_alarm_for_the_unlock_waits_for_it() {
        let speaker = Speaker::new("unlock");
        let (mut shell, mut posts) = shell(&speaker, true);
        let (unlock, unlocked) = std::sync::mpsc::channel::<()>();
        let wait = move || {
            unlocked
                .recv()
                .map_err(|err| err.to_string())
        };
        let task = bars::at_unlock(wait, alarm(false));
        let mut waiting = Box::pin(messages(task));
        let early = tokio::time::timeout(Duration::from_millis(50), &mut waiting).await;
        assert!(early.is_err(), "the session is still locked");
        unlock.send(()).unwrap();
        for message in waiting.await {
            assert_eq!(
                speaker
                    .plays(shell.update(message))
                    .await,
                0
            );
        }
        assert!(matches!(
            posts.try_recv(),
            Ok(NotifyCommand::PostWith(
                _,
                Extra { through_dnd: true, .. }
            ))
        ));
    }

    #[tokio::test]
    async fn an_alarm_shows_at_once_when_nothing_can_tell_the_lock() {
        let task = bars::at_unlock(|| Err(String::from("no notifier")), alarm(false));
        let sent = messages(task).await;
        assert!(matches!(
            sent.as_slice(),
            [Message::Bars(Event::SystemEffects(effects))] if *effects == [alarm(false)]
        ));
    }

    #[tokio::test]
    async fn an_overdue_touch_plays_once_the_lock_read_says_unlocked() {
        let speaker = Speaker::new("touch");
        let (mut shell, _posts) = shell(&speaker, false);
        began(&mut shell, false);
        let task = shell.update(Message::AuthEvent(auth::Event::Touch(OVERDUE)));
        let read = messages(task).await;
        assert!(
            read.iter().any(|message| matches!(
                message,
                Message::TouchSound { generation: 1, locked: true }
            )),
            "no user manager counts as locked: {read:?}"
        );
        let task = shell.update(Message::TouchSound { generation: 1, locked: false });
        assert_eq!(speaker.plays(task).await, 1);
        let task = shell.update(Message::TouchSound { generation: 1, locked: false });
        assert_eq!(speaker.plays(task).await, 0);
    }

    #[tokio::test]
    async fn a_touch_is_silent_under_do_not_disturb_and_from_a_locked_start() {
        let speaker = Speaker::new("silent");
        for (dnd, locked) in [(true, false), (false, true)] {
            let (mut shell, _posts) = shell(&speaker, dnd);
            began(&mut shell, locked);
            touch(&mut shell, OVERDUE);
            let task = shell.update(Message::TouchSound { generation: 1, locked: false });
            assert_eq!(
                speaker.plays(task).await,
                0,
                "dnd {dnd}, locked {locked}"
            );
        }
    }

    #[tokio::test]
    async fn do_not_disturb_during_the_lock_read_silences_the_touch() {
        let speaker = Speaker::new("late-dnd");
        let (mut shell, _posts) = shell(&speaker, false);
        began(&mut shell, false);
        touch(&mut shell, OVERDUE);
        let (_, state) = watch::channel(NotifyState { dnd: true, ..NotifyState::default() });
        let links = Links { sounds: Some(speaker.dir.join("pulse")), ..Links::default() };
        shell.bar = BarState::new(links, None, Some(&state), None);
        let task = shell.update(Message::TouchSound { generation: 1, locked: false });
        assert_eq!(speaker.plays(task).await, 0);
    }

    #[tokio::test]
    async fn the_off_switch_keeps_the_toast() {
        let speaker = Speaker::new("off");
        let (mut shell, mut posts) = shell(&speaker, true);
        shell.bar = BarState::new(Links::default(), None, None, None);
        let task = shell.update(Message::Bars(Event::SystemEffects(vec![alarm(
            true,
        )])));
        assert_eq!(speaker.plays(task).await, 0);
        assert!(posts.try_recv().is_ok());
    }
}
