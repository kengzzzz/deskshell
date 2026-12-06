//! ssh-agent messages on gpg-agent's ssh socket. A signature with a card key is an operation.

use std::collections::VecDeque;
use std::sync::Arc;

use tokio::task::AbortHandle;
use zeroize::{Zeroize, Zeroizing};

use crate::grip::ssh_keygrip;
use crate::keys::Keys;
use crate::pinentry::{self, Pinentries};
use crate::relay::Watch;
use crate::waits::{Event, OpId, Waits, next_op};

/// `SSH_AGENTC_SIGN_REQUEST`.
pub const SIGN_REQUEST: u8 = 13;
/// Room for the length and key blob of any card key. RSA 4096 takes 535 bytes.
const KEEP: usize = 4 + 2048;
const HEADER: usize = 5;
/// ssh clients wait for each reply, so only a client that pipelines goes past this.
const TRACKED: usize = 4;

#[derive(Debug, PartialEq, Eq)]
pub enum Frame<'a> {
    /// `head` holds a sign request's key blob as an ssh string, and nothing for other messages.
    Message { kind: u8, head: &'a [u8] },
    /// A message of length 0 has no type, so the stream no longer splits into messages.
    Lost,
}

/// Splits one direction into messages: a big-endian u32 length, a type byte and the body.
#[derive(Debug, Default)]
pub struct Frames {
    header: [u8; HEADER],
    have: usize,
    left: usize,
    head: Zeroizing<Vec<u8>>,
    lost: bool,
}

impl Frames {
    pub fn feed(&mut self, mut data: &[u8], mut on: impl FnMut(Frame<'_>)) {
        while !data.is_empty() && !self.lost {
            if self.have < HEADER {
                let take = (HEADER - self.have).min(data.len());
                self.header[self.have..self.have + take].copy_from_slice(&data[..take]);
                self.have += take;
                data = &data[take..];
                if self.have >= 4 && self.len() == 0 {
                    self.lost = true;
                    on(Frame::Lost);
                } else if self.have == HEADER {
                    self.left = self.len() - 1;
                    if self.left == 0 {
                        self.complete(&mut on);
                    }
                }
                continue;
            }
            let (body, rest) = data.split_at(self.left.min(data.len()));
            if self.header[4] == SIGN_REQUEST {
                self.keep(body);
            }
            self.left -= body.len();
            data = rest;
            if self.left == 0 {
                self.complete(&mut on);
            }
        }
    }

    fn len(&self) -> usize {
        let [a, b, c, d, _] = self.header;
        usize::try_from(u32::from_be_bytes([a, b, c, d])).unwrap_or(usize::MAX)
    }

    /// Keeps the key blob and none of the data to sign after it.
    fn keep(&mut self, mut body: &[u8]) {
        // Growing would leave a copy behind that the wipe misses.
        if self.head.is_empty() {
            self.head.reserve_exact(KEEP);
        }
        loop {
            let want = self
                .head
                .first_chunk::<4>()
                .map_or(4, |len| {
                    usize::try_from(u32::from_be_bytes(*len))
                        .ok()
                        .and_then(|len| len.checked_add(4))
                        .filter(|&want| want <= KEEP)
                        .unwrap_or(4)
                });
            let take = want
                .saturating_sub(self.head.len())
                .min(body.len());
            if take == 0 {
                return;
            }
            self.head
                .extend_from_slice(&body[..take]);
            body = &body[take..];
        }
    }

    fn complete(&mut self, on: &mut impl FnMut(Frame<'_>)) {
        on(Frame::Message { kind: self.header[4], head: &self.head });
        self.head.zeroize();
        self.have = 0;
    }
}

struct Op {
    id: OpId,
    pinentry: AbortHandle,
}

/// One proxied ssh connection. gpg-agent answers every request once and in order, so each reply
/// ends the oldest request in flight.
pub struct SshConn<'a> {
    keys: &'a Keys,
    waits: &'a Waits,
    pinentries: &'a Arc<Pinentries>,
    client: Frames,
    server: Frames,
    pending: VecDeque<Option<Op>>,
    tracked: usize,
    lost: bool,
}

impl<'a> SshConn<'a> {
    pub fn new(keys: &'a Keys, waits: &'a Waits, pinentries: &'a Arc<Pinentries>) -> Self {
        Self {
            keys,
            waits,
            pinentries,
            client: Frames::default(),
            server: Frames::default(),
            pending: VecDeque::new(),
            tracked: 0,
            lost: false,
        }
    }

