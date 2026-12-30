//! The sound player against the in-process fake pulse server.

mod common;

use std::time::{Duration, Instant};

use common::pulse::{FakePulse, Playback, PlaybackFault};
use common::within;
use deskshell_media::sound::{Sound, play};

const ALERT: &[u8] = include_bytes!("../src/sound/alert.wav");
const ATTENTION: &[u8] = include_bytes!("../src/sound/attention.wav");

async fn played(pulse: &FakePulse, sound: Sound) -> Playback {
    within(play(&pulse.path, sound)).await;
    pulse.with(|world| {
        assert_eq!(world.playbacks.len(), 1, "one stream per sound");
        world.playbacks.remove(0)
    })
}

#[tokio::test]
async fn a_whole_sound_reaches_the_default_sink() {
    let pulse = FakePulse::start().await;
    for (sound, wav) in [(Sound::Alert, ALERT), (Sound::Attention, ATTENTION)] {
        let stream = played(&pulse, sound).await;
        assert_eq!(stream.pcm, wav[44..], "{sound:?}");
        assert!(stream.drained);
        assert_eq!(stream.sink, None, "the server picks the default");
        assert_eq!(stream.role.as_deref(), Some("event"));
        assert!(
            !stream.has_volume,
            "the server's own volume counts"
        );
    }
}

#[tokio::test]
async fn it_never_writes_more_than_the_server_asked_for() {
    let pulse = FakePulse::start().await;
    for request in [98, 4096] {
        pulse.with(|world| world.playback_request = request);
        let stream = played(&pulse, Sound::Attention).await;
        assert_eq!(stream.pcm, ATTENTION[44..], "{request}");
        assert!(stream.pcm.len() <= stream.asked, "{request}");
        assert!(stream.drained);
    }
}

#[tokio::test]
async fn it_ends_at_once_when_the_server_fails() {
    for fault in [PlaybackFault::Refuse, PlaybackFault::KillAtData, PlaybackFault::CloseAtData] {
        let pulse = FakePulse::start().await;
        pulse.with(|world| world.playback_fault = fault);
        let start = Instant::now();
        let stream = played(&pulse, Sound::Alert).await;
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{fault:?}"
        );
        assert!(
            fault == PlaybackFault::Refuse || !stream.pcm.is_empty(),
            "{fault:?}"
        );
        assert_eq!(
            pulse.with(|world| world.connections),
            1,
            "not tried again"
        );
    }
    let dir = common::TestDir::new();
    within(play(&dir.join("missing"), Sound::Alert)).await;
}

#[tokio::test]
async fn it_gives_up_after_five_seconds() {
    let silent = async |fault| {
        let pulse = FakePulse::start().await;
        pulse.with(|world| world.playback_fault = fault);
        let start = Instant::now();
        play(&pulse.path, Sound::Alert).await;
        let took = start.elapsed();
        assert!(
            (Duration::from_secs(5)..Duration::from_secs(6)).contains(&took),
            "{fault:?} took {took:?}"
        );
    };
    tokio::join!(
        silent(PlaybackFault::NoCreateReply),
        silent(PlaybackFault::NoDrainReply)
    );
}
