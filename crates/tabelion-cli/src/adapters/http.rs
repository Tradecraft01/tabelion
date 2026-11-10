//! A minimal HTTP/1.1 client for **loopback** model servers only: export text must never leave
//! the device (NEVER-BREAK §2), so any host other than 127.0.0.1 / ::1 / localhost is refused.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use anyhow::{bail, Context, Result};

/// A parsed `http://host:port` base URL, checked to be loopback.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Base {
    host: String,
    addr: SocketAddr,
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
        })
    }

    /// One request; returns (status, body). `timeout` bounds connect and each read.
    pub fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<(u16, Vec<u8>)> {
        let mut s = TcpStream::connect_timeout(&self.addr, timeout.min(Duration::from_secs(2)))
            .context("model server not reachable")?;
        s.set_read_timeout(Some(timeout))?;
        s.set_write_timeout(Some(timeout))?;
        let body = body.unwrap_or_default();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.host,
            body.len()
        )?;
        s.write_all(body)?;
        let mut raw = Vec::new();
        s.take(64 << 20).read_to_end(&mut raw)?;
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
