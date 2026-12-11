//! The SSH relay: one long-lived `ssh <host>` whose stdio carries every
//! command, file copy and tunnel as a multiplexed stream, for hosts and
//! clients where OpenSSH's ControlMaster is not available (Windows has none).
//!
//! - [`frame`] is the wire: frames, `HELLO`, version agreement.
//! - [`mux`] is the multiplexer both ends run: credit windows and the
//!   interactive-before-bulk writer.
//! - [`server`] is `chimaera relay`, the remote end.
//! - [`client`] is the local end: exec, put, tcp and pty streams, and ping.
//! - [`pty`] is the relay's terminal: a login shell on a pty of its own.
//! - [`bootstrap`] is the `sh` script the one ssh runs to find (or receive)
//!   a chimaera binary and become the relay.
//!
//! Design and the reasons behind the numbers: `docs/design/ssh-relay-plan.md`.

pub mod bootstrap;
pub mod client;
pub mod frame;
mod mux;
mod pty;
pub mod server;

#[cfg(test)]
mod tests;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

use frame::{read_frame, Close, Hello, Kind};
use mux::{Event, Role, Stream, StreamTx};

pub use client::Client;
pub use server::serve;

/// `chimaera relay`: serve one client on this process's stdin and stdout
/// until the connection closes. Blocks; builds its own runtime — one thread,
/// since everything here waits on pipes and sockets, and a relay sits on a
/// shared login node for as long as the client is connected.
pub fn run_stdio() -> Result<(), String> {
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() {
        return Err(
            "chimaera relay is the far end of chimaera's ssh connection and speaks a binary \
             protocol on stdin and stdout; chimaera runs it over ssh, never by hand"
                .to_string(),
        );
    }
    // A relay killed outright removes nothing it staged: the next one does,
    // here, before it has staged anything of its own.
    server::sweep_staged_at_start();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("could not start the relay: {e}"))?;
    let served = runtime.block_on(serve(tokio::io::stdin(), tokio::io::stdout()));
    // Not a plain drop: tokio reads stdin on a blocking thread, and when the
    // relay ends on its own (a protocol error) that thread is still parked
    // in a read the runtime would wait on forever. `serve` has waited for
    // the copies it cut off to remove their files, so nothing that matters
    // is cut off here.
    runtime.shutdown_background();
    served
}

/// Send our `HELLO` and read the peer's. Both ends call this first, so the
/// two small frames cross and neither waits on the other.
async fn handshake<R, W>(reader: &mut R, writer: &mut W, ours: &Hello) -> Result<Hello, String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let sent = async {
        writer.write_all(&ours.to_frame().encode()).await?;
        writer.flush().await
    };
    sent.await
        .map_err(|e| format!("could not send the relay hello: {e}"))?;
    match read_frame(reader, ours.frame).await {
        Ok(Some(frame)) => Hello::from_frame(&frame),
        Ok(None) => Err("the connection closed before the relay said hello".to_string()),
        Err(e) => Err(format!("the relay did not say hello: {e}")),
    }
}

/// Copy `from` into the stream as data frames of `kind` until it ends.
async fn pump<R>(from: R, tx: StreamTx, kind: Kind)
where
    R: AsyncRead + Unpin,
{
    pump_watched(from, tx, kind, &Output::default()).await
}

/// [`pump`], telling `output` when it has bytes to send and when they are
/// sent, so the wait after a command exits can tell output still on its way
/// from a pipe nothing writes to.
async fn pump_watched<R>(mut from: R, tx: StreamTx, kind: Kind, output: &Output)
where
    R: AsyncRead + Unpin,
{
    let mut buf = vec![0u8; tx.chunk()];
    loop {
        match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let _sending = output.sending(n);
                if tx.data(kind, &buf[..n]).await.is_err() {
                    break;
                }
            }
        }
    }
}

/// What the output pumps of one exec or terminal are doing: how many hold
/// bytes they are still sending (waiting for credit or for the writer), how
/// many bytes they have read, and a wake-up at each change.
#[derive(Clone, Default)]
pub(crate) struct Output(std::sync::Arc<OutputState>);

#[derive(Default)]
struct OutputState {
    sending: std::sync::atomic::AtomicUsize,
    read: std::sync::atomic::AtomicU64,
    changed: tokio::sync::Notify,
}

/// Held while a pump sends what it read.
struct Sending<'a>(&'a OutputState);

impl Drop for Sending<'_> {
    fn drop(&mut self) {
        self.0
            .sending
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.0.changed.notify_one();
    }
}

