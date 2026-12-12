//! The local end of a relay connection: open streams, collect their output,
//! and notice when the connection is gone.

use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

use super::frame::{agree, Close, Hello, Kind, Open, Resize, PTY_VERSION};
use super::mux::{Event, Mux, Role, Stream, StreamTx};
use super::{bridge, handshake};

/// Why a stream did not finish.
#[derive(Debug)]
pub enum StreamError {
    /// The connection ended (or was never usable). Everything on it failed
    /// together; a new connection is needed.
    Lost(String),
    /// The relay answered for this stream alone: it could not start it, or
    /// it failed part way.
    Refused(String),
    /// The output passed the caller's limit.
    Limit(String),
    /// Something on this machine failed (reading the file a `put` copies):
    /// neither the relay nor the connection is to blame.
    Local(String),
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::Lost(why)
            | StreamError::Refused(why)
            | StreamError::Limit(why)
            | StreamError::Local(why) => f.write_str(why),
        }
    }
}

/// A finished command.
#[derive(Debug)]
pub struct ExecOutput {
    pub close: Close,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// One relay connection, client side.
pub struct Client {
    mux: Mux,
    /// What the relay announced.
    pub theirs: Hello,
    /// The protocol version both ends use.
    pub version: u16,
}

impl Client {
    /// Exchange `HELLO`s over an established byte stream and start.
    pub async fn connect<R, W>(reader: R, writer: W) -> Result<Client, String>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        Self::connect_with(reader, writer, Hello::ours()).await
    }

