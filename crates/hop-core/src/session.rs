use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::mpsc;

/// Every protocol (shell, ssh, telnet, serial, rdp) implements this trait in
/// its own crate. The app crate only ever talks to a `Box<dyn Session>` — it
/// never knows which protocol crate produced it.
#[async_trait]
pub trait Session: Send {
    /// Start the session's I/O loop. Implementations spawn their own tokio
    /// task(s) internally and must not block the caller. Output bytes and
    /// lifecycle notifications are pushed onto `events` as they occur.
    async fn start(&mut self, events: mpsc::UnboundedSender<SessionEvent>) -> Result<(), SessionError>;

    /// Send raw input (keystrokes, pasted text) to the remote/local process.
    async fn write(&mut self, data: Bytes) -> Result<(), SessionError>;

    /// Notify the session of a terminal grid resize, in character cells.
    async fn resize(&mut self, cols: u16, rows: u16) -> Result<(), SessionError>;

    /// Tear the session down and release its resources.
    async fn shutdown(&mut self) -> Result<(), SessionError>;

    /// A way to run one-off commands where this session's shell runs,
    /// without typing them into it — e.g. a folder action's status check.
    /// Asked for once, after `start` succeeds; `None` for protocols with no
    /// shell to run commands in.
    fn command_runner(&self) -> Option<Arc<dyn CommandRunner>> {
        None
    }
}

/// Runs a command out of band, next to a session rather than inside it: a
/// local process for a local shell, a separate exec channel for SSH.
#[async_trait]
pub trait CommandRunner: Send + Sync {
    /// Runs `command` in the directory `cwd` and returns its exit code.
    /// Output is discarded.
    async fn run(&self, command: &str, cwd: &str) -> Result<i32, SessionError>;
}

/// Events flow one direction: protocol crate -> event bridge -> frontend.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEvent {
    /// Raw output bytes to be written into the terminal/canvas.
    Data { data: Bytes },
    /// The session's own idea of a title changed (e.g. shell `cwd`, SSH banner).
    TitleChanged { title: String },
    /// The session's working directory changed — only a local shell can
    /// see this directly (see hop-shell); other protocols leave it to the
    /// frontend, which reads it from the terminal's own escape sequences.
    CwdChanged { path: String },
    /// A different program took over the session's terminal: its process
    /// name, or the shell's own name while it sits at the prompt. Local
    /// shells on Linux only (see hop-shell).
    ForegroundChanged { command: String },
    /// Connection state changed (used to drive the status dot in the UI).
    StateChanged { state: SessionState },
    /// The session ended, cleanly or otherwise.
    Closed { reason: Option<String> },
    /// A non-fatal error the UI should surface (e.g. auth prompt failure).
    Error { message: String },
    /// The server's SSH host key doesn't match what Hop last recorded for
    /// this host — could be a legitimate key rotation (e.g. the server was
    /// rebuilt) or an active MITM. The connection is refused either way;
    /// this only gives the UI what it needs to offer trusting the new key
    /// and retrying, on explicit user confirmation.
    #[serde(rename_all = "camelCase")]
    HostKeyMismatch { host_id: String, fingerprint: String, key_base64: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Connecting,
    Connected,
    Disconnected,
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("session already closed")]
    Closed,
}

/// Which protocol crate should produce the `Session` for a given tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    Shell,
    Ssh,
    Telnet,
    Serial,
    Rdp,
}
