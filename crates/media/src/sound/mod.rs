//! Plays one short built-in sound on the default output.

use std::path::Path;
use std::time::Duration;

use pulseaudio::protocol::{
    ChannelMap, Command, CreatePlaybackStreamReply, PlaybackStreamParams, Prop, Props,
    SampleFormat, SampleSpec,
};
use tracing::warn;

use crate::pulse::{Conn, Event, Message, PulseError, cstring};

/// Covers the whole call. A sound that comes later than this is wrong.
const LIMIT: Duration = Duration::from_secs(5);
/// `dev/sounds/make.py` writes a plain header with nothing between it and the samples.
const WAV_HEADER: usize = 44;
const RATE: u32 = 48_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sound {
    /// The UPS needs the user now.
    Alert,
    /// A key still waits for a touch.
    Attention,
}

impl Sound {
    fn wav(self) -> &'static [u8] {
        match self {
            Self::Alert => include_bytes!("alert.wav"),
            Self::Attention => include_bytes!("attention.wav"),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Alert => "deskshell alert",
            Self::Attention => "deskshell attention",
        }
    }
}

/// Returns once the sound was heard. A failure is logged and not tried again.
pub async fn play(socket: &Path, sound: Sound) {
    let result = tokio::time::timeout(LIMIT, stream(socket, sound))
        .await
        .unwrap_or(Err(PulseError::Timeout));
    if let Err(error) = result {
        warn!(%error, ?sound, "cannot play a sound");
    }
}

async fn stream(socket: &Path, sound: Sound) -> Result<(), PulseError> {
    let mut conn = Conn::connect(socket, "deskshell").await?;
    let stream: CreatePlaybackStreamReply = conn
        .roundtrip(&playback_stream(sound))
        .await?;
    let mut left = &sound.wav()[WAV_HEADER..];
    let mut room = stream.requested_bytes as usize;
    let mut drain = None;
    loop {
        if drain.is_none() {
            let (now, later) = left.split_at(room.min(left.len()));
            if !now.is_empty() {
                conn.write(stream.channel, now).await?;
                room -= now.len();
                left = later;
            }
            if left.is_empty() {
                let command = Command::DrainPlaybackStream(stream.channel);
                drain = Some(conn.send(&command).await?);
            }
        }
        match conn.next().await? {
            Message::Reply { seq, .. } if drain == Some(seq) => return Ok(()),
            Message::Error { seq, code } if drain == Some(seq) => {
                return Err(PulseError::Refused(code));
            }
            Message::Event(Event::Request(bytes)) => room += bytes as usize,
            Message::Event(Event::PlaybackStreamKilled) => return Err(PulseError::Killed),
            _ => {}
        }
    }
}

// No volume of its own. WirePlumber gives every stream with this role one shared volume, the
// "System Sounds" slider in pavucontrol.
fn playback_stream(sound: Sound) -> Command {
    let mut props = Props::new();
    props.set(Prop::MediaRole, cstring("event"));
    props.set(Prop::MediaName, cstring(sound.name()));
    Command::CreatePlaybackStream(PlaybackStreamParams {
        sample_spec: SampleSpec { format: SampleFormat::S16Le, channels: 1, sample_rate: RATE },
        channel_map: ChannelMap::mono(),
        props,
        ..PlaybackStreamParams::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PEAK: u16 = i16::MAX as u16 / 4 * 3;

    fn u32_at(wav: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(wav[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn the_files_are_plain_and_short() {
        for sound in [Sound::Alert, Sound::Attention] {
            let wav = sound.wav();
            assert_eq!(&wav[..4], b"RIFF", "{sound:?}");
            assert_eq!(&wav[8..16], b"WAVEfmt ", "{sound:?}");
            assert_eq!(wav[20..24], [1, 0, 1, 0], "PCM, mono: {sound:?}");
            assert_eq!(u32_at(wav, 24), RATE, "{sound:?}");
            assert_eq!(wav[32..36], [2, 0, 16, 0], "16 bit: {sound:?}");
            assert_eq!(
                &wav[36..WAV_HEADER],
                [b"data", &wav[40..44]].concat()
            );
            let bytes = u32_at(wav, 40) as usize;
            assert_eq!(bytes, wav.len() - WAV_HEADER, "{sound:?}");
            assert!(
                bytes < RATE as usize * 2,
                "1 s or longer: {sound:?}"
            );
        }
    }

    #[test]
    fn the_files_have_headroom_and_soft_edges() {
        for sound in [Sound::Alert, Sound::Attention] {
            let samples: Vec<i16> = sound.wav()[WAV_HEADER..]
                .as_chunks()
                .0
                .iter()
                .map(|sample| i16::from_le_bytes(*sample))
                .collect();
            let peak = samples
                .iter()
                .map(|sample| sample.unsigned_abs())
                .max();
            assert!(
                peak.is_some_and(|peak| (PEAK / 2..PEAK).contains(&peak)),
                "{sound:?} {peak:?}"
            );
            for edge in [&samples[..8], &samples[samples.len() - 8..]] {
                assert!(
                    edge.iter()
                        .all(|sample| sample.unsigned_abs() < 200),
                    "{sound:?} {edge:?}"
                );
            }
        }
    }
}
