//! A login-node terminal carried by the host's relay connection, for a
//! terminal window that shows a session of the local daemon.
//!
//! Two processes are involved, and they are not the same one: the app holds
//! the relay connection (`transport.rs`'s `CONNS`), while the terminal's pty
//! (a ConPTY on Windows) belongs to the local daemon. So the session's
//! program is a small bridge, this module's [`run`], and the app serves it a
//! per-terminal endpoint ([`serve`]):
//!
//! - The app binds `127.0.0.1:0` and writes a ticket file (a 32-byte random
//!   token) into a private folder of this user's (`runtime_dir()`), named by
//!   a second random value. The session's argv carries the port and that name,
//!   never the token: argv is readable by every user of a Unix machine.
//! - The bridge reads the ticket and removes it, puts its console in raw
//!   mode, connects, and sends `HELLO` (the token and its size). The endpoint
//!   takes the first connection whose token matches, closes its listener
//!   (a second connection is refused by the OS) and removes the ticket. The
//!   ticket and the listener are gone after [`ACCEPT_WINDOW`] whatever
//!   happens.
//! - Bytes then go both ways, and the bridge sends `RESIZE` when its console
//!   changes size. When the remote shell ends, the endpoint sends `EXIT` with
//!   its status and the bridge exits with it, which ends the session. When
//!   the session ends first (its window closed), the bridge's connection
//!   drops and the endpoint drops the relay stream, which hangs the remote
//!   shell up.
//!
//! The endpoint reaches nothing a local process could not already reach: it
//! carries one terminal, to one bridge that holds the token, once.
//!
//! The local wire is a frame per message: `kind: u8`, `len: u32 BE`, then
//! `len` bytes (at most [`MAX_FRAME`]).

use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// The bridge's role argument: `<exe> --relay-terminal <port> <ticket>`.
pub const SUBCOMMAND: &str = "--relay-terminal";

/// How long an endpoint waits for its bridge: the session it was made for
/// starts its program within moments, or not at all.
pub const ACCEPT_WINDOW: Duration = Duration::from_secs(60);

/// How long a connection has to present the token.
const HELLO_WITHIN: Duration = Duration::from_secs(5);

/// Connections that may be presenting a token at once (the app's askpass
/// relay holds its unproven ones to the same cap).
pub const MAX_PENDING: usize = 8;

/// Largest frame payload either way.
pub const MAX_FRAME: usize = 64 * 1024;

/// Bridge to app, first frame: the token's 64 hex digits, `cols: u16 BE`,
/// `rows: u16 BE`.
const HELLO: u8 = 0;
/// Either way: terminal bytes.
const DATA: u8 = 1;
/// Bridge to app: `cols: u16 BE`, `rows: u16 BE`.
const RESIZE: u8 = 2;
/// App to bridge: `code: i32 BE`, the remote shell's status. The last frame.
const EXIT: u8 = 3;

/// The status the bridge exits with when the terminal could not be carried
/// at all (as ssh's own 255).
pub const FAILED: i32 = 255;

const TOKEN_HEX: usize = 64;
const TICKET_HEX: usize = 32;

/// A terminal's size in character cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    fn of(bytes: &[u8]) -> Option<Size> {
        let [c0, c1, r0, r1] = <[u8; 4]>::try_from(bytes).ok()?;
        Some(Size {
            cols: u16::from_be_bytes([c0, c1]).max(1),
            rows: u16::from_be_bytes([r0, r1]).max(1),
        })
    }

    fn bytes(self) -> [u8; 4] {
        let [c0, c1] = self.cols.to_be_bytes();
        let [r0, r1] = self.rows.to_be_bytes();
        [c0, c1, r0, r1]
    }
}

/// A future the endpoint can hold across tasks.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Typing into, and resizing, the remote terminal.
pub trait PtyInput: Send + Sync + 'static {
    /// Type `bytes`, waiting as long as the far end needs.
    fn write<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), String>>;
    fn resize(&self, size: Size);
}

impl PtyInput for crate::relay::client::PtyInput {
    fn write<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(crate::relay::client::PtyInput::write(self, bytes))
    }

    fn resize(&self, size: Size) {
        crate::relay::client::PtyInput::resize(self, size.cols, size.rows);
    }
}

/// The remote terminal an endpoint carries, in parts it can drive from
/// separate tasks.
pub struct RemotePty {
    /// What the terminal prints. Ends when the remote shell is done.
    pub output: Box<dyn AsyncRead + Unpin + Send>,
    pub input: Box<dyn PtyInput>,
    /// The remote shell's exit status, or why the terminal failed.
    pub ended: BoxFuture<'static, Result<i32, String>>,
    /// What keeps the terminal open; dropping it hangs the shell up.
    pub hold: Box<dyn Send>,
}

/// What a bridge needs to find its endpoint: put [`Ticket::args`] after the
/// executable and [`SUBCOMMAND`] in the session's argv.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub port: u16,
    pub name: String,
}

impl Ticket {
    /// `[SUBCOMMAND, port, name]`: words with nothing in them a shell or
    /// `cmd.exe` would read.
    pub fn args(&self) -> Vec<String> {
        vec![
            SUBCOMMAND.to_string(),
            self.port.to_string(),
            self.name.clone(),
        ]
    }
}