    pub(crate) async fn connect_with<R, W>(
        mut reader: R,
        mut writer: W,
        ours: Hello,
    ) -> Result<Client, String>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let theirs = handshake(&mut reader, &mut writer, &ours).await?;
        let version = agree(&ours, &theirs)?;
        let (mux, _) = Mux::start(Role::Client, reader, writer, &ours, &theirs);
        Ok(Client {
            mux,
            theirs,
            version,
        })
    }

    fn lost(&self) -> StreamError {
        StreamError::Lost(
            self.mux
                .closed_reason()
                .unwrap_or_else(|| "the relay connection ended".to_string()),
        )
    }

    /// Open a stream and wait for the relay to say it is up.
    async fn open(&self, open: &Open) -> Result<Stream, StreamError> {
        let mut stream = self.mux.open(open).map_err(StreamError::Lost)?;
        match stream.recv().await {
            Some(Event::Opened) => Ok(stream),
            Some(Event::Reset(why)) => Err(StreamError::Refused(why)),
            Some(other) => Err(StreamError::Refused(format!(
                "the relay answered an open with {other:?}"
            ))),
            None => Err(self.lost()),
        }
    }

    /// Run a command line through the remote login shell and collect its
    /// output, up to `stdout_cap` / `stderr_cap` bytes. `stdin` is sent and
    /// then closed; without it the command reads `/dev/null`. Dropping the
    /// future resets the stream, which hangs the command up.
    pub async fn exec(
        &self,
        command: &str,
        stdin: Option<&[u8]>,
        stdout_cap: usize,
        stderr_cap: usize,
    ) -> Result<ExecOutput, StreamError> {
        let mut stream = self
            .open(&Open::Exec {
                command: command.to_string(),
                stdin: stdin.is_some(),
            })
            .await?;
        let tx = stream.tx();
        // Sent while the output is read: a script that fills its stdout
        // before reading all its stdin must not deadlock against us.
        let feeder = stdin.map(|bytes| {
            let tx = tx.clone();
            let bytes = bytes.to_vec();
            AbortOnDrop(tokio::spawn(async move {
                if tx.data(Kind::Data, &bytes).await.is_ok() {
                    let _ = tx.eof().await;
                }
            }))
        });
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let result = loop {
            match stream.recv().await {
                Some(Event::Data(bytes)) => {
                    if stdout.len() + bytes.len() > stdout_cap {
                        break Err(StreamError::Limit(format!(
                            "child stdout exceeded the {stdout_cap}-byte limit"
                        )));
                    }
                    tx.grant(bytes.len());
                    stdout.extend_from_slice(&bytes);
                }
                Some(Event::DataErr(bytes)) => {
                    if stderr.len() + bytes.len() > stderr_cap {
                        break Err(StreamError::Limit(format!(
                            "child stderr exceeded the {stderr_cap}-byte limit"
                        )));
                    }
                    tx.grant(bytes.len());
                    stderr.extend_from_slice(&bytes);
                }
                Some(Event::Close(close)) => {
                    break Ok(ExecOutput {
                        close,
                        stdout,
                        stderr,
                    })
                }
                Some(Event::Reset(why)) => break Err(StreamError::Refused(why)),
                Some(Event::Opened | Event::Eof | Event::Resize(_)) => {}
                None => break Err(self.lost()),
            }
        };
        drop(feeder);
        result
    }

    /// Start a long-lived command and hand back its pipes. Its stdin stays
    /// open until the child is dropped or killed, which hangs it up.
    pub async fn spawn(&self, command: &str) -> Result<ExecChild, StreamError> {
        let mut stream = self
            .open(&Open::Exec {
                command: command.to_string(),
                stdin: true,
            })
            .await?;
        let tx = stream.tx();
        // Bounded: a reader that stops taking output stops the credit, and
        // with it the command, like a full pipe.
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(8);
        let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>(8);
        let (status_tx, status) = watch::channel(None);
        let mux = self.mux.clone();
        let task = tokio::spawn(async move {
            let ended = loop {
                match stream.recv().await {
                    Some(Event::Data(bytes)) => {
                        let n = bytes.len();
                        let _ = out_tx.send(bytes).await;
                        tx.grant(n);
                    }
                    Some(Event::DataErr(bytes)) => {
                        let n = bytes.len();
                        let _ = err_tx.send(bytes).await;
                        tx.grant(n);
                    }
                    Some(Event::Close(close)) => break Ok(close),
                    Some(Event::Reset(why)) => break Err(why),
                    Some(Event::Opened | Event::Eof | Event::Resize(_)) => {}
                    None => {
                        break Err(mux
                            .closed_reason()
                            .unwrap_or_else(|| "the relay connection ended".to_string()))
                    }
                }
            };
            let _ = status_tx.send(Some(ended));
        });
        Ok(ExecChild {
            stdout: Some(ChanReader::new(out_rx)),
            stderr: Some(ChanReader::new(err_rx)),
            status,
            task: AbortOnDrop(task),
        })
    }

    /// Whether this connection carries terminals: both ends speak a
    /// protocol version that has the `pty` stream.
    pub fn has_terminals(&self) -> bool {
        self.version >= PTY_VERSION
    }

    /// Start the remote login shell on a terminal of `cols` × `rows`
    /// (`TERM` = `term`). On a connection that agreed on a version without
    /// terminals nothing is sent and the answer is a refusal, as an older
    /// relay's own would be. Dropping the child hangs the shell up.
    pub async fn pty(&self, cols: u16, rows: u16, term: &str) -> Result<PtyChild, StreamError> {
        self.open_pty(cols, rows, term, None).await
    }

    /// Run `command` on a terminal of its own, as `ssh -tt host <command>`
    /// does: the relay's pty is its controlling terminal, so the kernel
    /// hangs it up when the terminal goes, however the relay goes (killed
    /// outright included). Refused, as [`Client::pty`] is, on a connection
    /// without terminals. Dropping the child hangs the command up.
    pub async fn pty_running(
        &self,
        command: &str,
        cols: u16,
        rows: u16,
        term: &str,
    ) -> Result<PtyChild, StreamError> {
        self.open_pty(cols, rows, term, Some(command.to_string()))
            .await
    }

    async fn open_pty(
        &self,
        cols: u16,
        rows: u16,
        term: &str,
        command: Option<String>,
    ) -> Result<PtyChild, StreamError> {
        if !self.has_terminals() {
            return Err(StreamError::Refused(format!(
                "the relay on this host speaks relay protocol {}, which has no terminals (they \
                 need version {PTY_VERSION}, a newer chimaera there)",
                self.version
            )));
        }
        let mut stream = self
            .open(&Open::Pty {
                cols,
                rows,
                term: term.to_string(),
                command,
            })
            .await?;
        let tx = stream.tx();
        // Bounded, as a spawned command's output is: a reader that stops
        // taking output stops the credit, and with it the shell.
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(8);
        let (status_tx, status) = watch::channel(None);
        let mux = self.mux.clone();
        let task = tokio::spawn({
            let tx = tx.clone();
            async move {
                let ended = loop {
                    match stream.recv().await {
                        Some(Event::Data(bytes) | Event::DataErr(bytes)) => {
                            let n = bytes.len();
                            let _ = out_tx.send(bytes).await;
                            tx.grant(n);
                        }
                        Some(Event::Close(close)) => break Ok(close),
                        Some(Event::Reset(why)) => break Err(why),
                        Some(_) => {}
                        None => {
                            break Err(mux
                                .closed_reason()
                                .unwrap_or_else(|| "the relay connection ended".to_string()))
                        }
                    }
                };
                // The output ends before the status is known: a reader
                // that sees end-of-file finds the status ready.
                drop(out_tx);
                let _ = status_tx.send(Some(ended));
            }
        });
        Ok(PtyChild {
            output: Some(ChanReader::new(out_rx)),
            input: tx,
            status,
            task: AbortOnDrop(task),
        })
    }

    /// Copy `from` to the remote file `path` (relative paths are under the
    /// remote home). Returns the bytes the relay wrote.
    pub async fn put<R>(&self, mut from: R, path: &str) -> Result<u64, StreamError>
    where
        R: AsyncRead + Unpin,
    {
        let mut stream = self
            .open(&Open::Put {
                path: path.to_string(),
            })
            .await?;
        let tx = stream.tx();
        let send = async {
            let mut buf = vec![0u8; tx.chunk()];
            loop {
                let n = from
                    .read(&mut buf)
                    .await
                    .map_err(|e| format!("reading the file to copy failed: {e}"))?;
                if n == 0 {
                    break;
                }
                if tx.data(Kind::Data, &buf[..n]).await.is_err() {
                    // The stream's own event says why.
                    return Ok(());
                }
            }
            let _ = tx.eof().await;
            Ok::<(), String>(())
        };
        tokio::pin!(send);
        let mut sending = true;
        loop {
            tokio::select! {
                sent = &mut send, if sending => {
                    sending = false;
                    // Dropping the stream on the way out resets it: the
                    // relay removes what it staged.
                    if let Err(why) = sent {
                        return Err(StreamError::Local(why));
                    }
                }
                event = stream.recv() => match event {
                    Some(Event::Close(close)) => return Ok(close.bytes.unwrap_or_default()),
                    Some(Event::Reset(why)) => return Err(StreamError::Refused(why)),
                    Some(_) => {}
                    None => return Err(self.lost()),
                },
            }
        }
    }

    /// Carry one accepted local connection to `host:port` as seen from the
    /// relay's machine, until either side closes.
    pub async fn tunnel(&self, sock: TcpStream, host: &str, port: u16) -> Result<(), StreamError> {
        let stream = self
            .open(&Open::Tcp {
                host: host.to_string(),
                port,
            })
            .await?;
        bridge(stream, sock, Role::Client).await;
        Ok(())
    }

    /// Round-trip a ping. Bound it with a timeout: no answer is how a dead
    /// link shows.
    pub async fn ping(&self) -> Result<(), String> {
        self.mux.ping().await
    }

    /// Why the connection ended, once it has.
    pub fn closed_reason(&self) -> Option<String> {
        self.mux.closed_reason()
    }

    /// Wait until the connection ends.
    pub async fn closed(&self) -> String {
        self.mux.closed().await
    }

    /// End the connection: every stream fails, the relay reads end-of-file.
    pub fn shutdown(&self, why: &str) {
        self.mux.shutdown(why);
    }

    #[cfg(test)]
    pub(crate) fn mux(&self) -> &Mux {
        &self.mux
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A command started with [`Client::spawn`]. Dropping it resets the stream:
/// the relay hangs the command up.
pub struct ExecChild {
    pub stdout: Option<ChanReader>,
    pub stderr: Option<ChanReader>,
    status: watch::Receiver<Option<Result<Close, String>>>,
    task: AbortOnDrop,
}

impl ExecChild {
    /// Wait for the command to end: how it closed, or why the stream failed.
    pub async fn wait(&mut self) -> Result<Close, String> {
        match self.status.wait_for(Option::is_some).await {
            Ok(ended) => ended.clone().unwrap_or(Ok(Close::default())),
            // The task was aborted by `kill`.
            Err(_) => Err("the command was hung up".to_string()),
        }
    }

    /// Hang the command up now.
    pub fn kill(&mut self) {
        self.task.0.abort();
    }
}

/// A remote login shell on a terminal of its own, from [`Client::pty`].
/// Dropping it resets the stream: the relay hangs the shell up.
pub struct PtyChild {
    /// The terminal's output (a pty merges stdout and stderr). Ends when
    /// the stream does.
    pub output: Option<ChanReader>,
    input: StreamTx,
    status: watch::Receiver<Option<Result<Close, String>>>,
    task: AbortOnDrop,
}

impl PtyChild {
    /// Type `bytes`, waiting for credit as needed. An error means the
    /// stream is gone; [`PtyChild::wait`] says why.
    pub async fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.input
            .data(Kind::Data, bytes)
            .await
            .map_err(|_| "the terminal's stream has ended".to_string())
    }

    /// The terminal's new size in character cells.
    pub fn resize(&self, cols: u16, rows: u16) {
        self.input.resize(Resize { cols, rows });
    }

    /// Wait for the shell to end: how it exited, or why the stream failed.
    pub async fn wait(&mut self) -> Result<Close, String> {
        match self.status.wait_for(Option::is_some).await {
            Ok(ended) => ended.clone().unwrap_or(Ok(Close::default())),
            Err(_) => Err("the terminal was hung up".to_string()),
        }
    }

    /// Hang the shell up now.
    pub fn kill(&mut self) {
        self.task.0.abort();
    }

    /// A handle that types into and resizes this terminal from another task
    /// (one that may wait for credit while this one reads the output).
    pub fn input(&self) -> PtyInput {
        PtyInput(self.input.clone())
    }

    /// [`PtyChild::wait`] as a future of its own, for a caller that hands
    /// the child somewhere else to keep it alive.
    pub fn ended(
        &self,
    ) -> impl std::future::Future<Output = Result<Close, String>> + Send + 'static {
        let mut status = self.status.clone();
        async move {
            match status.wait_for(Option::is_some).await {
                Ok(ended) => ended.clone().unwrap_or(Ok(Close::default())),
                Err(_) => Err("the terminal was hung up".to_string()),
            }
        }
    }
}

