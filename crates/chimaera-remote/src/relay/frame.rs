//! The relay's wire format: a fixed frame header, the frame types, and the
//! `HELLO` each side sends first to agree on a protocol version.
//!
//! A frame is `len: u32 BE` (payload length), `type: u8`, `stream: u32 BE`,
//! then the payload. The header and the `HELLO` payload's known fields never
//! change shape: they are what lets two builds of different ages find out
//! that they cannot talk, and say so.

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};

/// The protocol versions this build speaks, oldest and newest.
pub const PROTOCOL_MIN: u16 = 1;
pub const PROTOCOL_MAX: u16 = 2;

/// The first version with terminals: the `pty` stream kind and the
/// `RESIZE` frame. A client never asks a connection that agreed on less for
/// either (an older relay would end the connection on the unknown frame).
pub const PTY_VERSION: u16 = 2;

/// Credit a stream starts with in each direction, and the most a receiver
/// ever holds for one stream. It bounds two things at once: memory per
/// stream, and how much of a file copy can sit in front of a keystroke.
pub const WINDOW: u32 = 256 * 1024;
/// Largest data payload. Small, so the writer can change stream between
/// frames often.
pub const MAX_DATA: u32 = 16 * 1024;
/// Largest control payload (`OPEN` carries a whole command line).
pub const MAX_CONTROL: u32 = 64 * 1024;
/// Largest `HELLO` payload.
const MAX_HELLO: u32 = 4 * 1024;
/// Bytes before the payload.
pub const HEADER: usize = 9;

/// What a frame is. The numbers are the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Hello = 0,
    /// Client to relay: start a stream (JSON, see [`Open`]).
    Open = 1,
    /// Relay to client: the stream is up.
    Opened = 2,
    Data = 3,
    /// An exec's stderr.
    DataErr = 4,
    /// The sender has no more data for this stream.
    Eof = 5,
    /// Relay to client: the stream ended (JSON, see [`Close`]).
    Close = 6,
    /// Either way: abort the stream now (JSON, see [`Reset`]).
    Reset = 7,
    /// `u32 BE` more bytes the receiver of this frame may send.
    Window = 8,
    Ping = 9,
    Pong = 10,
    /// Client to relay, on a `pty` stream: the terminal's new size (JSON,
    /// see [`Resize`]). Version 2 and later only.
    Resize = 11,
}

impl Kind {
    fn from_wire(byte: u8) -> Option<Self> {
        Some(match byte {
            0 => Kind::Hello,
            1 => Kind::Open,
            2 => Kind::Opened,
            3 => Kind::Data,
            4 => Kind::DataErr,
            5 => Kind::Eof,
            6 => Kind::Close,
            7 => Kind::Reset,
            8 => Kind::Window,
            9 => Kind::Ping,
            10 => Kind::Pong,
            11 => Kind::Resize,
            _ => return None,
        })
    }

    fn is_data(self) -> bool {
        matches!(self, Kind::Data | Kind::DataErr)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub stream: u32,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn new(kind: Kind, stream: u32, payload: Vec<u8>) -> Self {
        Frame {
            kind,
            stream,
            payload,
        }
    }

    pub fn json<T: Serialize>(kind: Kind, stream: u32, body: &T) -> Self {
        // Serializing our own plain structs cannot fail.
        Frame::new(kind, stream, serde_json::to_vec(body).unwrap_or_default())
    }

    /// Header and payload as one buffer, so a frame is one write.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER + self.payload.len());
        out.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        out.push(self.kind as u8);
        out.extend_from_slice(&self.stream.to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }
}

/// Why the byte stream stopped being frames. Any of these ends the
/// connection: there is no way to find the next frame boundary.
#[derive(Debug)]
pub enum FrameError {
    Io(std::io::Error),
    /// The stream ended inside a frame.
    Truncated,
    UnknownType(u8),
    TooLarge {
        kind: Kind,
        len: u32,
    },
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "{e}"),
            FrameError::Truncated => f.write_str("the connection ended inside a frame"),
            FrameError::UnknownType(t) => write!(f, "unknown frame type {t}"),
            FrameError::TooLarge { kind, len } => {
                write!(f, "{kind:?} frame of {len} bytes is over the limit")
            }
        }
    }
}

