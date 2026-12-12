//! The multiplexer both ends of a relay connection run: one reader task that
//! sorts incoming frames into streams, one writer task that picks which
//! frame goes out next, and per-stream credit in both directions.
//!
//! Three rules carry the design:
//!
//! - **The reader never waits on a consumer.** A stream's data lands in its
//!   own queue, and the peer cannot send more than the credit it was given,
//!   so that queue holds at most one window.
//! - **A sender spends credit per byte and waits when it has none.** The
//!   receiver hands credit back as its consumer takes the bytes
//!   ([`StreamTx::grant`]), so a slow consumer slows one stream only.
//! - **The writer sends control frames first, then interactive streams, then
//!   bulk ones**, one frame at a time. A file copy cannot starve a terminal:
//!   what a keystroke can find ahead of it on the link is what the copy had
//!   already sent, at most one window (a second or two on a slow uplink,
//!   nothing to notice on a fast one), never the rest of the file. Nor can
//!   busy interactive streams starve a copy: a waiting bulk frame goes out
//!   after [`BULK_AFTER`] interactive ones in a row.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch, Semaphore};

use super::frame::{read_frame, Close, Frame, Hello, Kind, Open, Reset, Resize};

/// Streams one connection carries at once. A window's UI holds a socket per
/// open terminal and chat, so this is sized for several busy windows.
pub(crate) const MAX_STREAMS: usize = 256;

/// Received bytes that may wait on consumers across ALL streams. Per-stream
/// windows alone would allow `MAX_STREAMS` full windows; this is the hard
/// ceiling on what one end buffers. Reaching it takes dozens of stalled
/// consumers at once, and then the stream whose data would pass it is reset.
/// The reader itself never stops: `WINDOW` and `PONG` frames are what the
/// other streams, and the check that the link is alive, are waiting for.
pub(crate) const MAX_BUFFERED: usize = 16 * 1024 * 1024;

/// What the relay resets a stream of a kind it does not know with. An older
/// relay says the same for a kind added after it, so a client can probe.
pub(crate) const UNSUPPORTED: &str = "this relay does not support that kind of stream";

/// What a stream is reset with at [`MAX_BUFFERED`].
const OVER_BUFFERED: &str = "too much undelivered data is waiting on this connection";

/// Control frames (`OPEN`, `OPENED`, `RESET`, `WINDOW`, `PING`, `PONG`)
/// that may wait for the writer. Each is owed for something bounded (a
/// stream, a window's worth of data read, a ping), so a healthy connection
/// stays far below this even with every stream busy; past it the peer is
/// sending without reading what comes back, and the connection ends.
const MAX_CONTROL_QUEUED: usize = 8192;

/// The reason a connection reports when its peer closed it between frames:
/// the clean end, as opposed to a failure.
pub(crate) const CLOSED: &str = "the relay connection closed";

/// Interactive frames the writer sends in a row before a waiting bulk frame
/// gets its turn: interactive traffic keeps its preference (a keystroke
/// waits at most one bulk frame more), and a copy is never starved by it.
const BULK_AFTER: usize = 8;

/// Most send credit a stream may be handed. A peer that keeps granting
/// without ever being sent data is broken or hostile.
const MAX_CREDIT: usize = 1 << 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Role {
    /// Opens streams (the app or CLI).
    Client,
    /// Serves them (`chimaera relay`).
    Relay,
}

/// How a stream's outgoing data is scheduled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    /// Commands, terminals and tunnel traffic: sent before any bulk frame.
    Interactive,
    /// File copies: sent when nothing interactive is waiting.
    Bulk,
}

impl Class {
    pub(crate) fn of(open: &Open) -> Self {
        match open {
            Open::Put { .. } => Class::Bulk,
            Open::Exec { .. } | Open::Tcp { .. } | Open::Pty { .. } => Class::Interactive,
        }
    }
}

