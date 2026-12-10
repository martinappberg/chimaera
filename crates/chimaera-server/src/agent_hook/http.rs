//! The one request `agent-hook` makes: a blocking HTTP/1.1 `POST` to the
//! daemon on loopback. Plain HTTP over a socket: loopback needs no client
//! library, and no proxy setting can reroute it.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// The most of an answer read back. A SessionStart answer is a few
/// kilobytes of context; one past this is not printed at all, since a cut
/// one would be broken JSON.
const MAX_ANSWER: usize = 1024 * 1024;

/// One `POST` to the daemon on loopback, `Connection: close`, the whole
/// exchange inside `budget` (the connect inside `connect_within` too): the
/// answer's status and body, or `None` on any failure.
pub(super) fn post(
    port: u16,
    path: &str,
    authorization: &str,
    body: &[u8],
    connect_within: Duration,
    budget: Duration,
) -> Option<(u16, Vec<u8>)> {
    let deadline = Instant::now() + budget;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = connect(address, connect_within.min(left()?)).ok()?;
    stream.set_nodelay(true).ok();
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: {authorization}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.set_write_timeout(Some(left()?)).ok()?;
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(body).ok()?;
    let mut answer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        stream.set_read_timeout(Some(left()?)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                answer.extend_from_slice(&chunk[..n]);
                if answer.len() > MAX_ANSWER + 16 * 1024 {
                    return None;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    parse_answer(&answer)
}

/// Connect to the daemon's loopback port. Unix: a refused connection fails
/// at once.
#[cfg(not(windows))]
fn connect(address: SocketAddr, within: Duration) -> std::io::Result<TcpStream> {
    TcpStream::connect_timeout(&address, within)
}

/// Windows answers a connection to a port nobody listens on by retrying the
/// SYN for about 2 s, so a stopped daemon would cost every repaint the whole
/// budget: the socket is told to make no SYN retransmissions first
/// (`SIO_TCP_INITIAL_RTO`, Windows 10 1703 and later; on an older one the
/// call fails and the connect keeps the slow refusal, still bounded).
#[cfg(windows)]
fn connect(address: SocketAddr, within: Duration) -> std::io::Result<TcpStream> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        WSAIoctl, SIO_TCP_INITIAL_RTO, TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS,
        TCP_INITIAL_RTO_PARAMETERS,
    };

    let socket = socket2::Socket::new(
        socket2::Domain::IPV4,
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    let params = TCP_INITIAL_RTO_PARAMETERS {
        // TCP_INITIAL_RTO_UNSPECIFIED_RTT: keep the system's.
        Rtt: u16::MAX,
        // The header's `(UCHAR)-2`; windows-sys widens the constant to u16.
        MaxSynRetransmissions: TCP_INITIAL_RTO_NO_SYN_RETRANSMISSIONS as u8,
    };
    let mut returned = 0u32;
    // SAFETY: a live socket handle, an input buffer of exactly the struct the
    // control code takes, no output buffer, and a synchronous call (no
    // OVERLAPPED, no completion routine).
    unsafe {
        WSAIoctl(
            socket.as_raw_socket() as usize,
            SIO_TCP_INITIAL_RTO,
            (&params as *const TCP_INITIAL_RTO_PARAMETERS).cast(),
            std::mem::size_of::<TCP_INITIAL_RTO_PARAMETERS>() as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
            None,
        );
    }
    socket.connect_timeout(&address.into(), within)?;
    Ok(socket.into())
}

/// An HTTP/1.1 answer's status and body (`Content-Length`, chunked, or to
/// the connection's end).
fn parse_answer(answer: &[u8]) -> Option<(u16, Vec<u8>)> {
    let end = answer.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&answer[..end]).ok()?;
    let rest = &answer[end + 4..];
    let mut lines = head.split("\r\n");
    let status = lines
        .next()?
        .strip_prefix("HTTP/1.")?
        .split(' ')
        .nth(1)?
        .parse::<u16>()
        .ok()?;
    let (mut length, mut chunked) = (None, false);
    for line in lines {
        let (name, value) = line.split_once(':')?;
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.parse::<usize>().ok()?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.eq_ignore_ascii_case("chunked");
        }
    }
    let body = if chunked {
        dechunk(rest)?
    } else if let Some(length) = length {
        rest.get(..length)?.to_vec()
    } else {
        rest.to_vec()
    };
    (body.len() <= MAX_ANSWER).then_some((status, body))
}

/// A chunked body's bytes; `None` when it is cut short.
fn dechunk(mut rest: &[u8]) -> Option<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        let line_end = rest.windows(2).position(|w| w == b"\r\n")?;
        let size_text = std::str::from_utf8(&rest[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some(body);
        }
        body.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_parse_by_length_chunks_or_close() {
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}extra"),
            Some((200, b"{}".to_vec()))
        );
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\n{\"a\r\n4;x=y\r\n\":1}\r\n0\r\n\r\n"),
            Some((200, br#"{"a":1}"#.to_vec()))
        );
        assert_eq!(
            parse_answer(b"HTTP/1.1 204 No Content\r\n\r\n"),
            Some((204, Vec::new()))
        );
        // Cut short: no answer, rather than half of one.
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{}"),
            None
        );
        assert_eq!(
            parse_answer(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab"),
            None
        );
        assert_eq!(parse_answer(b"garbage"), None);
    }
}