/// Where tickets are written: a folder of this user's that no other user
/// can enter (`runtime_dir()` is 0700 on Unix, under the user's own profile
/// on Windows). The bridge finds it the same way: it runs as this user, with
/// the environment the app gave its daemon.
pub fn tickets_dir() -> PathBuf {
    chimaera_core::runtime_dir().join("terminal-tickets")
}

/// Serve one terminal: returns once the endpoint listens, then waits (up to
/// [`ACCEPT_WINDOW`]) for the bridge, and once it is in, calls `open` with
/// the bridge's size and carries what it returns until either end is done.
/// An `open` that fails is shown in the terminal and ends it with
/// [`FAILED`].
pub async fn serve<F, Fut>(open: F) -> io::Result<Ticket>
where
    F: FnOnce(Size) -> Fut + Send + 'static,
    Fut: Future<Output = Result<RemotePty, String>> + Send + 'static,
{
    serve_in(&tickets_dir(), ACCEPT_WINDOW, open).await
}

/// A ticket file that is removed when this is dropped.
struct TicketFile(PathBuf);

impl Drop for TicketFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn write_ticket(path: &Path, token: &str) -> io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(token.as_bytes())
}

/// [`serve`] with its folder and waiting time given (tests; a bridge looks
/// in [`tickets_dir`]).
pub async fn serve_in<F, Fut>(dir: &Path, window: Duration, open: F) -> io::Result<Ticket>
where
    F: FnOnce(Size) -> Fut + Send + 'static,
    Fut: Future<Output = Result<RemotePty, String>> + Send + 'static,
{
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    let token = chimaera_core::generate_token();
    let name = chimaera_core::generate_token()[..TICKET_HEX].to_string();
    let path = dir.join(&name);
    // The runtime dir may be a slow disk (a roaming profile): off the reactor.
    let ticket = tokio::task::spawn_blocking({
        let (dir, token) = (dir.to_path_buf(), token.clone());
        move || {
            std::fs::create_dir_all(&dir)?;
            write_ticket(&path, &token)?;
            Ok::<_, io::Error>(TicketFile(path))
        }
    })
    .await
    .map_err(io::Error::other)??;
    tokio::spawn(async move {
        let accepted = tokio::time::timeout(window, accept(&listener, &token)).await;
        // Single use, either way: nobody else connects, and the ticket goes.
        drop(listener);
        let _ = tokio::task::spawn_blocking(move || drop(ticket)).await;
        match accepted {
            Ok(Some((sock, size))) => carry(sock, size, open).await,
            _ => tracing::info!(
                "a login-node terminal's bridge never connected; its endpoint closed"
            ),
        }
    });
    Ok(Ticket { port, name })
}

/// Take connections until one presents `token`; the others are dropped.
/// Several may be presenting at once, so one that says nothing cannot hold
/// up the bridge.
async fn accept(listener: &TcpListener, token: &str) -> Option<(TcpStream, Size)> {
    let mut pending = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((sock, _)) = accepted else { continue };
                if pending.len() >= MAX_PENDING {
                    continue;
                }
                let token = token.to_string();
                pending.spawn(async move {
                    tokio::time::timeout(HELLO_WITHIN, hello(sock, &token)).await.ok().flatten()
                });
            }
            Some(done) = pending.join_next() => {
                if let Ok(Some(found)) = done {
                    return Some(found);
                }
            }
        }
    }
}

/// Read a connection's `HELLO`; its size when the token is right.
async fn hello(mut sock: TcpStream, token: &str) -> Option<(TcpStream, Size)> {
    let (kind, payload) = read_frame(&mut sock).await.ok().flatten()?;
    if kind != HELLO || payload.len() != TOKEN_HEX + 4 {
        return None;
    }
    if !chimaera_core::tokens_equal(&payload[..TOKEN_HEX], token.as_bytes()) {
        tracing::warn!("a connection to a login-node terminal's endpoint gave a wrong token");
        return None;
    }
    let size = Size::of(&payload[TOKEN_HEX..])?;
    let _ = sock.set_nodelay(true);
    Some((sock, size))
}

/// Carry the terminal between the bridge's socket and the remote end.
async fn carry<F, Fut>(sock: TcpStream, size: Size, open: F)
where
    F: FnOnce(Size) -> Fut + Send + 'static,
    Fut: Future<Output = Result<RemotePty, String>> + Send + 'static,
{
    let (from_bridge, mut to_bridge) = sock.into_split();
    let pty = match open(size).await {
        Ok(pty) => pty,
        Err(why) => {
            let shown = format!("\r\nchimaera: {}\r\n", why.trim().replace('\n', "\r\n"));
            let _ = write_frame(&mut to_bridge, DATA, shown.as_bytes()).await;
            let _ = write_frame(&mut to_bridge, EXIT, &FAILED.to_be_bytes()).await;
            return;
        }
    };
    let RemotePty {
        mut output,
        input,
        ended,
        hold,
    } = pty;
    // The bridge's frames are read, and typed, by tasks of their own:
    // typing may wait for the far end's credit, and that must never stop
    // this task from reading the output (a shell blocked on its output
    // stops reading its input, and would wait on us forever).
    let mut reader = tokio::spawn(read_bridge(from_bridge, input));
    let mut buf = vec![0u8; 16 * 1024];
    let bridge_gone = loop {
        tokio::select! {
            read = output.read(&mut buf) => match read {
                Ok(0) | Err(_) => break false,
                Ok(n) => {
                    if write_frame(&mut to_bridge, DATA, &buf[..n]).await.is_err() {
                        break true;
                    }
                }
            },
            _ = &mut reader => break true,
        }
    };
    if bridge_gone {
        // The session ended (its window closed): dropping `hold` hangs the
        // remote shell up.
        reader.abort();
        drop(hold);
        return;
    }
    let code = match ended.await {
        Ok(code) => code,
        Err(why) => {
            let shown = format!("\r\nchimaera: {}\r\n", why.trim().replace('\n', "\r\n"));
            let _ = write_frame(&mut to_bridge, DATA, shown.as_bytes()).await;
            FAILED
        }
    };
    let _ = write_frame(&mut to_bridge, EXIT, &code.to_be_bytes()).await;
    let _ = to_bridge.shutdown().await;
    reader.abort();
    drop(hold);
}