/// What a stream's consumer receives, in order.
#[derive(Debug)]
pub(crate) enum Event {
    Opened,
    Data(Vec<u8>),
    DataErr(Vec<u8>),
    Eof,
    Close(Close),
    Reset(String),
    /// A terminal's new size (relay side, `pty` streams; a relay on Windows
    /// has no terminals to resize).
    Resize(#[cfg_attr(not(unix), allow(dead_code))] Resize),
}

/// The stream is gone: reset, closed, or the connection ended.
#[derive(Debug)]
pub(crate) struct Gone;

struct Entry {
    tx: mpsc::UnboundedSender<Event>,
    /// Bytes this end may still send on the stream.
    credit: Arc<Semaphore>,
    /// Bytes the peer may still send before it needs a `WINDOW`.
    allowed: u32,
    /// Bytes delivered to the consumer's queue and not yet taken.
    queued: usize,
    /// Bytes the consumer took that have not been granted back yet.
    ungranted: u32,
}

struct Shared {
    role: Role,
    /// Unbounded as a channel (it is fed from places that cannot wait: a
    /// drop, the reader); bounded by count through [`Shared::control`].
    ctrl: mpsc::UnboundedSender<Frame>,
    ctrl_waiting: AtomicUsize,
    interactive: mpsc::Sender<Frame>,
    bulk: mpsc::Sender<Frame>,
    streams: Mutex<HashMap<u32, Entry>>,
    pings: Mutex<HashMap<u64, oneshot::Sender<()>>>,
    next_ping: AtomicU64,
    /// The next stream id (client side). Held from taking an id until its
    /// `OPEN` is queued: the relay ends a connection whose stream ids arrive
    /// out of order, and two threads opening at once would otherwise race
    /// from the counter to the queue.
    next_stream: Mutex<u32>,
    /// `Some(why)` once the connection has ended.
    closed: watch::Sender<Option<String>>,
    /// Credit a new stream gets for sending, from the peer's `HELLO`.
    peer_window: u32,
    /// Largest data payload to send: ours, capped by the peer's.
    chunk: usize,
    /// Our own window and data-frame limit, as announced.
    window: u32,
    frame: u32,
    /// Hand credit back once this much has been consumed.
    grant_at: u32,
    buffered: AtomicUsize,
    /// Highest stream id the client has opened (relay side).
    last_open: AtomicU32,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// A stream the client opened, with what it asked for (relay side).
pub(crate) type Accepted = (Stream, Open);

/// One end of a relay connection, after the `HELLO` exchange.
#[derive(Clone)]
pub(crate) struct Mux {
    shared: Arc<Shared>,
}

impl Mux {
    /// Start the reader and writer tasks over a connection whose `HELLO`s
    /// were already exchanged. The receiver yields the streams the peer
    /// opens (never anything on the client side).
    pub(crate) fn start<R, W>(
        role: Role,
        reader: R,
        writer: W,
        ours: &Hello,
        theirs: &Hello,
    ) -> (Mux, mpsc::UnboundedReceiver<Accepted>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (ctrl, ctrl_rx) = mpsc::unbounded_channel();
        // Small queues: a frame waits in its sender until the writer is
        // nearly ready for it, so the order between streams is decided late.
        let (interactive, interactive_rx) = mpsc::channel(4);
        let (bulk, bulk_rx) = mpsc::channel(1);
        let (accept, accepted) = mpsc::unbounded_channel();
        let (closed, _) = watch::channel(None);
        let shared = Arc::new(Shared {
            role,
            ctrl,
            ctrl_waiting: AtomicUsize::new(0),
            interactive,
            bulk,
            streams: Mutex::new(HashMap::new()),
            pings: Mutex::new(HashMap::new()),
            next_ping: AtomicU64::new(1),
            next_stream: Mutex::new(1),
            closed,
            peer_window: theirs.window,
            chunk: ours.frame.min(theirs.frame) as usize,
            window: ours.window,
            frame: ours.frame,
            // Never more than the window less one frame, or a sender could
            // wait for credit the receiver is still holding back.
            grant_at: (ours.window / 8).min(ours.window - ours.frame).max(1),
            buffered: AtomicUsize::new(0),
            last_open: AtomicU32::new(0),
        });
        tokio::spawn(write_loop(
            writer,
            ctrl_rx,
            interactive_rx,
            bulk_rx,
            Arc::clone(&shared),
        ));
        tokio::spawn(read_loop(reader, Arc::clone(&shared), accept));
        (Mux { shared }, accepted)
    }