/// Read one frame. `Ok(None)` is a clean end: the stream closed between
/// frames. `max_data` is the data payload size this side announced.
pub async fn read_frame<R>(reader: &mut R, max_data: u32) -> Result<Option<Frame>, FrameError>
where
    R: AsyncRead + Unpin,
{
    let mut header = [0u8; HEADER];
    let mut filled = 0;
    while filled < HEADER {
        match reader.read(&mut header[filled..]).await {
            Ok(0) if filled == 0 => return Ok(None),
            Ok(0) => return Err(FrameError::Truncated),
            Ok(n) => filled += n,
            Err(e) => return Err(FrameError::Io(e)),
        }
    }
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let kind = Kind::from_wire(header[4]).ok_or(FrameError::UnknownType(header[4]))?;
    let stream = u32::from_be_bytes([header[5], header[6], header[7], header[8]]);
    let limit = match kind {
        Kind::Hello => MAX_HELLO,
        kind if kind.is_data() => max_data,
        _ => MAX_CONTROL,
    };
    // The limit is checked before the payload is allocated: a hostile length
    // must not become a 4 GiB buffer.
    if len > limit {
        return Err(FrameError::TooLarge { kind, len });
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            FrameError::Truncated
        } else {
            FrameError::Io(e)
        }
    })?;
    Ok(Some(Frame {
        kind,
        stream,
        payload,
    }))
}

/// What each side says first. Unknown fields are ignored and the optional
/// ones default, so a later version can add to it.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Hello {
    /// Oldest and newest protocol version the sender speaks.
    pub min: u16,
    pub max: u16,
    /// Credit the sender gives each stream for data sent TO it.
    pub window: u32,
    /// Largest data payload the sender accepts.
    pub frame: u32,
    /// The sender's chimaera version and build id, for messages and logs.
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub build: String,
}

impl Hello {
    /// This build's `HELLO`.
    pub fn ours() -> Self {
        Hello {
            min: PROTOCOL_MIN,
            max: PROTOCOL_MAX,
            window: WINDOW,
            frame: MAX_DATA,
            version: chimaera_core::VERSION.to_string(),
            build: chimaera_core::BUILD_ID.to_string(),
        }
    }

    pub fn to_frame(&self) -> Frame {
        Frame::json(Kind::Hello, 0, self)
    }

    pub fn from_frame(frame: &Frame) -> Result<Self, String> {
        if frame.kind != Kind::Hello {
            return Err(format!(
                "expected the relay protocol's hello, got a {:?} frame",
                frame.kind
            ));
        }
        let hello: Hello = serde_json::from_slice(&frame.payload)
            .map_err(|e| format!("unreadable relay hello: {e}"))?;
        // A window smaller than a frame could never be spent, and a tiny
        // frame would turn every write into thousands.
        if hello.min == 0
            || hello.min > hello.max
            || hello.frame < 256
            || hello.window < hello.frame
        {
            return Err(format!("invalid relay hello: {hello:?}"));
        }
        Ok(hello)
    }
}

/// The version two ends use: the newest both speak. An error says which side
/// is behind, in words a user can act on.
pub fn agree(ours: &Hello, theirs: &Hello) -> Result<u16, String> {
    let version = ours.max.min(theirs.max);
    if version >= ours.min && version >= theirs.min {
        return Ok(version);
    }
    let range = |h: &Hello| {
        if h.min == h.max {
            format!("version {}", h.min)
        } else {
            format!("versions {}-{}", h.min, h.max)
        }
    };
    Err(format!(
        "relay protocol mismatch: this chimaera ({}) speaks {}, the other end ({}) speaks {}",
        ours.version,
        range(ours),
        if theirs.version.is_empty() {
            "unknown version"
        } else {
            &theirs.version
        },
        range(theirs),
    ))
}

