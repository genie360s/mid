//! Native-messaging host protocol for the browser extension.
//!
//! Chrome and Edge speak "native messaging": each message is a 4-byte **little-endian** length
//! prefix followed by that many bytes of UTF-8 JSON, exchanged over the host process's
//! stdin/stdout. This module is the transport (generic over [`Read`]/[`Write`] so it is unit
//! testable), the typed request/reply shapes, and a [`serve`] loop. The same framing is reused
//! for the loopback IPC in [`crate::ipc`].
//!
//! Clean-room: this is the standard Chrome native-messaging framing, not IDM's scheme
//! (research doc 04 — browser integration; mid replaces IDM's in-process click-catcher DLL and
//! kernel capture with a user-space MV3 extension + this host).

use crate::error::{Error, Result};
use crate::manager::DownloadEntry;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

/// Chrome caps a single native message at 1 MiB; reject anything larger (also a memory guard).
pub const MAX_MESSAGE_LEN: u32 = 1024 * 1024;

/// A download the extension captured and handed to mid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CaptureRequest {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referrer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookies: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
    /// What to save if the address is a video page.
    #[serde(default, deserialize_with = "crate::site::lenient")]
    pub quality: crate::site::Quality,
    /// Set when the browser already has this download and offers to hand it over: the host
    /// first checks that it can fetch the same file (see `Host::capture`) and refuses
    /// otherwise, so the browser keeps a download mid could not have completed.
    #[serde(default)]
    pub verify: bool,
    /// The size the browser sees, for that check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect_size: Option<u64>,
}

/// Messages the extension (and the CLI, over the same loopback IPC) sends to the host/app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    /// "Download this with mid" — from the browser capture or `mid add`.
    Capture(CaptureRequest),
    /// The extension saw the browser start this download, and nobody asked mid for it. The
    /// bridge turns it into a `Capture` if the user's rules want it (see
    /// [`crate::capture::Rules`]). Its own message, not a flag on `Capture`: a mid too old to
    /// know the rules refuses it, and the browser keeps the download.
    Offer(CaptureRequest),
    /// Liveness check. The extension also says which browser it runs in, so the app knows the
    /// extension is installed there; the CLI leaves `browser` out.
    Ping {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        browser: Option<String>,
    },
    /// "From now on, take this file type over" — from the extension's popup.
    TakeType { ext: String },
    /// List all managed downloads (`mid list`).
    List,
    /// Pause a download (`mid pause <id>`).
    Pause { id: u64 },
    /// Resume a download (`mid resume <id>`).
    Resume { id: u64 },
    /// Stop a download (`mid stop <id>`).
    Stop { id: u64 },
    /// Accept a quarantined download (`mid accept <id>`); `force` releases even a file a
    /// scanner flagged as malicious.
    Accept {
        id: u64,
        #[serde(default)]
        force: bool,
    },
    /// Ask the host to exit (`mid shutdown`).
    Shutdown,
    /// The user started the desktop app while it is already running: show its window.
    Show,
    /// The desktop app is starting: a daemon steps aside until the app is gone.
    Yield,
}

/// Replies the host/app sends back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostReply {
    Ok {
        message: String,
    },
    Error {
        message: String,
    },
    Pong,
    /// Snapshot of the managed downloads, for `mid list`.
    Downloads {
        downloads: Vec<DownloadEntry>,
    },
}

impl HostReply {
    pub fn ok(msg: impl Into<String>) -> Self {
        HostReply::Ok {
            message: msg.into(),
        }
    }
    pub fn error(msg: impl Into<String>) -> Self {
        HostReply::Error {
            message: msg.into(),
        }
    }
}

/// Read one framed message (`T`): 4-byte LE length, then that many bytes of JSON. Returns
/// `Ok(None)` on a clean EOF before any bytes (the channel closed).
pub fn read_message<R: Read, T: for<'de> Deserialize<'de>>(r: &mut R) -> Result<Option<T>> {
    read_message_max(r, MAX_MESSAGE_LEN)
}

/// [`read_message`] with a caller-chosen size cap (the IPC client reads long download lists).
pub fn read_message_max<R: Read, T: for<'de> Deserialize<'de>>(
    r: &mut R,
    max: u32,
) -> Result<Option<T>> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(Error::Io(e)),
    }
    let len = u32::from_le_bytes(len_buf);
    if len == 0 || len > max {
        return Err(Error::other(format!(
            "native message length {len} out of range (1..={max})"
        )));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    Ok(Some(serde_json::from_slice(&buf)?))
}

/// Write one framed message: 4-byte LE length prefix + JSON body, then flush.
pub fn write_message<W: Write, T: Serialize>(w: &mut W, msg: &T) -> Result<()> {
    let body = serde_json::to_vec(msg)?;
    let len = u32::try_from(body.len()).map_err(|_| Error::other("message too large to send"))?;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&body)?;
    w.flush()?;
    Ok(())
}