    /// Open a stream (client side). The caller waits for [`Event::Opened`].
    pub(crate) fn open(&self, open: &Open) -> Result<Stream, String> {
        let payload = serde_json::to_vec(open).unwrap_or_default();
        if payload.len() > super::frame::MAX_CONTROL as usize {
            return Err(format!(
                "a {}-byte command line is too long for the relay",
                payload.len()
            ));
        }
        let mut next = lock(&self.shared.next_stream);
        let id = *next;
        if id == u32::MAX {
            let why = "the relay connection ran out of stream ids".to_string();
            self.shared.shut(why.clone());
            return Err(why);
        }
        let stream = self.shared.register(id, Class::of(open))?;
        *next = id + 1;
        // Queued under the id's lock, on the one queue that keeps its order.
        self.shared.control(Frame::new(Kind::Open, id, payload));
        Ok(stream)
    }

    /// Round-trip a `PING`. The caller bounds it; an unanswered ping is how a
    /// dead link shows.
    pub(crate) async fn ping(&self) -> Result<(), String> {
        let id = self.shared.next_ping.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.shared.pings).insert(id, tx);
        // Forget the waiter if the caller gives up first.
        struct Forget<'a>(&'a Shared, u64);
        impl Drop for Forget<'_> {
            fn drop(&mut self) {
                lock(&self.0.pings).remove(&self.1);
            }
        }
        let _forget = Forget(&self.shared, id);
        if let Some(why) = self.closed_reason() {
            return Err(why);
        }
        self.shared
            .control(Frame::new(Kind::Ping, 0, id.to_be_bytes().to_vec()));
        rx.await.map_err(|_| {
            self.closed_reason()
                .unwrap_or_else(|| "the relay connection ended".to_string())
        })
    }

    /// Why the connection ended, once it has.
    pub(crate) fn closed_reason(&self) -> Option<String> {
        self.shared.closed.borrow().clone()
    }

    /// Wait until the connection ends; the reason.
    pub(crate) async fn closed(&self) -> String {
        let mut rx = self.shared.closed.subscribe();
        let reason = match rx.wait_for(Option::is_some).await {
            Ok(reason) => reason.clone(),
            Err(_) => None,
        };
        reason.unwrap_or_default()
    }

    /// End the connection from this side: every stream fails, both tasks
    /// stop, and the writer is closed (the peer reads end-of-file).
    pub(crate) fn shutdown(&self, why: &str) {
        self.shared.shut(why.to_string());
    }

    /// Streams open right now.
    #[cfg(test)]
    pub(crate) fn stream_count(&self) -> usize {
        lock(&self.shared.streams).len()
    }
}

impl Shared {
    /// Queue a control frame for the writer. Never waits, and never lets
    /// the queue grow without end: see [`MAX_CONTROL_QUEUED`]. Not to be
    /// called with the streams locked (ending the connection takes it).
    fn control(&self, frame: Frame) {
        if self.ctrl_waiting.fetch_add(1, Ordering::Relaxed) >= MAX_CONTROL_QUEUED {
            self.shut("the peer stopped reading the relay connection".to_string());
            return;
        }
        let _ = self.ctrl.send(frame);
    }

    fn register(self: &Arc<Self>, id: u32, class: Class) -> Result<Stream, String> {
        let (tx, rx) = mpsc::unbounded_channel();
        let credit = Arc::new(Semaphore::new(self.peer_window as usize));
        let mut streams = lock(&self.streams);
        // Checked under the lock `shut` drains under: a stream registered
        // after the connection ended would wait forever.
        if let Some(why) = self.closed.borrow().clone() {
            return Err(why);
        }
        streams.insert(
            id,
            Entry {
                tx,
                credit: Arc::clone(&credit),
                allowed: self.window,
                queued: 0,
                ungranted: 0,
            },
        );
        Ok(Stream {
            rx,
            tx: StreamTx {
                id,
                shared: Arc::clone(self),
                credit,
                class,
            },
        })
    }

