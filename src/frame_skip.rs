//! Leaving out a program's Kitty image transmissions while its tab can't be
//! seen. terminal-browser sends a whole pane of pixels many times a second
//! for a page that moves, and taking each one in (reading its shared memory
//! into the terminal) runs on the main thread, drawn or not: a few busy
//! pages in other workspaces made the whole app lag. Everything else the
//! program writes still goes through, so its title, keys and replies keep
//! working; only the pictures it would have shown are dropped, and it's
//! asked for a fresh one when the tab is back (see `TerminalView`).

/// A filter over a program's output that takes out Kitty graphics
/// transmissions (`ESC _ G … ESC \` whose action is `t`, `T` or `f`, and the
/// chunks that continue them). Sequences may be split across writes.
#[derive(Default)]
pub struct FrameSkip {
    state: State,
    /// The sequence read so far, from its `ESC`; it isn't known yet whether
    /// to keep it.
    held: Vec<u8>,
    /// Inside a chunked transmission being dropped (`m=1` seen).
    continuing: bool,
    /// Transmissions dropped so far.
    pub dropped: usize,
}

#[derive(Default, Clone, Copy, PartialEq, Debug)]
enum State {
    #[default]
    Text,
    /// `ESC`
    Esc,
    /// `ESC _`
    Apc,
    /// In a graphics command (`ESC _ G`).
    Graphics,
    /// `ESC` inside one, likely the start of its `ESC \`.
    GraphicsEsc,
}

/// Longest graphics command held: past this it's let through as it is.
/// Chunks of inline data are at most 4096 bytes of base64.
const MAX_HELD: usize = 1 << 16;

impl FrameSkip {
    /// `input` with image transmissions left out. The shared memory they
    /// name is unlinked, as the terminal does once it's read it:
    /// terminal-browser only clears its frames out seconds later, by which
    /// time a page that moves has a gigabyte or more of them. That's done on
    /// another thread, as `shm_unlink` is slow enough to matter at 60 frames
    /// a second.
    pub fn filter(&mut self, input: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len());
        for &b in input {
            match self.state {
                State::Text => {
                    if b == 0x1b {
                        self.state = State::Esc;
                        self.held.push(b);
                    } else {
                        out.push(b);
                    }
                }
                State::Esc => {
                    self.held.push(b);
                    self.state = if b == b'_' {
                        State::Apc
                    } else {
                        self.let_go(&mut out)
                    };
                }
                State::Apc => {
                    self.held.push(b);
                    self.state = if b == b'G' {
                        State::Graphics
                    } else {
                        self.let_go(&mut out)
                    };
                }
                State::Graphics | State::GraphicsEsc => {
                    self.held.push(b);
                    if self.state == State::GraphicsEsc && b == b'\\' {
                        self.end_command(&mut out);
                        self.state = State::Text;
                    } else if self.held.len() > MAX_HELD {
                        self.state = self.let_go(&mut out);
                    } else {
                        self.state = if b == 0x1b {
                            State::GraphicsEsc
                        } else {
                            State::Graphics
                        };
                    }
                }
            }
        }
        out
    }

    /// What's held of a sequence that isn't finished, to go through as it is
    /// once the filter is off.
    pub fn finish(mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }

    /// Pass on what's held as it is.
    fn let_go(&mut self, out: &mut Vec<u8>) -> State {
        out.append(&mut self.held);
        State::Text
    }

    /// A whole graphics command is held: drop it if it sends an image.
    fn end_command(&mut self, out: &mut Vec<u8>) {
        let held = std::mem::take(&mut self.held);
        // `ESC _ G` keys `;` payload `ESC \`
        let body = &held[3..held.len() - 2];
        let (keys, payload) = match body.iter().position(|&b| b == b';') {
            Some(i) => (&body[..i], &body[i + 1..]),
            None => (body, &[][..]),
        };
        let key = |k: u8| {
            keys.split(|&b| b == b',')
                .find(|kv| kv.len() >= 2 && kv[0] == k && kv[1] == b'=')
                .map(|kv| &kv[2..])
        };
        let more = key(b'm') == Some(b"1");
        // A chunk after the first carries only `m` (and maybe `q`).
        let transmits = if self.continuing {
            true
        } else {
            matches!(key(b'a'), None | Some(b"t" | b"T" | b"f"))
        };
        if !transmits {
            out.extend_from_slice(&held);
            return;
        }
        if !self.continuing {
            self.dropped += 1;
            if key(b't') == Some(b"s") {
                unlink_later(payload);
            }
        }
        self.continuing = more;
    }
}