impl Output {
    /// A pump read `bytes` and sends them until the guard drops.
    fn sending(&self, bytes: usize) -> Sending<'_> {
        use std::sync::atomic::Ordering;
        self.0
            .read
            .fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::SeqCst);
        self.0.sending.fetch_add(1, Ordering::SeqCst);
        self.0.changed.notify_one();
        Sending(&self.0)
    }

    /// Let `pumps` finish after the command has exited, within `budget` in
    /// all. The budget is spent, never restarted: a background process that
    /// inherited the pipes (an agent a login profile started) may hold them
    /// with nothing coming, or keep printing, and the stream must wait on
    /// neither. Only time a pump spends sending what it read (waiting for
    /// credit on a slow link) is not spent, so the command's own last output
    /// goes out whole; that holds for the first `tail` bytes read after the
    /// exit, more than any pipe or pty buffers, so a process that keeps the
    /// link full cannot hold the stream either. `false` when the pumps were
    /// stopped; nothing the command itself wrote was left unsent then.
    pub(crate) async fn drained(
        &self,
        pumps: &mut Pumps,
        budget: std::time::Duration,
        tail: u64,
    ) -> bool {
        use std::sync::atomic::Ordering;
        let read_at_exit = self.0.read.load(Ordering::SeqCst);
        let mut left = budget;
        loop {
            // A change after the reads below leaves its permit
            // (`notify_one`), so this wait returns at once.
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            let in_tail = self
                .0
                .read
                .load(Ordering::SeqCst)
                .wrapping_sub(read_at_exit)
                <= tail;
            let exempt = in_tail && self.0.sending.load(Ordering::SeqCst) > 0;
            let since = tokio::time::Instant::now();
            tokio::select! {
                () = pumps.done() => return true,
                () = &mut changed => {
                    if !exempt {
                        left = left.saturating_sub(since.elapsed());
                    }
                }
                () = tokio::time::sleep(left), if !exempt => {
                    pumps.stop();
                    return false;
                }
            }
        }
    }
}

/// The output pumps of one exec or terminal. Dropping them stops them.
#[derive(Default)]
pub(crate) struct Pumps(Vec<tokio::task::JoinHandle<()>>);

impl Pumps {
    pub(crate) fn push(&mut self, pump: tokio::task::JoinHandle<()>) {
        self.0.push(pump);
    }

    /// Wait for every pump to end. Cancel-safe: a pump that ended is
    /// forgotten, the rest are waited on again next time.
    async fn done(&mut self) {
        while let Some(pump) = self.0.last_mut() {
            let _ = pump.await;
            self.0.pop();
        }
    }

    pub(crate) fn stop(&mut self) {
        for pump in self.0.drain(..) {
            pump.abort();
        }
    }
}

impl Drop for Pumps {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Write a stream's received data to `to`, handing credit back as each chunk
/// lands, then close `to` when the queue ends. Credit follows the WRITE, not
/// the receive: a consumer that stops taking bytes stops the sender.
async fn drain<W>(
    mut queue: mpsc::UnboundedReceiver<Vec<u8>>,
    mut to: W,
    tx: StreamTx,
) -> std::io::Result<u64>
where
    W: AsyncWrite + Unpin,
{
    let mut total = 0u64;
    while let Some(chunk) = queue.recv().await {
        to.write_all(&chunk).await?;
        tx.grant(chunk.len());
        total += chunk.len() as u64;
    }
    to.shutdown().await?;
    Ok(total)
}

/// Join a stream to a TCP connection, both directions, until both are done.
/// Used on both ends: the relay's outgoing connection, and each connection a
/// client-side forward accepts.
async fn bridge(mut stream: Stream, sock: TcpStream, role: Role) {
    let tx = stream.tx();
    let _ = sock.set_nodelay(true);
    let (from_sock, to_sock) = sock.into_split();
    let mut up = tokio::spawn({
        let tx = tx.clone();
        async move {
            pump(from_sock, tx.clone(), Kind::Data).await;
            let _ = tx.eof().await;
        }
    });
    let (queue, queued) = mpsc::unbounded_channel();
    let mut down = tokio::spawn(drain(queued, to_sock, tx.clone()));
    let mut queue = Some(queue);
    let (mut up_done, mut down_done) = (false, false);
    loop {
        tokio::select! {
            event = stream.recv() => match event {
                Some(Event::Data(bytes)) => match &queue {
                    Some(queue) => { let _ = queue.send(bytes); }
                    None => tx.grant(bytes.len()),
                },
                // The peer's side is finished: let the socket's write half
                // close once what is queued has been written.
                Some(Event::Eof) => queue = None,
                // The relay finished both directions. What it sent before
                // the CLOSE may still be on its way into the socket: let it
                // land before the socket goes.
                Some(Event::Close(_)) => {
                    drop(queue.take());
                    if !down_done {
                        let _ = (&mut down).await;
                    }
                    break;
                }
                Some(Event::Reset(_)) | None => break,
                Some(_) => {}
            },
            _ = &mut up, if !up_done => up_done = true,
            written = &mut down, if !down_done => {
                down_done = true;
                if !matches!(written, Ok(Ok(_))) {
                    tx.reset("the connection was closed");
                    break;
                }
            }
        }
        if up_done && down_done && role == Role::Relay {
            tx.close(&Close {
                code: Some(0),
                ..Close::default()
            })
            .await;
            break;
        }
    }
    up.abort();
    down.abort();
}