    /// Forget a stream. `true` when it was still known (so a `RESET` or
    /// `CLOSE` for it is news to the peer).
    fn remove(&self, id: u32) -> bool {
        let Some(entry) = lock(&self.streams).remove(&id) else {
            return false;
        };
        entry.credit.close();
        self.buffered.fetch_sub(entry.queued, Ordering::Relaxed);
        true
    }

    fn shut(&self, why: String) {
        if self.closed.borrow().is_some() {
            return;
        }
        self.closed.send_replace(Some(why));
        let entries: Vec<Entry> = lock(&self.streams).drain().map(|(_, e)| e).collect();
        for entry in entries {
            entry.credit.close();
            // Dropping `tx` ends the consumer's queue: it reads `None`.
        }
        lock(&self.pings).clear();
        self.buffered.store(0, Ordering::Relaxed);
    }

    fn deliver(&self, id: u32, event: Event) {
        if let Some(entry) = lock(&self.streams).get(&id) {
            let _ = entry.tx.send(event);
        }
    }

    /// Handle one incoming frame. An error is a protocol violation and ends
    /// the connection.
    fn dispatch(
        self: &Arc<Self>,
        frame: Frame,
        accept: &mpsc::UnboundedSender<Accepted>,
    ) -> Result<(), String> {
        let id = frame.stream;
        match frame.kind {
            // One client, one hello: a second one is a second client trying
            // to introduce itself on a connection that already has its own.
            Kind::Hello => return Err("a second hello on an established connection".into()),
            Kind::Open => {
                if self.role != Role::Relay {
                    return Err("the relay tried to open a stream".into());
                }
                if id == 0 || id <= self.last_open.swap(id, Ordering::Relaxed) {
                    return Err(format!("stream id {id} is not new"));
                }
                let refuse = |why: &str| {
                    self.control(Frame::json(
                        Kind::Reset,
                        id,
                        &Reset {
                            reason: why.to_string(),
                        },
                    ));
                };
                let open: Open = match serde_json::from_slice(&frame.payload) {
                    Ok(open) => open,
                    Err(_) => {
                        refuse(UNSUPPORTED);
                        return Ok(());
                    }
                };
                if lock(&self.streams).len() >= MAX_STREAMS {
                    refuse("too many streams are open on this connection");
                    return Ok(());
                }
                if let Ok(stream) = self.register(id, Class::of(&open)) {
                    let _ = accept.send((stream, open));
                }
            }
            Kind::Opened => {
                if self.role != Role::Client {
                    return Err("the client sent OPENED".into());
                }
                self.deliver(id, Event::Opened);
            }
            Kind::Data | Kind::DataErr => {
                let len = frame.payload.len();
                let mut over = false;
                {
                    let mut streams = lock(&self.streams);
                    // Unknown stream: a frame that crossed our RESET. Dropped.
                    if let Some(entry) = streams.get_mut(&id) {
                        if len > entry.allowed as usize {
                            return Err(format!("stream {id} was sent past its window"));
                        }
                        if self.buffered.load(Ordering::Relaxed) + len > MAX_BUFFERED {
                            over = true;
                        } else {
                            entry.allowed -= len as u32;
                            entry.queued += len;
                            self.buffered.fetch_add(len, Ordering::Relaxed);
                            let event = if frame.kind == Kind::Data {
                                Event::Data(frame.payload)
                            } else {
                                Event::DataErr(frame.payload)
                            };
                            let _ = entry.tx.send(event);
                        }
                    }
                }
                if over {
                    // The ceiling holds by ending this stream, not by
                    // leaving the connection unread.
                    self.deliver(id, Event::Reset(OVER_BUFFERED.to_string()));
                    if self.remove(id) {
                        self.control(Frame::json(
                            Kind::Reset,
                            id,
                            &Reset {
                                reason: OVER_BUFFERED.to_string(),
                            },
                        ));
                    }
                }
            }
            Kind::Eof => self.deliver(id, Event::Eof),
            Kind::Close => {
                if self.role != Role::Client {
                    return Err("the client sent CLOSE".into());
                }
                let close = serde_json::from_slice(&frame.payload).unwrap_or_default();
                self.deliver(id, Event::Close(close));
                self.remove(id);
            }
            Kind::Reset => {
                let reset: Reset = serde_json::from_slice(&frame.payload).unwrap_or_default();
                self.deliver(id, Event::Reset(reset.reason));
                self.remove(id);
            }
            Kind::Window => {
                let Ok(bytes) = <[u8; 4]>::try_from(frame.payload.as_slice()) else {
                    return Err("malformed WINDOW frame".into());
                };
                let more = u32::from_be_bytes(bytes) as usize;
                if let Some(entry) = lock(&self.streams).get(&id) {
                    if entry.credit.available_permits() + more > MAX_CREDIT {
                        return Err(format!("stream {id} was granted an absurd window"));
                    }
                    entry.credit.add_permits(more);
                }
            }
            Kind::Resize => {
                if self.role != Role::Relay {
                    return Err("the relay sent RESIZE".into());
                }
                let Ok(size) = serde_json::from_slice::<Resize>(&frame.payload) else {
                    return Err("malformed RESIZE frame".into());
                };
                self.deliver(id, Event::Resize(size));
            }
            Kind::Ping => {
                if frame.payload.len() != 8 {
                    return Err("malformed PING frame".into());
                }
                self.control(Frame::new(Kind::Pong, 0, frame.payload));
            }
            Kind::Pong => {
                if let Ok(bytes) = <[u8; 8]>::try_from(frame.payload.as_slice()) {
                    if let Some(waiter) = lock(&self.pings).remove(&u64::from_be_bytes(bytes)) {
                        let _ = waiter.send(());
                    }
                }
            }
        }
        Ok(())
    }
}