/// Run the native-messaging host loop: read [`HostMessage`]s from `input`, dispatch each
/// through `handler`, and write its [`HostReply`] to `output`. Returns when `input` reaches EOF.
pub fn serve<R, W, F>(mut input: R, mut output: W, mut handler: F) -> Result<()>
where
    R: Read,
    W: Write,
    F: FnMut(HostMessage) -> HostReply,
{
    while let Some(msg) = read_message::<_, HostMessage>(&mut input)? {
        tracing::debug!(target: "mid_core::nmh", ?msg, "native message received");
        let reply = handler(msg);
        write_message(&mut output, &reply)?;
    }
    tracing::debug!(target: "mid_core::nmh", "native messaging channel closed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn ping_parses_with_and_without_browser() {
        let bare: HostMessage = serde_json::from_str(r#"{"type":"ping"}"#).unwrap();
        assert_eq!(bare, HostMessage::Ping { browser: None });
        let edge: HostMessage =
            serde_json::from_str(r#"{"type":"ping","browser":"edge"}"#).unwrap();
        assert_eq!(
            edge,
            HostMessage::Ping {
                browser: Some("edge".into())
            }
        );
        assert_eq!(
            serde_json::to_string(&HostMessage::Ping { browser: None }).unwrap(),
            r#"{"type":"ping"}"#
        );
    }

    #[test]
    fn frame_roundtrip_and_prefix() {
        let msg = HostReply::ok("queued");
        let mut buf = Vec::new();
        write_message(&mut buf, &msg).unwrap();
        // First 4 bytes are the LE length of the JSON body.
        let body_len = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
        assert_eq!(body_len, buf.len() - 4);
        let back: HostReply = read_message(&mut Cursor::new(buf)).unwrap().unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn clean_eof_returns_none() {
        let got: Option<HostMessage> = read_message(&mut Cursor::new(Vec::new())).unwrap();
        assert!(got.is_none());
    }

    #[test]
    fn oversized_length_is_rejected() {
        let mut bad = (MAX_MESSAGE_LEN + 1).to_le_bytes().to_vec();
        bad.extend_from_slice(b"{}");
        assert!(read_message::<_, HostMessage>(&mut Cursor::new(bad)).is_err());
    }

    #[test]
    fn zero_length_is_rejected() {
        let bad = 0u32.to_le_bytes().to_vec();
        assert!(read_message::<_, HostMessage>(&mut Cursor::new(bad)).is_err());
    }

    #[test]
    fn capture_message_parses() {
        let json = br#"{"type":"capture","url":"https://host/f.bin","filename":"f.bin"}"#;
        let mut framed = (json.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(json);
        let msg: HostMessage = read_message(&mut Cursor::new(framed)).unwrap().unwrap();
        assert_eq!(
            msg,
            HostMessage::Capture(CaptureRequest {
                url: "https://host/f.bin".into(),
                filename: Some("f.bin".into()),
                referrer: None,
                cookies: None,
                user_agent: None,
                quality: Default::default(),
                verify: false,
                expect_size: None,
            })
        );
    }

    #[test]
    fn control_messages_roundtrip() {
        for msg in [
            HostMessage::List,
            HostMessage::Pause { id: 7 },
            HostMessage::Resume { id: 7 },
            HostMessage::Stop { id: 7 },
        ] {
            let mut buf = Vec::new();
            write_message(&mut buf, &msg).unwrap();
            let back: HostMessage = read_message(&mut Cursor::new(buf)).unwrap().unwrap();
            assert_eq!(msg, back);
        }
        // `mid pause 3` on the wire.
        let json = br#"{"type":"pause","id":3}"#;
        let mut framed = (json.len() as u32).to_le_bytes().to_vec();
        framed.extend_from_slice(json);
        let msg: HostMessage = read_message(&mut Cursor::new(framed)).unwrap().unwrap();
        assert_eq!(msg, HostMessage::Pause { id: 3 });
    }

    #[test]
    fn downloads_reply_roundtrips_empty() {
        let msg = HostReply::Downloads { downloads: vec![] };
        let mut buf = Vec::new();
        write_message(&mut buf, &msg).unwrap();
        let back: HostReply = read_message(&mut Cursor::new(buf)).unwrap().unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn serve_dispatches_each_message() {
        // Two framed requests: Ping, then a Capture.
        let mut input = Vec::new();
        write_message(&mut input, &HostMessage::Ping { browser: None }).unwrap();
        write_message(
            &mut input,
            &HostMessage::Capture(CaptureRequest {
                url: "https://host/x".into(),
                filename: None,
                referrer: None,
                cookies: None,
                user_agent: None,
                quality: Default::default(),
                verify: false,
                expect_size: None,
            }),
        )
        .unwrap();

        let mut output = Vec::new();
        serve(Cursor::new(input), &mut output, |msg| match msg {
            HostMessage::Ping { .. } => HostReply::Pong,
            HostMessage::Capture(_) => HostReply::ok("queued"),
            _ => HostReply::error("unhandled"),
        })
        .unwrap();

        // Decode the two replies back out of the output stream.
        let mut cur = Cursor::new(output);
        let r1: HostReply = read_message(&mut cur).unwrap().unwrap();
        let r2: HostReply = read_message(&mut cur).unwrap().unwrap();
        assert_eq!(r1, HostReply::Pong);
        assert_eq!(r2, HostReply::ok("queued"));
        assert!(read_message::<_, HostReply>(&mut cur).unwrap().is_none());
    }
}