/// The bridge's frames: `DATA` typed (by a task of its own, see
/// [`carry`]), `RESIZE` passed on. Returns when the bridge closes its
/// connection or breaks the protocol.
async fn read_bridge(mut from: tokio::net::tcp::OwnedReadHalf, input: Box<dyn PtyInput>) {
    let input: std::sync::Arc<dyn PtyInput> = std::sync::Arc::from(input);
    let (queue, mut queued) = mpsc::channel::<Vec<u8>>(16);
    let typist = tokio::spawn({
        let input = std::sync::Arc::clone(&input);
        async move {
            while let Some(bytes) = queued.recv().await {
                if input.write(&bytes).await.is_err() {
                    // The stream is gone; the output side notices and says
                    // why. Keep taking what the bridge sends meanwhile.
                    while queued.recv().await.is_some() {}
                    return;
                }
            }
        }
    });
    while let Ok(Some((kind, payload))) = read_frame(&mut from).await {
        match kind {
            DATA => {
                if queue.send(payload).await.is_err() {
                    break;
                }
            }
            RESIZE => {
                if let Some(size) = Size::of(&payload) {
                    input.resize(size);
                }
            }
            _ => break,
        }
    }
    typist.abort();
}

async fn write_frame<W: AsyncWrite + Unpin>(
    to: &mut W,
    kind: u8,
    payload: &[u8],
) -> io::Result<()> {
    for chunk in payload
        .chunks(MAX_FRAME)
        .chain(payload.is_empty().then_some(&[][..]))
    {
        let mut frame = Vec::with_capacity(5 + chunk.len());
        frame.push(kind);
        frame.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        frame.extend_from_slice(chunk);
        to.write_all(&frame).await?;
    }
    Ok(())
}

async fn read_frame<R: AsyncRead + Unpin>(from: &mut R) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; 5];
    match from.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut payload = vec![0u8; len];
    from.read_exact(&mut payload).await?;
    Ok(Some((header[0], payload)))
}

// --- The bridge -------------------------------------------------------------------

/// What the console gives the bridge.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Input {
    Data(Vec<u8>),
    Resize(Size),
}

/// The bridge, `<exe> --relay-terminal <port> <ticket>`: `args` are the
/// words after [`SUBCOMMAND`]. Returns the status to exit with, the remote
/// shell's own when it ended. Starts no runtime, no daemon and no window;
/// threads block on the console and the socket.
pub fn run(args: impl IntoIterator<Item = std::ffi::OsString>) -> i32 {
    let mut console = match console::Console::open() {
        Ok(console) => console,
        // With no console there is nowhere to say so either.
        Err(_) => return FAILED,
    };
    match bridge(args, &mut console) {
        Ok(code) => code,
        Err(why) => {
            let _ = console.write(format!("\r\nchimaera: {why}\r\n").as_bytes());
            FAILED
        }
    }
}

fn bridge(
    args: impl IntoIterator<Item = std::ffi::OsString>,
    console: &mut console::Console,
) -> Result<i32, String> {
    let mut args = args.into_iter().map(|a| a.to_string_lossy().into_owned());
    let port: u16 = args
        .next()
        .and_then(|p| p.parse().ok())
        .ok_or("the terminal bridge was started without its endpoint")?;
    let name = args
        .next()
        .ok_or("the terminal bridge was started without its ticket")?;
    let token = take_ticket(&tickets_dir(), &name)?;
    let sock = std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, port)),
        Duration::from_secs(5),
    )
    .map_err(|e| format!("could not reach the app for this terminal: {e}"))?;
    let (events, received) = std::sync::mpsc::sync_channel(16);
    console.start_input(events);
    let size = console.size();
    pump(sock, &token, size, received, &mut |bytes| {
        console.write(bytes)
    })
}

/// Read the ticket `name` in `dir` and remove it: it is good once.
pub(crate) fn take_ticket(dir: &Path, name: &str) -> Result<String, String> {
    if name.len() != TICKET_HEX || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{name:?} is not a terminal ticket"));
    }
    let path = dir.join(name);
    let token = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "this terminal's ticket {} could not be read ({e}); the app waits {} s for a \
             terminal to start",
            path.display(),
            ACCEPT_WINDOW.as_secs()
        )
    })?;
    let _ = std::fs::remove_file(&path);
    let token = token.trim().to_string();
    if token.len() != TOKEN_HEX || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("this terminal's ticket is damaged".to_string());
    }
    Ok(token)
}