async fn write_loop<W>(
    mut writer: W,
    mut ctrl: mpsc::UnboundedReceiver<Frame>,
    mut interactive: mpsc::Receiver<Frame>,
    mut bulk: mpsc::Receiver<Frame>,
    shared: Arc<Shared>,
) where
    W: AsyncWrite + Unpin,
{
    let mut closed = shared.closed.subscribe();
    // Interactive frames sent since the last bulk one.
    let mut run = 0usize;
    loop {
        // A bulk frame's guaranteed share: tunnel streams are interactive
        // and may carry bulk traffic of their own (an upload through the
        // UI), and a copy that sends nothing for long enough is given up as
        // a dead link. Only when no control frame is waiting.
        let owed = if run >= BULK_AFTER && ctrl.is_empty() && closed.borrow().is_none() {
            bulk.try_recv().ok()
        } else {
            None
        };
        let frame = match owed {
            Some(frame) => {
                run = 0;
                frame
            }
            // `biased`: the order below IS the scheduling policy.
            None => tokio::select! {
                biased;
                _ = closed.wait_for(Option::is_some) => break,
                Some(frame) = ctrl.recv() => {
                    shared.ctrl_waiting.fetch_sub(1, Ordering::Relaxed);
                    frame
                }
                Some(frame) = interactive.recv() => {
                    run += 1;
                    frame
                }
                Some(frame) = bulk.recv() => {
                    run = 0;
                    frame
                }
                else => break,
            },
        };
        let written = async {
            writer.write_all(&frame.encode()).await?;
            writer.flush().await
        };
        if let Err(e) = written.await {
            shared.shut(format!("the relay connection closed ({e})"));
            break;
        }
    }
    let _ = writer.shutdown().await;
}

async fn read_loop<R>(mut reader: R, shared: Arc<Shared>, accept: mpsc::UnboundedSender<Accepted>)
where
    R: AsyncRead + Unpin,
{
    let mut closed = shared.closed.subscribe();
    let why = loop {
        let frame = tokio::select! {
            biased;
            _ = closed.wait_for(Option::is_some) => return,
            frame = read_frame(&mut reader, shared.frame) => frame,
        };
        match frame {
            Ok(Some(frame)) => {
                if let Err(why) = shared.dispatch(frame, &accept) {
                    break format!("relay protocol error: {why}");
                }
            }
            Ok(None) => break CLOSED.to_string(),
            Err(e) => break format!("the relay connection failed: {e}"),
        }
    };
    shared.shut(why);
}