    fn finish_all(&mut self) {
        for op in self.pending.drain(..).flatten() {
            finish(self.waits, &op);
        }
        self.tracked = 0;
        self.client.head.zeroize();
        self.server.head.zeroize();
    }
}

impl Watch for SshConn<'_> {
    fn client(&mut self, data: &[u8]) {
        if self.lost {
            return;
        }
        let Self { keys, waits, pinentries, client, pending, tracked, lost, .. } = self;
        client.feed(data, |frame| match frame {
            Frame::Message { kind, head } => {
                let card = kind == SIGN_REQUEST && *tracked < TRACKED && card_key(keys, head);
                *tracked += usize::from(card);
                pending.push_back(card.then(|| start(waits, pinentries)));
            }
            Frame::Lost => *lost = true,
        });
        if self.lost {
            self.finish_all();
        }
    }

    fn server(&mut self, data: &[u8]) {
        if self.lost {
            return;
        }
        let Self { waits, server, pending, tracked, lost, .. } = self;
        server.feed(data, |frame| match frame {
            Frame::Message { .. } => {
                if let Some(Some(op)) = pending.pop_front() {
                    *tracked -= 1;
                    finish(waits, &op);
                }
            }
            Frame::Lost => *lost = true,
        });
        if self.lost {
            self.finish_all();
        }
    }
}

impl Drop for SshConn<'_> {
    fn drop(&mut self) {
        self.finish_all();
    }
}

/// The body of a sign request starts with the key blob as an ssh string.
fn card_key(keys: &Keys, head: &[u8]) -> bool {
    let Some((len, rest)) = head.split_first_chunk::<4>() else {
        return false;
    };
    usize::try_from(u32::from_be_bytes(*len))
        .ok()
        .and_then(|len| rest.get(..len))
        .and_then(ssh_keygrip)
        .is_some_and(|grip| keys.is_card_key(&grip))
}

fn start(waits: &Waits, pinentries: &Arc<Pinentries>) -> Op {
    let id = next_op();
    waits.send(Event::Start(id));
    let watch = pinentry::watch(Arc::clone(pinentries), id, waits.clone());
    Op { id, pinentry: tokio::spawn(watch).abort_handle() }
}

