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

    /// Connect, send the request, and return the socket with the deadline.
    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        deadline: Duration,
    ) -> Result<(TcpStream, Instant)> {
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
        Ok((s, until))
    }

    /// One read under the deadline: `Ok(0)` at end of stream. A slice that ends with nothing
    /// (EAGAIN on macOS, a timeout, an interrupt) is retried until the deadline.
    fn read_some(
        s: &mut TcpStream,
        buf: &mut [u8],
        until: Instant,
        deadline: Duration,
    ) -> Result<usize> {
        loop {
            match s.read(buf) {
                Ok(n) => return Ok(n),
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
    }

    /// One request; returns (status, body). The connection is made within 2 s; the response
    /// may take up to `deadline` (a model loading on its first call can take a minute).
    /// Reads block in slices, and a slice that ends with nothing is retried until the
    /// deadline.
    pub fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        deadline: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        let (mut s, until) = self.send(method, path, body, deadline)?;
        let mut raw = Vec::new();
        let mut buf = [0u8; 64 << 10];
        loop {
            match Self::read_some(&mut s, &mut buf, until, deadline)? {
                0 => break,
                n => {
                    raw.extend_from_slice(&buf[..n]);
                    if raw.len() > MAX_RESPONSE {
                        bail!(
                            "the model server's reply is larger than {} MiB",
                            MAX_RESPONSE >> 20
                        );
                    }
                }
            }
        }
        parse_response(&raw)
    }

    /// A streamed request (NDJSON): each complete body line goes to `on_line` as it arrives,
    /// which may stop the request early ([`Flow::Stop`]: the connection is dropped, so the
    /// server cancels the work). Returns `Ok(None)` for a 200, or the status and body of any
    /// other reply. Same deadline rules as [`Base::call`].
    pub fn stream(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        deadline: Duration,
        on_line: &mut dyn FnMut(&[u8]) -> Result<Flow>,
    ) -> Result<Option<(u16, Vec<u8>)>> {
        let (mut s, until) = self.send(method, path, body, deadline)?;
        let mut dec = Decoder::default();
        let mut buf = [0u8; 16 << 10];
        loop {
            let n = Self::read_some(&mut s, &mut buf, until, deadline)?;
            let end = n == 0;
            dec.feed(&buf[..n])?;
            if let Some(status) = dec.status.filter(|s| *s != 200) {
                // An error reply: read it whole.
                if end || dec.done {
                    return Ok(Some((status, std::mem::take(&mut dec.body))));
                }
                continue;
            }
            while let Some(line) = dec.next_line() {
                if !line.iter().all(u8::is_ascii_whitespace) && on_line(&line)? == Flow::Stop {
                    return Ok(None);
                }
            }
            if dec.body.len() > MAX_RESPONSE {
                bail!(
                    "the model server's reply is larger than {} MiB",
                    MAX_RESPONSE >> 20
                );
            }
            if end || dec.done {
                if dec.status.is_none() {
                    bail!("malformed HTTP response");
                }
                if !dec.body.is_empty() {
                    let rest = std::mem::take(&mut dec.body);
                    on_line(&rest)?;
                }
                return Ok(None);
            }
        }
    }
}

/// What a streaming callback wants next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// Keep reading.
    Continue,
    /// Stop now (drop the connection).
    Stop,
}

/// Incremental HTTP/1.1 response decoder: head, then a plain or chunked body.
#[derive(Default)]
struct Decoder {
    raw: Vec<u8>,
    status: Option<u16>,
    chunked: bool,
    /// Decoded body bytes not yet handed out as lines.
    body: Vec<u8>,
    /// The chunked body ended (last chunk seen).
    done: bool,
}

impl Decoder {
    fn feed(&mut self, bytes: &[u8]) -> Result<()> {
        self.raw.extend_from_slice(bytes);
        if self.status.is_none() {
            let Some(end) = self.raw.windows(4).position(|w| w == b"\r\n\r\n") else {
                if self.raw.len() > 64 << 10 {
                    bail!("malformed HTTP response");
                }
                return Ok(());
            };
            let head = String::from_utf8_lossy(&self.raw[..end]).to_lowercase();
            self.status = Some(
                head.split_whitespace()
                    .nth(1)
                    .and_then(|c| c.parse().ok())
                    .context("malformed HTTP status")?,
            );
            self.chunked = head.contains("transfer-encoding: chunked");
            self.raw.drain(..end + 4);
        }
        if !self.chunked {
            self.body.append(&mut self.raw);
            return Ok(());
        }
        while !self.done {
            let Some(nl) = self.raw.windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let size = usize::from_str_radix(
                String::from_utf8_lossy(&self.raw[..nl])
                    .split(';')
                    .next()
                    .unwrap_or("")
                    .trim(),
                16,
            )
            .context("bad chunk size")?;
            if size == 0 {
                self.done = true;
                break;
            }
            if self.raw.len() < nl + 2 + size + 2 {
                break;
            }
            self.body
                .extend_from_slice(&self.raw[nl + 2..nl + 2 + size]);
            self.raw.drain(..nl + 2 + size + 2);
        }
        Ok(())
    }

    fn next_line(&mut self) -> Option<Vec<u8>> {
        let nl = self.body.iter().position(|b| *b == b'\n')?;
        let mut line: Vec<u8> = self.body.drain(..=nl).collect();
        line.pop();
        Some(line)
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