/// Unlink the shared-memory object a transmission named (base64 in its
/// payload), on a thread kept for it.
fn unlink_later(payload: &[u8]) {
    use base64::Engine as _;
    use std::sync::{Mutex, OnceLock, mpsc};
    static TX: OnceLock<Mutex<mpsc::Sender<std::ffi::CString>>> = OnceLock::new();
    let Some(name) = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .ok()
        .and_then(|n| std::ffi::CString::new(n).ok())
    else {
        return;
    };
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<std::ffi::CString>();
        std::thread::Builder::new()
            .name("frame-skip-unlink".into())
            .spawn(move || {
                for name in rx {
                    // SAFETY: a valid C string; one that's gone already is ENOENT.
                    unsafe { libc::shm_unlink(name.as_ptr()) };
                }
            })
            .expect("spawn the unlink thread");
        Mutex::new(tx)
    });
    let _ = tx.lock().unwrap().send(name);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: &[u8] =
        b"\x1b[?2026h\x1b[H\x1b_Ga=T,f=32,s=4,v=4,t=s,i=1,p=1,C=1,z=0,q=2;L25vLXN1Y2gtc2htLWFieA==\x1b\\\x1b[?2026l";

    #[test]
    fn drops_transmissions_and_keeps_the_rest() {
        let mut f = FrameSkip::default();
        let mut input = b"title\x1b]0;Page\x07".to_vec();
        input.extend_from_slice(FRAME);
        input.extend_from_slice(b"\x1b_Gi=7,a=q,t=d,f=24,s=1,v=1;AAAA\x1b\\");
        input.extend_from_slice(b"\x1b_Ga=d,d=i,i=3\x1b\\");
        let out = f.filter(&input);
        assert_eq!(
            out,
            b"title\x1b]0;Page\x07\x1b[?2026h\x1b[H\x1b[?2026l\x1b_Gi=7,a=q,t=d,f=24,s=1,v=1;AAAA\x1b\\\x1b_Ga=d,d=i,i=3\x1b\\"
                .to_vec(),
            "queries and deletes stay; the frame goes"
        );
        assert_eq!(f.dropped, 1);
    }

    #[test]
    fn any_split_gives_the_same_output() {
        let mut input = b"a\x1bb\x1b_Xnot graphics\x1b\\".to_vec();
        input.extend_from_slice(FRAME);
        input.extend_from_slice(b"z");
        let whole = FrameSkip::default().filter(&input);
        for at in 0..input.len() {
            let mut f = FrameSkip::default();
            let mut out = f.filter(&input[..at]);
            out.extend(f.filter(&input[at..]));
            assert_eq!(out, whole, "split at {at}");
            assert_eq!(f.dropped, 1);
        }
        assert_eq!(
            whole,
            b"a\x1bb\x1b_Xnot graphics\x1b\\\x1b[?2026h\x1b[H\x1b[?2026lz".to_vec()
        );
    }

    #[test]
    fn drops_every_chunk_of_a_chunked_image() {
        let mut f = FrameSkip::default();
        let out = f.filter(
            b"\x1b_Gf=100,m=1;AAAA\x1b\\\x1b_Gm=1;BBBB\x1b\\\x1b_Gm=0;CC==\x1b\\\x1b_Ga=p,i=2\x1b\\",
        );
        assert_eq!(out, b"\x1b_Ga=p,i=2\x1b\\".to_vec());
        assert_eq!(f.dropped, 1, "one image");
    }

    #[test]
    fn unlinks_the_shared_memory_of_a_dropped_frame() {
        use base64::Engine as _;
        let name = format!("/abx-skip-{}", std::process::id());
        let c = std::ffi::CString::new(name.clone()).unwrap();
        // SAFETY: a valid name; the descriptor is closed at once.
        let fd = unsafe { libc::shm_open(c.as_ptr(), libc::O_CREAT | libc::O_RDWR, 0o600) };
        assert!(fd >= 0);
        unsafe { libc::close(fd) };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&name);
        let mut f = FrameSkip::default();
        f.filter(format!("\x1b_Ga=T,f=32,s=1,v=1,t=s,i=1,q=2;{b64}\x1b\\").as_bytes());
        let gone = (0..200).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            // SAFETY: as above.
            let fd = unsafe { libc::shm_open(c.as_ptr(), libc::O_RDONLY, 0) };
            if fd >= 0 {
                unsafe { libc::close(fd) };
            }
            fd < 0
        });
        assert!(gone, "{name} is unlinked");
    }

    #[test]
    fn an_unfinished_sequence_is_given_back() {
        let mut f = FrameSkip::default();
        assert_eq!(f.filter(b"x\x1b_Ga=T,t=s;AB"), b"x".to_vec());
        assert_eq!(f.finish(), b"\x1b_Ga=T,t=s;AB".to_vec());
    }
}