/// The bridge's side of the local wire: `HELLO`, then the console's input
/// out (on a thread of its own) and the terminal's bytes in, until `EXIT`.
pub(crate) fn pump(
    sock: std::net::TcpStream,
    token: &str,
    size: Size,
    events: std::sync::mpsc::Receiver<Input>,
    show: &mut dyn FnMut(&[u8]) -> io::Result<()>,
) -> Result<i32, String> {
    let lost = |e: io::Error| format!("the connection to the app for this terminal failed: {e}");
    let _ = sock.set_nodelay(true);
    let mut to_app = sock.try_clone().map_err(lost)?;
    let mut hello = token.as_bytes().to_vec();
    hello.extend_from_slice(&size.bytes());
    write_frame_sync(&mut to_app, HELLO, &hello).map_err(lost)?;
    std::thread::spawn(move || {
        let mut last = size;
        for event in events {
            let sent = match event {
                Input::Data(bytes) => write_frame_sync(&mut to_app, DATA, &bytes),
                Input::Resize(size) if size != last => {
                    last = size;
                    write_frame_sync(&mut to_app, RESIZE, &size.bytes())
                }
                Input::Resize(_) => Ok(()),
            };
            if sent.is_err() {
                break;
            }
        }
    });
    let mut from_app = sock;
    loop {
        match read_frame_sync(&mut from_app).map_err(lost)? {
            Some((DATA, bytes)) => {
                show(&bytes).map_err(|e| format!("could not write to the terminal: {e}"))?
            }
            Some((EXIT, code)) => {
                return <[u8; 4]>::try_from(code.as_slice())
                    .map(i32::from_be_bytes)
                    .map_err(|_| "the app ended the terminal with a malformed status".to_string())
            }
            Some(_) => {
                return Err("the app sent this terminal something it does not know".to_string())
            }
            None => return Err("the app closed this terminal's connection".to_string()),
        }
    }
}

fn write_frame_sync(to: &mut impl std::io::Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    for chunk in payload
        .chunks(MAX_FRAME)
        .chain(payload.is_empty().then_some(&[][..]))
    {
        let mut frame = Vec::with_capacity(5 + chunk.len());
        frame.push(kind);
        frame.extend_from_slice(&(chunk.len() as u32).to_be_bytes());
        frame.extend_from_slice(chunk);
        to.write_all(&frame)?;
    }
    Ok(())
}

fn read_frame_sync(from: &mut impl std::io::Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut header = [0u8; 5];
    match from.read_exact(&mut header) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
    if len > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame too large",
        ));
    }
    let mut payload = vec![0u8; len];
    from.read_exact(&mut payload)?;
    Ok(Some((header[0], payload)))
}

// --- The console ------------------------------------------------------------------

#[cfg(unix)]
mod console {
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};
    use std::sync::atomic::{AtomicI32, Ordering};
    use std::sync::mpsc::SyncSender;

    use nix::libc;
    use nix::sys::signal::{sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};
    use nix::sys::termios::{cfmakeraw, tcgetattr, tcsetattr, SetArg, Termios};

    use super::{Input, Size};

    /// The pipe the SIGWINCH handler writes a byte into.
    static WINCH: AtomicI32 = AtomicI32::new(-1);

    extern "C" fn on_winch(_: libc::c_int) {
        let fd = WINCH.load(Ordering::Relaxed);
        if fd >= 0 {
            // SAFETY: write(2) is async-signal-safe; a full pipe (O_NONBLOCK)
            // already holds a wakeup.
            unsafe {
                libc::write(fd, [1u8].as_ptr().cast(), 1);
            }
        }
    }

    /// The session's terminal in raw mode: every byte goes through as typed
    /// (the remote pty does the line editing and the echo). Put back as it
    /// was when dropped.
    pub(crate) struct Console {
        saved: Termios,
    }

    impl Console {
        pub(crate) fn open() -> Result<Console, String> {
            let stdin = io::stdin();
            let saved = tcgetattr(&stdin).map_err(|e| format!("not on a terminal: {e}"))?;
            let mut raw = saved.clone();
            cfmakeraw(&mut raw);
            tcsetattr(&stdin, SetArg::TCSANOW, &raw).map_err(|e| format!("raw mode: {e}"))?;
            Ok(Console { saved })
        }

        pub(crate) fn size(&self) -> Size {
            terminal_size()
        }

        /// Typed bytes, and a size each time the terminal changes, until the
        /// process exits (the threads block in reads it never wakes).
        pub(crate) fn start_input(&self, events: SyncSender<Input>) {
            if let Ok((read, write)) = nix::unistd::pipe() {
                let flags = nix::fcntl::fcntl(&write, nix::fcntl::FcntlArg::F_GETFL)
                    .map(nix::fcntl::OFlag::from_bits_truncate)
                    .unwrap_or(nix::fcntl::OFlag::empty());
                let _ = nix::fcntl::fcntl(
                    &write,
                    nix::fcntl::FcntlArg::F_SETFL(flags | nix::fcntl::OFlag::O_NONBLOCK),
                );
                WINCH.store(write.into_raw_fd(), Ordering::Relaxed);
                let action = SigAction::new(
                    SigHandler::Handler(on_winch),
                    SaFlags::SA_RESTART,
                    SigSet::empty(),
                );
                // SAFETY: the handler only calls write(2).
                if unsafe { sigaction(Signal::SIGWINCH, &action) }.is_ok() {
                    let events = events.clone();
                    std::thread::spawn(move || {
                        // SAFETY: the read end is ours alone from here on.
                        let mut wakeups = unsafe { std::fs::File::from_raw_fd(read.into_raw_fd()) };
                        let mut buf = [0u8; 64];
                        while matches!(wakeups.read(&mut buf), Ok(n) if n > 0) {
                            if events.send(Input::Resize(terminal_size())).is_err() {
                                return;
                            }
                        }
                    });
                }
            }
            std::thread::spawn(move || {
                let mut stdin = io::stdin().lock();
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    match stdin.read(&mut buf) {
                        Ok(0) => return,
                        Ok(n) => {
                            if events.send(Input::Data(buf[..n].to_vec())).is_err() {
                                return;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                        Err(_) => return,
                    }
                }
            });
        }

        pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            let mut out = io::stdout().lock();
            out.write_all(bytes)?;
            out.flush()
        }
    }

    impl Drop for Console {
        fn drop(&mut self) {
            let _ = tcsetattr(io::stdin(), SetArg::TCSANOW, &self.saved);
        }
    }

    fn terminal_size() -> Size {
        // SAFETY: TIOCGWINSZ writes one `winsize` into `ws`.
        let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
        let ok =
            unsafe { libc::ioctl(io::stdout().as_raw_fd(), libc::TIOCGWINSZ as _, &mut ws) } == 0;
        if ok && ws.ws_col > 0 && ws.ws_row > 0 {
            Size {
                cols: ws.ws_col,
                rows: ws.ws_row,
            }
        } else {
            Size { cols: 80, rows: 24 }
        }
    }
}

