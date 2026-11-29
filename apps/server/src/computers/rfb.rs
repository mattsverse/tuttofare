//! Reads what a screen viewer sends over VNC (RFB 3.7 and 3.8, [RFC 6143]), so the screen can drop
//! keyboard, mouse and clipboard input from people who do not control the computer.
//!
//! The stream is split into whole messages: the handshake, then client messages, each tagged as
//! input or not. A message this reader does not know ends the connection, since its length, and so
//! where the next message starts, is unknown. The messages are those noVNC sends.
//!
//! [RFC 6143]: https://www.rfc-editor.org/rfc/rfc6143

/// The longest clipboard text a viewer may send, in bytes.
const MAX_CUT_TEXT: usize = 1024 * 1024;

/// A whole message from the viewer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    /// The handshake or a message that changes nothing on the computer (pixel formats, update
    /// requests).
    Pass(Vec<u8>),
    /// Keys, the pointer, the clipboard, resizing or power: only for the person in control.
    Input(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the screen viewer sent something Tuttofare does not understand: {0}")]
pub(super) struct Unsupported(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// `RFB 003.00x\n`.
    Version,
    /// The security type the viewer chose.
    Security,
    /// The viewer's answer to a VNC authentication challenge.
    VncAuth,
    /// The shared flag.
    ClientInit,
    Messages,
}

/// The viewer's half of one connection.
#[derive(Debug)]
pub(super) struct ClientStream {
    phase: Phase,
    buffer: Vec<u8>,
}

impl Default for ClientStream {
    fn default() -> Self {
        Self {
            phase: Phase::Version,
            buffer: Vec::new(),
        }
    }
}

impl ClientStream {
    /// Adds bytes from the viewer and returns the messages they complete.
    ///
    /// # Errors
    ///
    /// When the viewer speaks another protocol version or sends an unknown message.
    pub(super) fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Part>, Unsupported> {
        self.buffer.extend_from_slice(bytes);
        let mut parts = Vec::new();
        while let Some((length, input)) = self.next_length()? {
            let message: Vec<u8> = self.buffer.drain(..length).collect();
            parts.push(if input {
                Part::Input(message)
            } else {
                Part::Pass(message)
            });
        }
        Ok(parts)
    }

    /// The length of the next whole message and whether it is input, advancing the handshake.
    /// `None` until enough bytes have arrived.
    fn next_length(&mut self) -> Result<Option<(usize, bool)>, Unsupported> {
        let buffer = &self.buffer;
        let Some(&first) = buffer.first() else {
            return Ok(None);
        };
        let (length, input, next) = match self.phase {
            Phase::Version => {
                let Some(version) = buffer.get(..12) else {
                    return Ok(None);
                };
                if version != b"RFB 003.008\n" && version != b"RFB 003.007\n" {
                    return Err(Unsupported(format!(
                        "protocol version {:?}",
                        String::from_utf8_lossy(version)
                    )));
                }
                (12, false, Phase::Security)
            }
            Phase::Security => match first {
                1 => (1, false, Phase::ClientInit),
                2 => (1, false, Phase::VncAuth),
                other => return Err(Unsupported(format!("security type {other}"))),
            },
            Phase::VncAuth => (16, false, Phase::ClientInit),
            Phase::ClientInit => (1, false, Phase::Messages),
            Phase::Messages => {
                let Some((length, input)) = message_length(buffer)? else {
                    return Ok(None);
                };
                (length, input, Phase::Messages)
            }
        };
        if buffer.len() < length {
            return Ok(None);
        }
        self.phase = next;
        Ok(Some((length, input)))
    }
}

/// The length of the client message at the start of `buffer` and whether it is input, or `None`
/// until its header has arrived.
fn message_length(buffer: &[u8]) -> Result<Option<(usize, bool)>, Unsupported> {
    let byte = |index: usize| buffer.get(index).copied().map(usize::from);
    let u16_at = |index: usize| Some(byte(index)? << 8 | byte(index + 1)?);
    let Some(kind) = byte(0) else {
        return Ok(None);
    };
    let sized = |length: Option<usize>, input: bool| Ok(length.map(|length| (length, input)));
    match kind {
        // SetPixelFormat, FramebufferUpdateRequest, EnableContinuousUpdates.
        0 => sized(Some(20), false),
        3 | 150 => sized(Some(10), false),
        // SetEncodings: a count of 4-byte encodings.
        2 => sized(u16_at(2).map(|count| 4 + 4 * count), false),
        // ClientFence: a payload of up to 64 bytes.
        248 => sized(byte(8).map(|payload| 9 + payload), false),
        // KeyEvent.
        4 => sized(Some(8), true),
        // PointerEvent. Always six bytes, as x11vnc reads it: the extended-buttons form is only for
        // servers that offer it, and reading it otherwise would let the two sides disagree about
        // where the next message starts.
        5 => sized(Some(6), true),
        // ClientCutText. A negative length marks extended clipboard data of that many bytes.
        6 => {
            let Some(header) = buffer
                .get(4..8)
                .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
            else {
                return Ok(None);
            };
            let length =
                usize::try_from(i32::from_be_bytes(header).unsigned_abs()).unwrap_or(usize::MAX);
            if length > MAX_CUT_TEXT {
                return Err(Unsupported("clipboard text over 1 MiB".into()));
            }
            sized(Some(8 + length), true)
        }
        // xvp (shut down, reboot).
        250 => sized(Some(4), true),
        // SetDesktopSize: a count of 16-byte screens.
        251 => sized(byte(6).map(|screens| 8 + 16 * screens), true),
        // QEMU: only the extended key event.
        255 => match byte(1) {
            None => Ok(None),
            Some(0) => sized(Some(12), true),
            Some(other) => Err(Unsupported(format!("QEMU message {other}"))),
        },
        other => Err(Unsupported(format!("message type {other}"))),
    }
}

/// The keys and pointer buttons a viewer holds down on the computer, from the input that reached
/// it, so they can be let go when the viewer loses control.
#[derive(Debug, Default)]
pub(super) struct Pressed {
    keys: std::collections::BTreeSet<u32>,
    /// The last pointer position and its buttons.
    pointer: Option<([u8; 4], u8)>,
}

impl Pressed {
    /// Notes a whole input message that reached the computer.
    pub(super) fn observe(&mut self, message: &[u8]) {
        let keysym = |at: usize| {
            message
                .get(at..at + 4)
                .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                .map(u32::from_be_bytes)
        };
        let (down, keysym) = match (message.first(), message.get(1)) {
            (Some(4), Some(&down)) => (down != 0, keysym(4)),
            // QEMU's extended key event: a 16-bit down flag.
            (Some(255), Some(0)) => (
                message.get(2..4).is_some_and(|flag| flag != [0, 0]),
                keysym(4),
            ),
            (Some(5), Some(&mask)) => {
                if let Some(position) = message
                    .get(2..6)
                    .and_then(|bytes| <[u8; 4]>::try_from(bytes).ok())
                {
                    self.pointer = Some((position, mask));
                }
                return;
            }
            _ => return,
        };
        if let Some(keysym) = keysym {
            if down {
                self.keys.insert(keysym);
            } else {
                self.keys.remove(&keysym);
            }
        }
    }

    /// True when nothing is held down.
    pub(super) fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.pointer.is_none_or(|(_, mask)| mask == 0)
    }

    /// The messages that let go of everything held down; afterwards nothing is.
    pub(super) fn release(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        for keysym in std::mem::take(&mut self.keys) {
            out.extend_from_slice(&[4, 0, 0, 0]);
            out.extend_from_slice(&keysym.to_be_bytes());
        }
        if let Some((position, mask)) = self.pointer.take()
            && mask != 0
        {
            out.push(5);
            out.push(0);
            out.extend_from_slice(&position);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const HANDSHAKE: &[u8] = b"RFB 003.008\n\x01\x01";

    /// `length` bytes of message `kind`, the rest of them anything.
    fn message(kind: u8, length: usize) -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(any::<u8>(), length - 1).prop_map(move |rest| {
            let mut message = vec![kind];
            message.extend(rest);
            message
        })
    }

    /// A message noVNC may send, built from RFC 6143 rather than the reader, and whether it is
    /// input.
    fn client_message() -> impl Strategy<Value = Part> {
        let pass = |strategy: BoxedStrategy<Vec<u8>>| strategy.prop_map(Part::Pass).boxed();
        let input = |strategy: BoxedStrategy<Vec<u8>>| strategy.prop_map(Part::Input).boxed();
        // `count` items of `size` bytes after a header whose bytes `at` hold the count.
        let counted =
            |kind: u8, header: usize, at: std::ops::Range<usize>, size: usize, max: u16| {
                (0..=max)
                    .prop_flat_map(move |count| {
                        (
                            Just(count),
                            message(kind, header + size * usize::from(count)),
                        )
                    })
                    .prop_map(move |(count, mut message)| {
                        let bytes = count.to_be_bytes();
                        message[at.clone()].copy_from_slice(&bytes[2 - at.len()..]);
                        message
                    })
                    .boxed()
            };
        prop_oneof![
            pass(message(0, 20).boxed()),
            pass(message(3, 10).boxed()),
            pass(message(150, 10).boxed()),
            pass(counted(2, 4, 2..4, 4, 40)),
            pass(counted(248, 9, 8..9, 1, 64)),
            input(message(4, 8).boxed()),
            input(message(5, 6).boxed()),
            input(message(250, 4).boxed()),
            input(counted(251, 8, 6..7, 16, 4)),
            input(
                message(255, 12)
                    .prop_map(|mut message| {
                        message[1] = 0;
                        message
                    })
                    .boxed()
            ),
            // Clipboard text, or extended clipboard data (a negative length).
            input(
                (0..=300_usize, any::<bool>())
                    .prop_flat_map(|(length, extended)| {
                        (Just((length, extended)), message(6, 8 + length))
                    })
                    .prop_map(|((length, extended), mut message)| {
                        let length = i32::try_from(length).unwrap();
                        let header = if extended { -length } else { length };
                        message[4..8].copy_from_slice(&header.to_be_bytes());
                        message
                    })
                    .boxed()
            ),
        ]
    }

    /// A whole session from the viewer: the handshake, with or without VNC authentication, then
    /// client messages.
    fn session() -> impl Strategy<Value = Vec<Part>> {
        let version = prop::sample::select(vec![&b"RFB 003.007\n"[..], &b"RFB 003.008\n"[..]]);
        let security = prop_oneof![
            Just(vec![Part::Pass(vec![1])]),
            prop::collection::vec(any::<u8>(), 16)
                .prop_map(|answer| vec![Part::Pass(vec![2]), Part::Pass(answer)]),
        ];
        (
            version,
            security,
            any::<u8>(),
            prop::collection::vec(client_message(), 0..30),
        )
            .prop_map(|(version, security, shared, messages)| {
                let mut parts = vec![Part::Pass(version.to_vec())];
                parts.extend(security);
                parts.push(Part::Pass(vec![shared]));
                parts.extend(messages);
                parts
            })
    }

    proptest! {
        /// However the viewer's bytes are split as they arrive, they come out as the same whole
        /// messages, each with its tag.
        #[test]
        fn splits_messages_wherever_the_bytes_break(
            expected in session(),
            breaks in prop::collection::vec(any::<prop::sample::Index>(), 0..40),
        ) {
            let bytes: Vec<u8> = expected
                .iter()
                .flat_map(|(Part::Pass(bytes) | Part::Input(bytes))| bytes.clone())
                .collect();
            let mut breaks: Vec<usize> = breaks.iter().map(|at| at.index(bytes.len() + 1)).collect();
            breaks.push(bytes.len());
            breaks.sort_unstable();
            let mut stream = ClientStream::default();
            let (mut parts, mut from) = (Vec::new(), 0);
            for to in breaks {
                parts.extend(stream.feed(&bytes[from..to]).unwrap());
                from = to;
            }
            prop_assert_eq!(parts, expected);
        }

        /// Once what a viewer held down is let go of, nothing is held down.
        #[test]
        fn lets_go_of_everything(messages in prop::collection::vec(client_message(), 0..40)) {
            let mut pressed = Pressed::default();
            for message in &messages {
                if let Part::Input(message) = message {
                    pressed.observe(message);
                }
            }
            let mut released = ClientStream {
                phase: Phase::Messages,
                buffer: Vec::new(),
            };
            for part in released.feed(&pressed.release()).unwrap() {
                let Part::Input(message) = part else {
                    panic!("letting go is input");
                };
                pressed.observe(&message);
            }
            prop_assert!(pressed.is_empty());
        }
    }

    fn feed_all(stream: &mut ClientStream, bytes: &[u8]) -> Vec<Part> {
        stream.feed(bytes).unwrap()
    }

    #[test]
    fn tags_input() {
        let mut stream = ClientStream::default();
        feed_all(&mut stream, HANDSHAKE);
        let update = [3, 1, 0, 0, 0, 0, 5, 0, 3, 32];
        let key = [4, 1, 0, 0, 0, 0, 0, 0x61];
        let pointer = [5, 1, 0, 10, 0, 20];
        let encodings = [2, 0, 0, 2, 0, 0, 0, 0, 0xff, 0xff, 0xfe, 0xfc];
        let mut bytes = Vec::new();
        for message in [&update[..], &key, &pointer, &encodings] {
            bytes.extend_from_slice(message);
        }
        assert_eq!(
            feed_all(&mut stream, &bytes),
            [
                Part::Pass(update.to_vec()),
                Part::Input(key.to_vec()),
                Part::Input(pointer.to_vec()),
                Part::Pass(encodings.to_vec()),
            ]
        );
    }

    #[test]
    fn reads_extended_messages() {
        let mut stream = ClientStream::default();
        feed_all(&mut stream, HANDSHAKE);
        // Extended clipboard data has a negative length: -2.
        let cut = [6, 0, 0, 0, 0xff, 0xff, 0xff, 0xfe, 1, 2];
        // Button 8 sets the top bit; it stays six bytes.
        let pointer = [5, 0x81, 0, 1, 0, 2];
        let fence = [248, 0, 0, 0, 0, 0, 0, 1, 2, 7, 8];
        let qemu_key = [255, 0, 0, 1, 0, 0, 0, 0x61, 0, 0, 0, 30];
        let resize = [
            251, 0, 5, 0, 3, 32, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 3, 32, 0, 0, 0, 0,
        ];
        let mut bytes = Vec::new();
        for message in [&cut[..], &pointer, &fence, &qemu_key, &resize] {
            bytes.extend_from_slice(message);
        }
        assert_eq!(
            feed_all(&mut stream, &bytes),
            [
                Part::Input(cut.to_vec()),
                Part::Input(pointer.to_vec()),
                Part::Pass(fence.to_vec()),
                Part::Input(qemu_key.to_vec()),
                Part::Input(resize.to_vec()),
            ]
        );
    }

    #[test]
    fn refuses_what_it_cannot_read() {
        let mut stream = ClientStream::default();
        assert!(stream.feed(b"RFB 003.003\n").is_err());
        let mut stream = ClientStream::default();
        assert!(
            stream.feed(b"RFB 003.008\n\x10").is_err(),
            "unknown security"
        );
        let mut stream = ClientStream::default();
        feed_all(&mut stream, HANDSHAKE);
        assert!(stream.feed(&[99]).is_err());
        let mut stream = ClientStream::default();
        feed_all(&mut stream, HANDSHAKE);
        assert!(stream.feed(&[6, 0, 0, 0, 0x7f, 0xff, 0xff, 0xff]).is_err());
    }

    #[test]
    fn lets_go_of_what_is_held_down() {
        let mut pressed = Pressed::default();
        assert!(pressed.is_empty());
        let shift = 0xffe1_u32.to_be_bytes();
        let a = 0x61_u32.to_be_bytes();
        let key = |down: u8, keysym: [u8; 4]| {
            let mut message = vec![4, down, 0, 0];
            message.extend_from_slice(&keysym);
            message
        };
        pressed.observe(&key(1, shift));
        pressed.observe(&key(1, a));
        pressed.observe(&key(0, a));
        pressed.observe(&[5, 1, 0, 10, 0, 20]);
        assert!(!pressed.is_empty());
        let mut expected = key(0, shift);
        expected.extend_from_slice(&[5, 0, 0, 10, 0, 20]);
        assert_eq!(pressed.release(), expected);
        assert!(pressed.is_empty());
        assert_eq!(pressed.release(), Vec::<u8>::new());
        // A pointer with no buttons down holds nothing.
        pressed.observe(&[5, 0, 0, 1, 0, 1]);
        assert!(pressed.is_empty());
        // QEMU key events count too.
        pressed.observe(&[255, 0, 0, 1, 0, 0, 0, 0x61, 0, 0, 0, 30]);
        assert_eq!(pressed.release(), key(0, a));
    }

    #[test]
    fn answers_vnc_authentication() {
        let mut stream = ClientStream::default();
        let mut bytes = b"RFB 003.008\n\x02".to_vec();
        bytes.extend_from_slice(&[7; 16]);
        bytes.extend_from_slice(&[1, 4, 1, 0, 0, 0, 0, 0, 0x61]);
        let parts = feed_all(&mut stream, &bytes);
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[2], Part::Pass(vec![7; 16]));
        assert!(matches!(parts[4], Part::Input(_)));
    }
}
