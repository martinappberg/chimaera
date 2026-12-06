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
async fn pump<R>(mut from: R, tx: StreamTx, kind: Kind)
where
    R: AsyncRead + Unpin,
{
    let mut buf = vec![0u8; tx.chunk()];
    loop {
        match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if tx.data(kind, &buf[..n]).await.is_err() {
                    break;
                }
            }
        }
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