/// `OPEN`'s payload: the stream to start. A `kind` this build does not know
/// fails to parse and is answered with `RESET`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Open {
    /// Run a command line through the login shell.
    Exec {
        command: String,
        /// Whether the client will send stdin. Without it the command reads
        /// `/dev/null`.
        #[serde(default)]
        stdin: bool,
    },
    /// Connect to `host:port` from the relay's machine.
    Tcp { host: String, port: u16 },
    /// Write the stream's data to a file. A relative path is under the
    /// remote home, as `scp host:path` is.
    Put { path: String },
    /// The user's login shell on a terminal of its own, as `ssh -t host`
    /// gives it: a session leader on a fresh pty of `cols` × `rows`, with
    /// `TERM` set to `term`. Its bytes go both ways as `DATA` (the pty
    /// merges stdout and stderr), `RESIZE` changes its size, and it is hung
    /// up when the stream or the connection ends. Version 2 and later only.
    ///
    /// With `command`, that command line instead of the login shell, as
    /// `ssh -tt host <command>` runs it (`$SHELL -c`): what a long-lived
    /// command that must end with the terminal rides (an attached job's
    /// `srun`). The pty's hangup reaches it even when the relay is killed
    /// outright and none of its own cleanup runs.
    Pty {
        cols: u16,
        rows: u16,
        #[serde(default)]
        term: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
    },
}

/// `RESIZE`'s payload: a terminal's size in character cells.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Resize {
    pub cols: u16,
    pub rows: u16,
}