/// The receiving half of a stream, plus a handle to its sending half.
/// Dropping it resets the stream unless it already ended.
pub(crate) struct Stream {
    rx: mpsc::UnboundedReceiver<Event>,
    tx: StreamTx,
}

impl Stream {
    /// The next event; `None` when the connection ended.
    pub(crate) async fn recv(&mut self) -> Option<Event> {
        self.rx.recv().await
    }

    pub(crate) fn tx(&self) -> StreamTx {
        self.tx.clone()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.tx.reset("the stream was dropped");
    }
}

/// The sending half of a stream. Cloneable, so the tasks that feed one
/// stream (an exec's stdout and stderr) each hold their own.
#[derive(Clone)]
pub(crate) struct StreamTx {
    id: u32,
    shared: Arc<Shared>,
    credit: Arc<Semaphore>,
    class: Class,
}

impl StreamTx {
    async fn queue(&self, frame: Frame) -> Result<(), Gone> {
        let queue = match self.class {
            Class::Interactive => &self.shared.interactive,
            Class::Bulk => &self.shared.bulk,
        };
        queue.send(frame).await.map_err(|_| Gone)
    }

    /// Send data, waiting for credit as needed. `kind` is `Data` or
    /// `DataErr`.
    pub(crate) async fn data(&self, kind: Kind, bytes: &[u8]) -> Result<(), Gone> {
        for chunk in bytes.chunks(self.shared.chunk) {
            self.credit
                .acquire_many(chunk.len() as u32)
                .await
                .map_err(|_| Gone)?
                .forget();
            self.queue(Frame::new(kind, self.id, chunk.to_vec()))
                .await?;
        }
        Ok(())
    }

    /// Largest read worth making for one data frame.
    pub(crate) fn chunk(&self) -> usize {
        self.shared.chunk
    }

    /// This end has no more data. Queued behind the stream's own data, so it
    /// cannot overtake it.
    pub(crate) async fn eof(&self) -> Result<(), Gone> {
        self.queue(Frame::new(Kind::Eof, self.id, Vec::new())).await
    }

    /// End the stream with a result (relay side). Queued behind its data.
    pub(crate) async fn close(&self, close: &Close) {
        if self.shared.remove(self.id) {
            let _ = self.queue(Frame::json(Kind::Close, self.id, close)).await;
        }
    }

    /// Tell the relay a terminal's new size (client side). A control frame:
    /// it may pass keystrokes already queued, which a resize does not care
    /// about, and it is never held up behind a copy.
    pub(crate) fn resize(&self, size: Resize) {
        if lock(&self.shared.streams).contains_key(&self.id) {
            self.shared
                .control(Frame::json(Kind::Resize, self.id, &size));
        }
    }

    pub(crate) fn opened(&self) {
        self.shared
            .control(Frame::new(Kind::Opened, self.id, Vec::new()));
    }

    /// Abort the stream. Does nothing when it already ended, so every exit
    /// path may call it.
    pub(crate) fn reset(&self, reason: &str) {
        if self.shared.remove(self.id) {
            self.shared.control(Frame::json(
                Kind::Reset,
                self.id,
                &Reset {
                    reason: reason.to_string(),
                },
            ));
        }
    }

    /// The consumer took `n` received bytes: count them toward the next
    /// `WINDOW` and send it once enough have gathered.
    pub(crate) fn grant(&self, n: usize) {
        let window = {
            let mut streams = lock(&self.shared.streams);
            let Some(entry) = streams.get_mut(&self.id) else {
                return;
            };
            let n = n.min(entry.queued);
            entry.queued -= n;
            entry.ungranted += n as u32;
            self.shared.buffered.fetch_sub(n, Ordering::Relaxed);
            if entry.ungranted < self.shared.grant_at {
                return;
            }
            entry.allowed += entry.ungranted;
            std::mem::take(&mut entry.ungranted)
        };
        self.shared.control(Frame::new(
            Kind::Window,
            self.id,
            window.to_be_bytes().to_vec(),
        ));
    }
}