fn finish(waits: &Waits, op: &Op) {
    op.pinentry.abort();
    waits.send(Event::Finish(op.id));
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;

    use tokio::sync::mpsc::UnboundedReceiver;

    use super::*;
    use crate::test_dir::TempDir;

    /// A throwaway P-384 key and its keygrip, also in `grip.rs`.
    const CARD_BLOB: &str = "\
        0000001365636473612d736861322d6e69737470333834000000086e697374703338340000006104\
        4400b5cd1188a712da15889def4b88a7854a43da04858325422873e6acef70228d65fef6633d8583\
        addad0d2be050abf29a94624545a1339f439eb07b54491afabd76df91ddfb5db75d513d8141596ef\
        fba2b101982bd56e5825d77618e63118";
    const CARD_GRIP: &str = "871A129D043CC651B5CB3A6BE1B3A4B802A09B2F";
    /// A throwaway Ed25519 key, kept as a software key here.
    const SOFT_BLOB: &str = "\
        0000000b7373682d6564323535313900000020bb432bd7b0e6b359540643073b3d7be7123c7ea129\
        ab98d156826acea7161c25";
    const SOFT_GRIP: &str = "C55D8E97574D51F413F2A65E0B3ADD45E10F2AA6";

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn string(value: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(value.len())
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(value);
        out
    }

    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut out = u32::try_from(body.len() + 1)
            .unwrap()
            .to_be_bytes()
            .to_vec();
        out.push(kind);
        out.extend_from_slice(body);
        out
    }

    fn sign_request(blob: &str) -> Vec<u8> {
        let mut body = string(&hex(blob));
        body.extend(string(b"session data to sign"));
        body.extend(0u32.to_be_bytes());
        message(SIGN_REQUEST, &body)
    }

    fn frames(chunks: &[&[u8]]) -> Vec<(u8, usize)> {
        let mut frames = Frames::default();
        let mut out = Vec::new();
        for chunk in chunks {
            frames.feed(chunk, |frame| match frame {
                Frame::Message { kind, head } => out.push((kind, head.len())),
                Frame::Lost => out.push((0, usize::MAX)),
            });
        }
        out
    }

    #[test]
    fn messages_split_anywhere() {
        let identities = message(11, b"");
        let sign = sign_request(CARD_BLOB);
        let mut both = identities;
        both.extend(&sign);
        let whole = [(11, 0), (SIGN_REQUEST, 4 + CARD_BLOB.len() / 2)];
        assert_eq!(frames(&[&both[..]]), whole);
        for cut in 1..both.len() {
            let (a, b) = both.split_at(cut);
            assert_eq!(frames(&[a, b]), whole, "cut at {cut}");
        }
        let bytes: Vec<&[u8]> = both.chunks(1).collect();
        assert_eq!(frames(&bytes), whole);
    }

    #[test]
    fn only_the_key_blob_of_a_sign_request_is_kept() {
        let mut heads = Vec::new();
        Frames::default().feed(&sign_request(CARD_BLOB), |frame| {
            if let Frame::Message { head, .. } = frame {
                heads.push(head.to_vec());
            }
        });
        assert_eq!(heads, [string(&hex(CARD_BLOB))]);

        let mut big = string(&[7; 5000]);
        big.extend(string(b"data"));
        let sign = message(SIGN_REQUEST, &big);
        let add = message(17, &[9; 3000]);
        let mut both = add;
        both.extend(&sign);
        assert_eq!(
            frames(&[&both[..]]),
            [(17, 0), (SIGN_REQUEST, 4)],
            "a blob longer than any card key's"
        );
    }

    #[test]
    fn the_kept_blob_never_moves() {
        let mut frames = Frames::default();
        let sign = sign_request(CARD_BLOB);
        for _ in 0..2 {
            for byte in sign.chunks(1) {
                frames.feed(byte, |_| {});
                if !frames.head.is_empty() {
                    assert_eq!(frames.head.capacity(), KEEP);
                }
            }
            assert!(frames.head.is_empty());
            assert_eq!(frames.head.capacity(), KEEP);
        }
    }

    #[test]
    fn a_zero_length_loses_the_stream() {
        let mut data = vec![0, 0, 0, 0];
        data.extend(message(11, b""));
        assert_eq!(frames(&[&data[..]]), [(0, usize::MAX)]);
        assert_eq!(
            frames(&[&[0, 0][..], &[0, 0, 11][..]]),
            [(0, usize::MAX)]
        );
    }

    struct Fixture {
        home: TempDir,
        proc: TempDir,
        waits: Waits,
        events: RefCell<UnboundedReceiver<Event>>,
    }

    impl Fixture {
        fn new() -> Self {
            let home = TempDir::new("ssh-home");
            let dir = home.path().join("private-keys-v1.d");
            fs::create_dir(&dir).unwrap();
            fs::write(
                dir.join(format!("{CARD_GRIP}.key")),
                "Key: (shadowed-private-key (ecc (curve \"NIST P-384\")))\n",
            )
            .unwrap();
            fs::write(
                dir.join(format!("{SOFT_GRIP}.key")),
                "Key: (private-key (ecc))\n",
            )
            .unwrap();
            let (waits, events) = Waits::channel();
            Self { home, proc: TempDir::new("ssh-proc"), waits, events: RefCell::new(events) }
        }

        fn drain(&self) -> Vec<Event> {
            let mut out = Vec::new();
            while let Ok(event) = self.events.borrow_mut().try_recv() {
                out.push(event);
            }
            out
        }
    }

    fn started(events: &[Event]) -> OpId {
        match events {
            [Event::Start(op)] => *op,
            other => panic!("expected one start, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_card_signature_runs_until_its_reply() {
        let f = Fixture::new();
        let keys = Keys::new(f.home.path());
        let pinentries = Arc::new(Pinentries::new(f.proc.path()));
        let mut conn = SshConn::new(&keys, &f.waits, &pinentries);
        conn.client(&message(27, &string(b"session-bind@openssh.com")));
        conn.client(&message(11, b""));
        assert_eq!(f.drain(), []);
        conn.client(&sign_request(CARD_BLOB));
        let op = started(&f.drain());
        conn.server(&message(5, b""));
        conn.server(&message(12, &[0, 0, 0, 0]));
        assert_eq!(f.drain(), [], "the earlier requests' replies");
        conn.server(&message(14, &string(b"signature")));
        assert_eq!(f.drain(), [Event::Finish(op)]);

        conn.client(&sign_request(CARD_BLOB));
        let op = started(&f.drain());
        conn.server(&message(5, b""));
        assert_eq!(
            f.drain(),
            [Event::Finish(op)],
            "a failure ends it too"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn other_keys_never_count() {
        let f = Fixture::new();
        let keys = Keys::new(f.home.path());
        let pinentries = Arc::new(Pinentries::new(f.proc.path()));
        let mut conn = SshConn::new(&keys, &f.waits, &pinentries);
        conn.client(&sign_request(SOFT_BLOB));
        conn.client(&message(SIGN_REQUEST, &string(b"not a key blob")));
        conn.client(&message(SIGN_REQUEST, b""));
        let unknown = &hex(&CARD_BLOB.replace("4400b5cd", "4400b5ce"));
        conn.client(&message(SIGN_REQUEST, &string(unknown)));
        for _ in 0..4 {
            conn.server(&message(5, b""));
        }
        drop(conn);
        assert_eq!(f.drain(), []);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_pipelining_client_has_only_a_few_ops() {
        let f = Fixture::new();
        let keys = Keys::new(f.home.path());
        let pinentries = Arc::new(Pinentries::new(f.proc.path()));
        let mut conn = SshConn::new(&keys, &f.waits, &pinentries);
        let many: Vec<u8> = (0..=TRACKED)
            .flat_map(|_| sign_request(CARD_BLOB))
            .collect();
        conn.client(&many);
        let ops: Vec<OpId> = f
            .drain()
            .into_iter()
            .map(|event| match event {
                Event::Start(op) => op,
                other => panic!("expected a start, got {other:?}"),
            })
            .collect();
        assert_eq!(ops.len(), TRACKED);
        conn.server(&message(14, b""));
        assert_eq!(f.drain(), [Event::Finish(ops[0])]);
        conn.client(&sign_request(CARD_BLOB));
        let last = started(&f.drain());
        for &op in &ops[1..] {
            conn.server(&message(14, b""));
            assert_eq!(f.drain(), [Event::Finish(op)]);
        }
        conn.server(&message(14, b""));
        assert_eq!(f.drain(), [], "the untracked request's reply");
        conn.server(&message(14, b""));
        assert_eq!(f.drain(), [Event::Finish(last)]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_lost_stream_wipes_a_part_kept_blob() {
        let f = Fixture::new();
        let keys = Keys::new(f.home.path());
        let pinentries = Arc::new(Pinentries::new(f.proc.path()));
        let mut conn = SshConn::new(&keys, &f.waits, &pinentries);
        conn.client(&sign_request(CARD_BLOB)[..HEADER + 20]);
        assert!(!conn.client.head.is_empty());
        conn.server(&[0, 0, 0, 0]);
        assert!(conn.client.head.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn closing_or_losing_the_stream_finishes_every_op() {
        let f = Fixture::new();
        let keys = Keys::new(f.home.path());
        let pinentries = Arc::new(Pinentries::new(f.proc.path()));
        let mut conn = SshConn::new(&keys, &f.waits, &pinentries);
        let mut two = sign_request(CARD_BLOB);
        two.extend(sign_request(CARD_BLOB));
        conn.client(&two);
        let [Event::Start(a), Event::Start(b)] = f.drain()[..] else {
            panic!("two starts");
        };
        conn.server(&message(14, b""));
        assert_eq!(f.drain(), [Event::Finish(a)]);
        drop(conn);
        assert_eq!(f.drain(), [Event::Finish(b)]);

        let mut conn = SshConn::new(&keys, &f.waits, &pinentries);
        conn.client(&sign_request(CARD_BLOB));
        let op = started(&f.drain());
        conn.server(&[0, 0, 0, 0]);
        assert_eq!(f.drain(), [Event::Finish(op)]);
        conn.client(&sign_request(CARD_BLOB));
        conn.server(&message(14, b""));
        drop(conn);
        assert_eq!(f.drain(), [], "a lost stream is not read again");
    }
}
