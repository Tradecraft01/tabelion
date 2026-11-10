//! A minimal HTTP/1.1 client for **loopback** model servers only: export text must never leave
//! the device (NEVER-BREAK §2), so any host other than 127.0.0.1 / ::1 / localhost is refused.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

/// A parsed `http://host:port` base URL, checked to be loopback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    host: String,
    addr: SocketAddr,
    /// Socket timeout of one blocking read; the call retries until its deadline.
    slice: Duration,
}

/// Default length of one blocking read before checking the deadline again.
const READ_SLICE: Duration = Duration::from_secs(5);
/// Most bytes accepted in a response.
const MAX_RESPONSE: usize = 64 << 20;

/// A read error that only means "nothing yet": a socket read timeout (EAGAIN/EWOULDBLOCK on
/// macOS, `TimedOut` elsewhere) or an interrupted call.
fn not_yet(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

impl Base {
    /// Parse and check `url` (`http://127.0.0.1:11434`, `http://localhost:11434/`).
    pub fn parse(url: &str) -> Result<Self> {
        let rest = url
            .strip_prefix("http://")
            .context("model URL must start with http:// (a local server)")?;
        let hostport = rest.split('/').next().unwrap_or(rest);
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.ends_with(']') || h.starts_with('[') => {
                (h, p.parse::<u16>().context("bad port")?)
            }
            _ => (hostport, 80),
        };
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if !matches!(bare, "127.0.0.1" | "::1" | "localhost") {
            bail!("model server must be on this device (127.0.0.1, ::1 or localhost), not {bare}");
        }
        let addr = (bare, port)
            .to_socket_addrs()
            .context("cannot resolve the model server")?
            .find(|a| a.ip().is_loopback())
            .context("model server does not resolve to loopback")?;
        Ok(Self {
            host: hostport.to_owned(),
            addr,
            slice: READ_SLICE,
        })
    }

    /// The same server with another read slice (tests).
    #[cfg(test)]
    pub fn with_slice(mut self, slice: Duration) -> Self {
        self.slice = slice.max(Duration::from_millis(1));
        self
    }

    /// One request; returns (status, body). The connection is made within 2 s; the response
    /// may take up to `deadline` (a model loading on its first call can take a minute).
    /// Reads block in slices, and a slice that ends with nothing (EAGAIN, a timeout, an
    /// interrupt) is retried until the deadline.
    pub fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        deadline: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        let until = Instant::now() + deadline;
        let mut s = TcpStream::connect_timeout(&self.addr, Duration::from_secs(2))
            .context("model server not reachable")?;
        // connect_timeout may leave the socket non-blocking on some platforms: reads block.
        s.set_nonblocking(false)?;
        s.set_read_timeout(Some(self.slice))?;
        s.set_write_timeout(Some(Duration::from_secs(10)))?;
        let body = body.unwrap_or_default();
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.host,
            body.len()
        )
        .into_bytes();
        req.extend_from_slice(body);
        s.write_all(&req)
            .context("cannot send to the model server")?;
        let mut raw = Vec::new();
        let mut buf = [0u8; 64 << 10];
        loop {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if raw.len() > MAX_RESPONSE {
                        bail!(
                            "the model server's reply is larger than {} MiB",
                            MAX_RESPONSE >> 20
                        );
                    }
                }
                Err(e) if not_yet(&e) => {
                    if Instant::now() >= until {
                        bail!(
                            "the model server did not answer within {} s (a model loading for the first time can be slow; try again, or use --extractor heuristic)",
                            deadline.as_secs()
                        );
                    }
                    // A socket left non-blocking would spin: pause briefly.
                    if e.kind() == ErrorKind::WouldBlock {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                Err(e) => return Err(e).context("reading from the model server"),
            }
        }
        parse_response(&raw)
    }
}

/// Split an HTTP/1.1 response into status and (de-chunked) body.
pub fn parse_response(raw: &[u8]) -> Result<(u16, Vec<u8>)> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("malformed HTTP response")?;
    let head = String::from_utf8_lossy(&raw[..end]).to_lowercase();
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .context("malformed HTTP status")?;
    let body = &raw[end + 4..];
    if head.contains("transfer-encoding: chunked") {
        let mut out = Vec::new();
        let mut rest = body;
        loop {
            let nl = rest
                .windows(2)
                .position(|w| w == b"\r\n")
                .context("bad chunk")?;
            let size = usize::from_str_radix(
                String::from_utf8_lossy(&rest[..nl])
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim(),
                16,
            )
            .context("bad chunk size")?;
            rest = &rest[nl + 2..];
            if size == 0 {
                break;
            }
            out.extend_from_slice(rest.get(..size).context("short chunk")?);
            rest = rest.get(size + 2..).unwrap_or_default();
        }
        return Ok((status, out));
    }
    Ok((status, body.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_servers() {
        assert!(Base::parse("http://127.0.0.1:11434").is_ok());
        assert!(Base::parse("http://localhost:11434/").is_ok());
        assert!(Base::parse("http://[::1]:11434").is_ok());
        for bad in [
            "http://10.0.0.2:11434",
            "http://example.com:11434",
            "https://127.0.0.1:11434",
            "http://127.0.0.1.evil.com:80",
        ] {
            assert!(Base::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn responses_plain_and_chunked() {
        let (s, b) = parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").expect("p");
        assert_eq!((s, b.as_slice()), (200, &b"ok"[..]));
        let (s, b) = parse_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
        )
        .expect("p");
        assert_eq!((s, b.as_slice()), (200, &b"abcde"[..]));
        assert!(parse_response(b"garbage").is_err());
    }
}