#[cfg(windows)]
mod console {
    use std::io;
    use std::sync::mpsc::SyncSender;

    use windows_sys::Win32::Foundation::{
        GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, WriteFile, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetConsoleMode, GetConsoleOutputCP, GetConsoleScreenBufferInfo,
        GetStdHandle, ReadConsoleInputW, SetConsoleMode, SetConsoleOutputCP, ATTACH_PARENT_PROCESS,
        CONSOLE_SCREEN_BUFFER_INFO, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WINDOW_INPUT,
        ENABLE_WRAP_AT_EOL_OUTPUT, INPUT_RECORD, KEY_EVENT, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        WINDOW_BUFFER_SIZE_EVENT,
    };

    use super::{Input, Size};

    /// The Alt key, whose key-up carries a character typed as an Alt+numpad
    /// code: how the console hands over characters outside the BMP, one
    /// UTF-16 unit per sequence.
    const VK_MENU: u16 = 0x12;
    const CP_UTF8: u32 = 65001;

    /// A console handle as a number, so a thread can take it.
    #[derive(Clone, Copy)]
    struct Handle(usize);

    impl Handle {
        fn raw(self) -> HANDLE {
            self.0 as HANDLE
        }
    }

    fn mode(handle: HANDLE) -> Option<u32> {
        let mut mode = 0;
        // SAFETY: a console call on a handle we hold; writes one u32.
        (unsafe { GetConsoleMode(handle, &mut mode) } != 0).then_some(mode)
    }

