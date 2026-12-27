//! Just enough HTTP to ask a server on this computer, and to stop waiting at any moment. Closing the
//! connection is how the server learns that nobody wants the answer any more.

use std::io::{self, ErrorKind::*, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

/// The answer's code and body. Nothing when `on` said no.
pub fn call(port: u16, key: &str, method: &str, path: &str, body: &str, on: &mut impl FnMut() -> bool) -> io::Result<Option<(u16, Vec<u8>)>> {
    let mut s = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_secs(5))?;
    s.set_nodelay(true)?;
    s.set_write_timeout(Some(Duration::from_secs(10)))?;
    s.set_read_timeout(Some(Duration::from_millis(30)))?;
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body.as_bytes())?;
    let (mut all, mut buf) = (vec![], [0; 1 << 14]);
    loop {
        if let Some(done) = whole(&all)? {
            return Ok(Some(done));
        }
        if !on() {
            return Ok(None);
        }
        match s.read(&mut buf) {
            Ok(0) => {
                return Err(io::Error::new(UnexpectedEof, "the engine stopped in the middle of an answer"));
            }
            Ok(n) => all.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), WouldBlock | TimedOut | Interrupted) => {}
            Err(e) => return Err(e),
        }
    }
}

/// The code and the body, once all of it is there.
fn whole(all: &[u8]) -> io::Result<Option<(u16, Vec<u8>)>> {
    let bad = || io::Error::new(InvalidData, "the engine gave an answer that cannot be read");
    let Some(end) = all.windows(4).position(|w| w == b"\r\n\r\n") else { return Ok(None) };
    let head = std::str::from_utf8(&all[..end]).map_err(|_| bad())?.to_ascii_lowercase();
    let code = head.split(' ').nth(1).and_then(|c| c.parse().ok()).ok_or_else(bad)?;
    let field = |name: &str| head.lines().filter_map(|l| l.split_once(':')).find(|l| l.0 == name).map(|l| l.1.trim());
    let mut rest = &all[end + 4..];
    if field("transfer-encoding") != Some("chunked") {
        let long: usize = field("content-length").and_then(|n| n.parse().ok()).ok_or_else(bad)?;
        return Ok(rest.get(..long).map(|b| (code, b.to_vec())));
    }
    let mut body = vec![];
    loop {
        let Some(line) = rest.windows(2).position(|w| w == b"\r\n") else { return Ok(None) };
        let size = std::str::from_utf8(&rest[..line]).ok().and_then(|s| usize::from_str_radix(s.split(';').next()?.trim(), 16).ok()).ok_or_else(bad)?;
        if size == 0 {
            return Ok(Some((code, body)));
        }
        rest = &rest[line + 2..];
        let Some(part) = rest.get(..size) else { return Ok(None) };
        body.extend_from_slice(part);
        let Some(next) = rest.get(size + 2..) else { return Ok(None) };
        rest = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn answers_are_read_whole() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello";
        assert_eq!(whole(plain).unwrap(), Some((200, b"hello".to_vec())));
        assert!((0..plain.len()).all(|n| whole(&plain[..n]).unwrap().is_none()));
        let parts = b"HTTP/1.1 503 No\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n";
        assert_eq!(whole(parts).unwrap(), Some((503, b"hello".to_vec())));
        assert!((0..parts.len() - 5).all(|n| whole(&parts[..n]).unwrap().is_none()));
        assert!(whole(b"SSH-2.0\r\n\r\n").is_err());
    }

    #[test]
    fn a_question_can_be_dropped_and_a_broken_engine_is_an_error() {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = door.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut first, _) = door.accept().unwrap();
            let mut heard = String::new();
            first.read_to_string(&mut heard).unwrap(); // ends when the other side hangs up
            let (second, _) = door.accept().unwrap();
            drop(second);
            heard
        });
        let mut left = 3;
        let no = call(port, "secret", "POST", "/x", "{}", &mut || {
            left -= 1;
            left > 0
        });
        assert_eq!(no.unwrap(), None);
        assert!(call(port, "secret", "POST", "/x", "{}", &mut || true).is_err());
        assert!(server.join().unwrap().contains("Bearer secret"));
    }
}