/// Typing into, and resizing, a [`PtyChild`]'s terminal. It does not keep
/// the terminal open: that is the child's.
#[derive(Clone)]
pub struct PtyInput(StreamTx);

impl PtyInput {
    /// As [`PtyChild::write`].
    pub async fn write(&self, bytes: &[u8]) -> Result<(), String> {
        self.0
            .data(Kind::Data, bytes)
            .await
            .map_err(|_| "the terminal's stream has ended".to_string())
    }

    /// As [`PtyChild::resize`].
    pub fn resize(&self, cols: u16, rows: u16) {
        self.0.resize(Resize { cols, rows });
    }
}

/// One of a spawned command's output pipes, as an `AsyncRead`.
pub struct ChanReader {
    rx: mpsc::Receiver<Vec<u8>>,
    current: Vec<u8>,
    at: usize,
}

impl ChanReader {
    fn new(rx: mpsc::Receiver<Vec<u8>>) -> Self {
        ChanReader {
            rx,
            current: Vec::new(),
            at: 0,
        }
    }
}

impl AsyncRead for ChanReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        loop {
            if self.at < self.current.len() {
                let n = buf.remaining().min(self.current.len() - self.at);
                buf.put_slice(&self.current[self.at..self.at + n]);
                self.at += n;
                return Poll::Ready(Ok(()));
            }
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => {
                    self.current = chunk;
                    self.at = 0;
                }
                // The command ended: end of file.
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}