    fn open_device(name: &str) -> HANDLE {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: a NUL-terminated name; no security attributes or template.
        unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        }
    }

    /// The session's console (its ConPTY) in VT mode both ways: typed keys
    /// arrive as the bytes the terminal sent, output is passed to the
    /// console's VT engine as is. Put back as it was when dropped.
    pub(crate) struct Console {
        input: Handle,
        output: Handle,
        in_mode: u32,
        out_mode: u32,
        out_cp: u32,
    }

    impl Console {
        pub(crate) fn open() -> Result<Console, String> {
            // SAFETY: plain console calls; every handle is checked by
            // `mode` before it is used.
            unsafe {
                let mut input = GetStdHandle(STD_INPUT_HANDLE);
                let mut output = GetStdHandle(STD_OUTPUT_HANDLE);
                if mode(input).is_none() || mode(output).is_none() {
                    // The app's release build is a GUI-subsystem exe, which
                    // starts with no console. Its parent, `cmd.exe`, is on
                    // the session's pseudoconsole: attach to that one.
                    AttachConsole(ATTACH_PARENT_PROCESS);
                    input = open_device("CONIN$");
                    output = open_device("CONOUT$");
                }
                if input == INVALID_HANDLE_VALUE || output == INVALID_HANDLE_VALUE {
                    return Err("no console".to_string());
                }
                let in_mode = mode(input).ok_or("no console input")?;
                let out_mode = mode(output).ok_or("no console output")?;
                let out_cp = GetConsoleOutputCP();
                SetConsoleOutputCP(CP_UTF8);
                // No line input, no echo, no Ctrl+C handling here: the
                // remote pty does all of that.
                SetConsoleMode(input, ENABLE_VIRTUAL_TERMINAL_INPUT | ENABLE_WINDOW_INPUT);
                SetConsoleMode(
                    output,
                    ENABLE_PROCESSED_OUTPUT
                        | ENABLE_WRAP_AT_EOL_OUTPUT
                        | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                        | DISABLE_NEWLINE_AUTO_RETURN,
                );
                Ok(Console {
                    input: Handle(input as usize),
                    output: Handle(output as usize),
                    in_mode,
                    out_mode,
                    out_cp,
                })
            }
        }

        pub(crate) fn size(&self) -> Size {
            size_of(self.output)
        }

        /// Typed bytes, and a size each time the console changes, until the
        /// process exits (the thread blocks in a read it never wakes).
        pub(crate) fn start_input(&self, events: SyncSender<Input>) {
            let (input, output) = (self.input, self.output);
            std::thread::spawn(move || read_input(input, output, events));
        }

        pub(crate) fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
            while !bytes.is_empty() {
                let mut wrote = 0u32;
                let len = bytes.len().min(u32::MAX as usize) as u32;
                // SAFETY: writes from a live slice to our console handle.
                let ok = unsafe {
                    WriteFile(
                        self.output.raw(),
                        bytes.as_ptr(),
                        len,
                        &mut wrote,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    return Err(io::Error::last_os_error());
                }
                bytes = &bytes[wrote as usize..];
            }
            Ok(())
        }
    }

    impl Drop for Console {
        fn drop(&mut self) {
            // SAFETY: restoring what `open` read, on the same handles.
            unsafe {
                SetConsoleMode(self.input.raw(), self.in_mode);
                SetConsoleMode(self.output.raw(), self.out_mode);
                SetConsoleOutputCP(self.out_cp);
            }
        }
    }

    fn size_of(output: Handle) -> Size {
        // SAFETY: fills one CONSOLE_SCREEN_BUFFER_INFO.
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
        if unsafe { GetConsoleScreenBufferInfo(output.raw(), &mut info) } == 0 {
            return Size { cols: 80, rows: 24 };
        }
        let cols = (info.srWindow.Right - info.srWindow.Left + 1).max(1) as u16;
        let rows = (info.srWindow.Bottom - info.srWindow.Top + 1).max(1) as u16;
        Size { cols, rows }
    }

    fn read_input(input: Handle, output: Handle, events: SyncSender<Input>) {
        let mut records: Vec<INPUT_RECORD> = vec![unsafe { std::mem::zeroed() }; 128];
        let mut units = super::Utf16::default();
        loop {
            let mut got = 0u32;
            // SAFETY: fills at most `records.len()` records.
            let ok = unsafe {
                ReadConsoleInputW(
                    input.raw(),
                    records.as_mut_ptr(),
                    records.len() as u32,
                    &mut got,
                )
            };
            if ok == 0 {
                return;
            }
            for record in &records[..got as usize] {
                match u32::from(record.EventType) {
                    KEY_EVENT => {
                        // SAFETY: the union member the event type names.
                        let key = unsafe { record.Event.KeyEvent };
                        let ch = unsafe { key.uChar.UnicodeChar };
                        let typed = if key.bKeyDown != 0 {
                            ch != 0
                        } else {
                            ch != 0 && key.wVirtualKeyCode == VK_MENU
                        };
                        if typed {
                            for _ in 0..key.wRepeatCount.max(1) {
                                units.push(ch);
                            }
                        }
                    }
                    WINDOW_BUFFER_SIZE_EVENT => {
                        let typed = units.take();
                        if !typed.is_empty() && events.send(Input::Data(typed)).is_err() {
                            return;
                        }
                        if events.send(Input::Resize(size_of(output))).is_err() {
                            return;
                        }
                    }
                    _ => {}
                }
            }
            let typed = units.take();
            if !typed.is_empty() && events.send(Input::Data(typed)).is_err() {
                return;
            }
        }
    }
}

/// UTF-16 units gathered into UTF-8, a surrogate pair split across reads
/// kept until its second half comes.
#[derive(Default)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Utf16 {
    units: Vec<u16>,
}

#[cfg_attr(not(windows), allow(dead_code))]
impl Utf16 {
    pub(crate) fn push(&mut self, unit: u16) {
        self.units.push(unit);
    }