/// `CLOSE`'s payload.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Close {
    /// An exec's exit code; 0 for a tcp or put stream that finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// The signal that ended an exec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Bytes a put stream wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// `RESET`'s payload.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Reset {
    #[serde(default)]
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hello(min: u16, max: u16) -> Hello {
        Hello {
            min,
            max,
            ..Hello::ours()
        }
    }

    async fn read_all(bytes: &[u8]) -> Result<Vec<Frame>, FrameError> {
        let mut reader = bytes;
        let mut frames = Vec::new();
        while let Some(frame) = read_frame(&mut reader, MAX_DATA).await? {
            frames.push(frame);
        }
        Ok(frames)
    }

    #[tokio::test]
    async fn frames_round_trip_back_to_back() {
        let sent = [
            Hello::ours().to_frame(),
            Frame::new(Kind::Data, 7, b"hello".to_vec()),
            Frame::new(Kind::Eof, 7, Vec::new()),
            Frame::new(Kind::Window, u32::MAX, 4096u32.to_be_bytes().to_vec()),
            Frame::json(
                Kind::Resize,
                7,
                &Resize {
                    cols: 132,
                    rows: 43,
                },
            ),
        ];
        let bytes: Vec<u8> = sent.iter().flat_map(Frame::encode).collect();
        assert_eq!(read_all(&bytes).await.unwrap(), sent);
    }

    #[tokio::test]
    async fn a_stream_that_ends_inside_a_frame_is_an_error_not_an_end() {
        let bytes = Frame::new(Kind::Data, 1, vec![1, 2, 3, 4]).encode();
        for cut in 1..bytes.len() {
            assert!(
                matches!(read_all(&bytes[..cut]).await, Err(FrameError::Truncated)),
                "cut at {cut}"
            );
        }
        assert!(read_all(&[]).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_oversized_length_is_refused_before_it_is_allocated() {
        let mut bytes = Frame::new(Kind::Data, 1, Vec::new()).encode();
        bytes[..4].copy_from_slice(&(MAX_DATA + 1).to_be_bytes());
        assert!(matches!(
            read_all(&bytes).await,
            Err(FrameError::TooLarge {
                kind: Kind::Data,
                ..
            })
        ));
        // Control frames have their own, larger limit.
        let open = Frame::new(Kind::Open, 1, vec![b' '; MAX_DATA as usize + 1]).encode();
        assert_eq!(read_all(&open).await.unwrap().len(), 1);
        let mut huge = Frame::new(Kind::Open, 1, Vec::new()).encode();
        huge[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(
            read_all(&huge).await,
            Err(FrameError::TooLarge { .. })
        ));
    }

    #[tokio::test]
    async fn an_unknown_frame_type_ends_the_connection() {
        let mut bytes = Frame::new(Kind::Ping, 0, vec![0; 8]).encode();
        bytes[4] = 200;
        assert!(matches!(
            read_all(&bytes).await,
            Err(FrameError::UnknownType(200))
        ));
    }

    #[test]
    fn both_ends_pick_the_newest_version_they_share() {
        // Same build on both ends.
        assert_eq!(agree(&hello(1, 1), &hello(1, 1)), Ok(1));
        // A newer app against an older remote binary, and the reverse: each
        // side computes the same answer from the two ranges.
        assert_eq!(agree(&hello(1, 2), &hello(1, 1)), Ok(1));
        assert_eq!(agree(&hello(1, 1), &hello(1, 2)), Ok(1));
        assert_eq!(agree(&hello(1, 3), &hello(1, 1)), Ok(1));
        assert_eq!(agree(&hello(1, 1), &hello(1, 3)), Ok(1));
        assert_eq!(agree(&hello(2, 5), &hello(1, 3)), Ok(3));
        assert_eq!(agree(&hello(1, 3), &hello(2, 5)), Ok(3));
    }

    #[test]
    fn ranges_that_do_not_meet_fail_with_both_ranges_named() {
        for (ours, theirs) in [(hello(1, 1), hello(2, 3)), (hello(2, 3), hello(1, 1))] {
            let err = agree(&ours, &theirs).unwrap_err();
            assert!(err.contains("relay protocol mismatch"), "{err}");
            assert!(err.contains("version 1"), "{err}");
            assert!(err.contains("versions 2-3"), "{err}");
        }
    }

    #[test]
    fn a_hello_from_a_later_version_still_parses() {
        let later = br#"{"min":1,"max":9,"window":1048576,"frame":32768,"version":"9.0.0","build":"x","compress":"zstd","extra":{"a":1}}"#;
        let hello = Hello::from_frame(&Frame::new(Kind::Hello, 0, later.to_vec())).unwrap();
        assert_eq!((hello.min, hello.max), (1, 9));
        // The optional fields may be absent.
        let bare = br#"{"min":1,"max":1,"window":65536,"frame":4096}"#;
        let hello = Hello::from_frame(&Frame::new(Kind::Hello, 0, bare.to_vec())).unwrap();
        assert_eq!(hello.version, "");
    }

    #[test]
    fn a_hello_that_could_not_work_is_refused() {
        for bad in [
            r#"{"min":2,"max":1,"window":65536,"frame":4096}"#,
            r#"{"min":0,"max":1,"window":65536,"frame":4096}"#,
            r#"{"min":1,"max":1,"window":100,"frame":4096}"#,
            r#"{"min":1,"max":1,"window":65536,"frame":8}"#,
            r#"not json"#,
        ] {
            let frame = Frame::new(Kind::Hello, 0, bad.as_bytes().to_vec());
            assert!(Hello::from_frame(&frame).is_err(), "{bad}");
        }
        let data = Frame::new(Kind::Data, 0, Vec::new());
        assert!(Hello::from_frame(&data).is_err());
    }

    #[test]
    fn an_open_names_its_kind_and_an_unknown_kind_does_not_parse() {
        let exec: Open = serde_json::from_str(r#"{"kind":"exec","command":"true"}"#).unwrap();
        assert_eq!(
            exec,
            Open::Exec {
                command: "true".into(),
                stdin: false
            }
        );
        let pty: Open = serde_json::from_str(r#"{"kind":"pty","cols":80,"rows":24}"#).unwrap();
        assert_eq!(
            pty,
            Open::Pty {
                cols: 80,
                rows: 24,
                term: String::new(),
                command: None,
            }
        );
        let run: Open =
            serde_json::from_str(r#"{"kind":"pty","cols":80,"rows":24,"command":"srun x"}"#)
                .unwrap();
        assert!(matches!(run, Open::Pty { command: Some(c), .. } if c == "srun x"));
        // A login shell's open says nothing of a command.
        let shell = serde_json::to_string(&Open::Pty {
            cols: 80,
            rows: 24,
            term: String::new(),
            command: None,
        })
        .unwrap();
        assert!(!shell.contains("command"), "{shell}");
        // Nothing that listens exists, so asking for it is not a stream.
        for kind in ["listen", "bind", "accept", "forward-remote", "shell"] {
            let text = format!(r#"{{"kind":"{kind}","host":"0.0.0.0","port":22}}"#);
            assert!(serde_json::from_str::<Open>(&text).is_err(), "{kind}");
        }
    }
}