    /// What has been gathered, as UTF-8; a trailing high surrogate stays.
    pub(crate) fn take(&mut self) -> Vec<u8> {
        let keep = matches!(self.units.last(), Some(0xD800..=0xDBFF));
        let tail = if keep { self.units.pop() } else { None };
        let text: String = char::decode_utf16(self.units.drain(..))
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        self.units.extend(tail);
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    /// A remote terminal held by the test: what it is sent, and its output
    /// and ending to drive.
    struct Fake {
        typed: mpsc::UnboundedReceiver<Vec<u8>>,
        sizes: mpsc::UnboundedReceiver<Size>,
        output: tokio::io::DuplexStream,
        end: tokio::sync::oneshot::Sender<Result<i32, String>>,
        hung_up: tokio::sync::oneshot::Receiver<()>,
    }

    struct FakeInput {
        typed: mpsc::UnboundedSender<Vec<u8>>,
        sizes: mpsc::UnboundedSender<Size>,
        /// Typing never completes: a far end that gives no credit.
        stalled: bool,
    }

    impl PtyInput for FakeInput {
        fn write<'a>(&'a self, bytes: &'a [u8]) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                if self.stalled {
                    std::future::pending::<()>().await;
                }
                let _ = self.typed.send(bytes.to_vec());
                Ok(())
            })
        }

        fn resize(&self, size: Size) {
            let _ = self.sizes.send(size);
        }
    }

    struct Hold(Option<tokio::sync::oneshot::Sender<()>>);

    impl Drop for Hold {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(());
            }
        }
    }

    fn fake(stalled: bool) -> (RemotePty, Fake) {
        let (typed_tx, typed) = mpsc::unbounded_channel();
        let (sizes_tx, sizes) = mpsc::unbounded_channel();
        let (output, theirs) = tokio::io::duplex(64 * 1024);
        let (end, ended) = tokio::sync::oneshot::channel();
        let (hang, hung_up) = tokio::sync::oneshot::channel();
        let pty = RemotePty {
            output: Box::new(theirs),
            input: Box::new(FakeInput {
                typed: typed_tx,
                sizes: sizes_tx,
                stalled,
            }),
            ended: Box::pin(async move { ended.await.unwrap_or(Err("dropped".into())) }),
            hold: Box::new(Hold(Some(hang))),
        };
        (
            pty,
            Fake {
                typed,
                sizes,
                output,
                end,
                hung_up,
            },
        )
    }

    /// An endpoint whose `open` hands over `pty` and reports the size it
    /// was asked for.
    async fn endpoint(
        dir: &Path,
        window: Duration,
        pty: Result<RemotePty, String>,
    ) -> (Ticket, tokio::sync::oneshot::Receiver<Size>) {
        let (asked, size) = tokio::sync::oneshot::channel();
        let ticket = serve_in(dir, window, move |size| {
            let _ = asked.send(size);
            async move { pty }
        })
        .await
        .unwrap();
        (ticket, size)
    }

    /// What a bridge's console showed, as it arrives.
    type Shown = Arc<Mutex<Vec<u8>>>;

    /// Run the bridge's side on a thread, as the bridge process does.
    fn bridge(
        port: u16,
        token: String,
        size: Size,
    ) -> (
        std::sync::mpsc::SyncSender<Input>,
        Shown,
        tokio::task::JoinHandle<Result<i32, String>>,
    ) {
        let (events, received) = std::sync::mpsc::sync_channel(16);
        let shown: Shown = Arc::default();
        let run = tokio::task::spawn_blocking({
            let shown = Arc::clone(&shown);
            move || {
                let sock = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
                pump(sock, &token, size, received, &mut |bytes| {
                    shown.lock().unwrap().extend_from_slice(bytes);
                    Ok(())
                })
            }
        });
        (events, shown, run)
    }

    async fn until(what: &str, done: impl Fn() -> bool) {
        let started = std::time::Instant::now();
        while !done() {
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "no {what} in 10 s"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    const SIZE: Size = Size { cols: 91, rows: 27 };

    #[tokio::test]
    async fn a_bridge_carries_a_terminal_both_ways_and_exits_with_the_shell() {
        let dir = chimaera_core::test_support::temp_path("chimaera-bridge-carry");
        let (pty, mut far) = fake(false);
        let (ticket, asked) = endpoint(&dir, Duration::from_secs(30), Ok(pty)).await;
        // The ticket is good once, and its words are safe on any command
        // line.
        let token = take_ticket(&dir, &ticket.name).unwrap();
        assert!(!dir.join(&ticket.name).exists());
        assert!(take_ticket(&dir, &ticket.name).is_err());
        assert!(ticket
            .args()
            .iter()
            .all(|a| a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')));

        let (events, shown, run) = bridge(ticket.port, token, SIZE);
        assert_eq!(
            asked.await.unwrap(),
            SIZE,
            "the terminal opens at the console's size"
        );

        events.send(Input::Data(b"ls -l\r".to_vec())).unwrap();
        assert_eq!(far.typed.recv().await.unwrap(), b"ls -l\r");
        // A size the far end already has is not sent again.
        events.send(Input::Resize(SIZE)).unwrap();
        events
            .send(Input::Resize(Size {
                cols: 120,
                rows: 40,
            }))
            .unwrap();
        assert_eq!(
            far.sizes.recv().await.unwrap(),
            Size {
                cols: 120,
                rows: 40
            }
        );
        assert!(far.sizes.try_recv().is_err());

        far.output.write_all(b"total 0\r\n$ ").await.unwrap();
        until("output", || {
            shown.lock().unwrap().ends_with(b"total 0\r\n$ ")
        })
        .await;
        drop(far.output);
        far.end.send(Ok(3)).unwrap();
        assert_eq!(run.await.unwrap(), Ok(3));
        // Once done, the remote end is let go.
        far.hung_up.await.unwrap();
    }

    #[tokio::test]
    async fn the_terminal_is_hung_up_when_its_bridge_goes() {
        let dir = chimaera_core::test_support::temp_path("chimaera-bridge-gone");
        let (pty, far) = fake(false);
        let (ticket, asked) = endpoint(&dir, Duration::from_secs(30), Ok(pty)).await;
        let token = take_ticket(&dir, &ticket.name).unwrap();
        // The session's program ends (its window was closed): its socket
        // closes with the shell still running.
        let mut sock = std::net::TcpStream::connect(("127.0.0.1", ticket.port)).unwrap();
        let mut hello = token.into_bytes();
        hello.extend_from_slice(&SIZE.bytes());
        write_frame_sync(&mut sock, HELLO, &hello).unwrap();
        asked.await.unwrap();
        drop(sock);
        tokio::time::timeout(Duration::from_secs(10), far.hung_up)
            .await
            .expect("the remote terminal was kept after its bridge went")
            .unwrap();
    }

    #[tokio::test]
    async fn only_the_token_gets_in_and_only_once() {
        let dir = chimaera_core::test_support::temp_path("chimaera-bridge-token");
        let (pty, mut far) = fake(false);
        let (ticket, _asked) = endpoint(&dir, Duration::from_secs(30), Ok(pty)).await;
        let token = take_ticket(&dir, &ticket.name).unwrap();

        // One that connects and says nothing, and one with the wrong token,
        // do not keep the bridge out.
        let _silent = std::net::TcpStream::connect(("127.0.0.1", ticket.port)).unwrap();
        let mut wrong = std::net::TcpStream::connect(("127.0.0.1", ticket.port)).unwrap();
        let mut hello = "0".repeat(TOKEN_HEX).into_bytes();
        hello.extend_from_slice(&SIZE.bytes());
        write_frame_sync(&mut wrong, HELLO, &hello).unwrap();
        // The wrong one is dropped without a word.
        let mut buf = [0u8; 1];
        use std::io::Read;
        wrong
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        assert!(matches!(wrong.read(&mut buf), Ok(0) | Err(_)));

        let (events, _shown, _run) = bridge(ticket.port, token.clone(), SIZE);
        events.send(Input::Data(b"x".to_vec())).unwrap();
        assert_eq!(far.typed.recv().await.unwrap(), b"x");
        // The listener is gone now: a second bridge, token and all, finds
        // nobody.
        let again = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, ticket.port)),
            Duration::from_secs(5),
        );
        assert!(again.is_err(), "the endpoint took a second connection");
    }

    #[tokio::test]
    async fn an_endpoint_nobody_comes_to_closes_and_removes_its_ticket() {
        let dir = chimaera_core::test_support::temp_path("chimaera-bridge-window");
        let (pty, _far) = fake(false);
        let (ticket, _asked) = endpoint(&dir, Duration::from_millis(200), Ok(pty)).await;
        assert!(dir.join(&ticket.name).exists());
        until("the ticket's removal", || !dir.join(&ticket.name).exists()).await;
        let late = std::net::TcpStream::connect_timeout(
            &std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, ticket.port)),
            Duration::from_secs(5),
        );
        assert!(late.is_err(), "the endpoint still listens after its window");
    }

    #[tokio::test]
    async fn a_terminal_that_cannot_be_opened_says_why_and_fails() {
        let dir = chimaera_core::test_support::temp_path("chimaera-bridge-refused");
        let (ticket, _asked) = endpoint(
            &dir,
            Duration::from_secs(30),
            Err("could not reach cluster: the sign-in was cancelled".to_string()),
        )
        .await;
        let token = take_ticket(&dir, &ticket.name).unwrap();
        let (_events, shown, run) = bridge(ticket.port, token, SIZE);
        assert_eq!(run.await.unwrap(), Ok(FAILED));
        let shown = String::from_utf8(shown.lock().unwrap().clone()).unwrap();
        assert!(
            shown.contains("chimaera: could not reach cluster"),
            "{shown}"
        );
    }

    #[tokio::test]
    async fn output_keeps_flowing_while_typing_waits_on_the_far_end() {
        // The far end gives no credit for typing (a shell blocked on its
        // output stops reading its input). Its output must still arrive,
        // all of it, or the two would wait on each other forever.
        let dir = chimaera_core::test_support::temp_path("chimaera-bridge-stall");
        let (pty, mut far) = fake(true);
        let (ticket, _asked) = endpoint(&dir, Duration::from_secs(30), Ok(pty)).await;
        let token = take_ticket(&dir, &ticket.name).unwrap();
        let (events, shown, run) = bridge(ticket.port, token, SIZE);
        for _ in 0..20 {
            events.send(Input::Data(vec![b'y'; 4096])).unwrap();
        }
        let body: Vec<u8> = (0..4 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
        let writer = tokio::spawn({
            let body = body.clone();
            async move {
                far.output.write_all(&body).await.unwrap();
                far.output
            }
        });
        until("all of the output", || {
            shown.lock().unwrap().len() >= body.len()
        })
        .await;
        assert_eq!(*shown.lock().unwrap(), body);
        drop(writer.await.unwrap());
        far.end.send(Ok(0)).unwrap();
        assert_eq!(run.await.unwrap(), Ok(0));
    }

    #[test]
    fn a_ticket_name_is_a_name_and_nothing_else() {
        let dir = chimaera_core::test_support::temp_path("chimaera-bridge-names");
        for bad in [
            "../../etc/passwd",
            "",
            "zz",
            &"g".repeat(TICKET_HEX),
            &"a".repeat(TICKET_HEX + 1),
        ] {
            let err = take_ticket(&dir, bad).unwrap_err();
            assert!(err.contains("not a terminal ticket"), "{bad}: {err}");
        }
    }

    #[test]
    fn utf16_units_become_utf8_and_a_split_pair_waits_for_its_half() {
        let mut units = Utf16::default();
        for unit in "é a".encode_utf16() {
            units.push(unit);
        }
        assert_eq!(units.take(), "é a".as_bytes());
        // An emoji arrives as two units, possibly in two reads.
        let pair: Vec<u16> = "😀".encode_utf16().collect();
        units.push(pair[0]);
        assert!(units.take().is_empty());
        units.push(pair[1]);
        assert_eq!(units.take(), "😀".as_bytes());
        // A lone low half is not swallowed silently.
        units.push(0xDC00);
        assert_eq!(units.take(), "\u{FFFD}".as_bytes());
    }
}
