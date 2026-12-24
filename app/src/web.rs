//! The web app for phones and browsers, served by the host on its own port: the page itself
//! (installable as an app), a WebSocket that speaks the same messages as the desktop app, and
//! plain HTTP for sending and fetching files.

use crate::proto::*;
use crate::server::{self, State};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const INDEX: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const STYLE: &str = include_str!("../web/style.css");
const MANIFEST: &str = include_str!("../web/manifest.webmanifest");
const SW: &str = include_str!("../web/sw.js");
const ICON: &str = include_str!("../web/icon.svg");

/// Packets with this kind carry an already-framed WebSocket frame (pong, close).
const KIND_RAW_WS: u8 = 0xff;

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    out.push(v);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn read_request(r: &mut impl BufRead) -> io::Result<Request> {
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let (path, q) = target.split_once('?').unwrap_or((&target, ""));
    let query = q
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect();
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if headers.len() > 100 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "too many headers"));
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    Ok(Request { method, path: percent_decode(path), query, headers })
}

fn respond(w: &mut impl Write, status: &str, ctype: &str, body: &[u8], extra: &str) -> io::Result<()> {
    write!(
        w,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-cache\r\n{extra}\r\n",
        body.len()
    )?;
    w.write_all(body)?;
    w.flush()
}

fn content_type(name: &str) -> &'static str {
    let n = name.to_lowercase();
    match n.rsplit('.').next().unwrap_or("") {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "pdf" => "application/pdf",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// The longest start of a request (an upload's text is part of it).
const MAX_HEAD: u64 = 128 * 1024;

/// The name in "name:port", without the port.
fn host_name(host: &str) -> &str {
    match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    }
}

/// Whether a browser's request comes from Hearth's own page. Any website may try to talk to a
/// server on this computer or network from the visitor's browser, which says whose page it is
/// (`Origin`). A website can also point its own name at a private address: names that anyone could
/// own don't count then, except `ours`, the one the host typed in. Other programs send no origin.
fn own_page(headers: &HashMap<String, String>, ours: &str) -> bool {
    let Some(origin) = headers.get("origin") else { return true };
    let origin = origin.split_once("://").map_or("", |(_, o)| o).to_ascii_lowercase();
    ["x-forwarded-host", "host"].iter().filter_map(|h| headers.get(*h)).any(|host| {
        let host = host.to_ascii_lowercase();
        let name = host_name(&host);
        let private = name.parse::<std::net::IpAddr>().is_ok()
            || (!name.is_empty() && !name.contains('.'))
            || [".ts.net", ".local", ".lan", ".internal", ".home.arpa", ".localhost"].iter().any(|e| name.ends_with(e))
            || (!ours.is_empty() && name == host_name(&ours.to_ascii_lowercase()));
        private && host == origin
    })
}

pub fn handle_http(state: Arc<Mutex<State>>, stream: TcpStream, guest: bool) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut head = (&mut reader).take(MAX_HEAD);
    let req = read_request(&mut head)?;
    if head.limit() == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "request too long"));
    }
    let mut w = stream.try_clone()?;
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/ws") if req.headers.get("upgrade").map_or(false, |u| u.eq_ignore_ascii_case("websocket")) => {
            let ours = server::typed_address(&state);
            if !own_page(&req.headers, &ours) {
                return respond(&mut w, "403 Forbidden", "text/plain", b"Open Hearth's own page instead", "");
            }
            websocket(state, stream, reader, &req, guest)
        }
        ("GET" | "HEAD", "/" | "/index.html") => respond(&mut w, "200 OK", "text/html; charset=utf-8", INDEX.as_bytes(), ""),
        ("GET", "/app.js") => respond(&mut w, "200 OK", "text/javascript; charset=utf-8", APP_JS.as_bytes(), ""),
        ("GET", "/style.css") => respond(&mut w, "200 OK", "text/css; charset=utf-8", STYLE.as_bytes(), ""),
        ("GET", "/manifest.webmanifest") => respond(&mut w, "200 OK", "application/manifest+json", MANIFEST.as_bytes(), ""),
        ("GET", "/sw.js") => respond(&mut w, "200 OK", "text/javascript; charset=utf-8", SW.as_bytes(), ""),
        ("GET", "/info") => {
            let info = server::public_info(&state);
            respond(&mut w, "200 OK", "application/json", info.as_bytes(), "")
        }
        ("GET", "/icon.svg") => respond(&mut w, "200 OK", "image/svg+xml", ICON.as_bytes(), ""),
        ("GET", p) if p.starts_with("/files/") => {
            let id: u64 = p[7..].parse().unwrap_or(0);
            let token = req.query.get("t").cloned().unwrap_or_default();
            let name = req.query.get("name").cloned().unwrap_or_else(|| "file".into());
            match server::web_file(&state, &token, id) {
                Some(path) => {
                    let mut f = std::fs::File::open(path)?;
                    let size = f.metadata()?.len();
                    let safe: String = name.chars().filter(|c| *c != '"' && !c.is_control()).collect();
                    write!(
                        w,
                        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {size}\r\nContent-Disposition: inline; filename=\"{safe}\"\r\nX-Content-Type-Options: nosniff\r\nCache-Control: private, max-age=86400\r\nConnection: close\r\n\r\n",
                        content_type(&name)
                    )?;
                    io::copy(&mut f, &mut w)?;
                    w.flush()
                }
                None => respond(&mut w, "404 Not Found", "text/plain", b"Not found", ""),
            }
        }
        ("GET", p) if p.starts_with("/pictures/") => {
            let token = req.query.get("t").cloned().unwrap_or_default();
            match server::web_picture(&state, &token, &p[10..]) {
                Some(b) if crate::pictures::is_picture(&b) => {
                    // The name is the content's fingerprint, so it never changes.
                    write!(
                        w,
                        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nX-Content-Type-Options: nosniff\r\nCache-Control: private, max-age=31536000, immutable\r\nConnection: close\r\n\r\n",
                        crate::pictures::content_type(&b),
                        b.len()
                    )?;
                    w.write_all(&b)?;
                    w.flush()
                }
                _ => respond(&mut w, "404 Not Found", "text/plain", b"Not found", ""),
            }
        }
        ("POST", "/upload") => {
            let q = &req.query;
            let size: u64 = req.headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
            stream.set_read_timeout(Some(Duration::from_secs(60)))?;
            let result = server::web_upload(
                &state,
                q.get("t").map(|s| s.as_str()).unwrap_or(""),
                q.get("channel").and_then(|c| c.parse().ok()).unwrap_or(0),
                q.get("name").map(|s| s.as_str()).unwrap_or("file"),
                q.get("text").map(|s| s.as_str()).unwrap_or(""),
                size,
                &mut reader,
            );
            match result {
                Ok(()) => respond(&mut w, "200 OK", "text/plain", b"ok", ""),
                Err(e) => respond(&mut w, "400 Bad Request", "text/plain; charset=utf-8", e.as_bytes(), ""),
            }
        }
        ("OPTIONS", _) => respond(&mut w, "204 No Content", "text/plain", b"", ""),
        _ => respond(&mut w, "404 Not Found", "text/plain", b"Not found", ""),
    }
}

fn ws_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 10);
    out.push(0x80 | opcode);
    let n = payload.len();
    if n < 126 {
        out.push(n as u8);
    } else if n < 65536 {
        out.push(126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

/// One whole message: (opcode, payload). Continuation frames are joined.
fn ws_read(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut message: Vec<u8> = Vec::new();
    let mut first_op = 0u8;
    loop {
        let mut h = [0u8; 2];
        r.read_exact(&mut h)?;
        let fin = h[0] & 0x80 != 0;
        let op = h[0] & 0x0f;
        let masked = h[1] & 0x80 != 0;
        let mut len = (h[1] & 0x7f) as u64;
        if len == 126 {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            len = u16::from_be_bytes(b) as u64;
        } else if len == 127 {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            len = u64::from_be_bytes(b);
        }
        if len as usize > MAX_PACKET || message.len() + len as usize > MAX_PACKET {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "message too big"));
        }
        let mut mask = [0u8; 4];
        if masked {
            r.read_exact(&mut mask)?;
        }
        let mut data = vec![0u8; len as usize];
        r.read_exact(&mut data)?;
        if masked {
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
        }
        if op >= 8 {
            // Control frames arrive between fragments; hand them back on their own.
            return Ok((op, data));
        }
        if op != 0 {
            first_op = op;
        }
        message.extend_from_slice(&data);
        if fin {
            return Ok((first_op, message));
        }
    }
}

fn websocket(state: Arc<Mutex<State>>, stream: TcpStream, mut reader: BufReader<TcpStream>, req: &Request, guest: bool) -> io::Result<()> {
    use base64::Engine;
    let key = req.headers.get("sec-websocket-key").cloned().unwrap_or_default();
    let mut sha = sha1_smol::Sha1::new();
    sha.update(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes());
    let accept = base64::engine::general_purpose::STANDARD.encode(sha.digest().bytes());
    let mut w = stream.try_clone()?;
    stream.set_write_timeout(Some(server::STUCK))?;
    write!(
        w,
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    )?;
    w.flush()?;
    // Visitors coming through Tailscale Serve arrive from 127.0.0.1 too, but they are not
    // this computer's owner: the proxy marks them with these headers.
    let proxied = ["tailscale-user-login", "tailscale-user-name", "x-forwarded-for", "forwarded"]
        .iter()
        .any(|h| req.headers.contains_key(*h));
    let is_local = stream.peer_addr()?.ip().to_canonical().is_loopback() && !proxied && !guest;

    // Outgoing packets become WebSocket frames.
    let outbox = Arc::new(Outbox::default());
    {
        let ob = outbox.clone();
        std::thread::spawn(move || {
            let mut bw = io::BufWriter::with_capacity(256 * 1024, w);
            while let Some(p) = ob.pop() {
                let (kind, body) = (p[4], &p[5..]);
                let frame = match kind {
                    KIND_JSON => ws_frame(1, body),
                    KIND_RAW_WS => body.to_vec(),
                    _ => {
                        let mut b = Vec::with_capacity(body.len() + 1);
                        b.push(kind);
                        b.extend_from_slice(body);
                        ws_frame(2, &b)
                    }
                };
                if bw.write_all(&frame).is_err() {
                    break;
                }
                if ob.is_empty() && bw.flush().is_err() {
                    break;
                }
            }
            let _ = bw.flush();
            ob.close();
            let _ = bw.get_ref().shutdown(std::net::Shutdown::Both);
        });
    }
    let _closer = crate::proto::CloseOnDrop(outbox.clone());

    // The first message introduces the member.
    let (op, data) = ws_read(&mut reader)?;
    stream.set_read_timeout(None)?;
    let hello = if op == 1 { serde_json::from_slice::<C2S>(&data).ok() } else { None };
    let admitted = match hello {
        Some(h) => server::admit(&state, &outbox, h, is_local, true, None),
        None => Err("Not a Hearth app".into()),
    };
    let id = match admitted {
        Ok(server::Admitted::In(id)) => id,
        // Only happens to people with a key, which browsers don't have.
        Ok(server::Admitted::Wait) => return Ok(()),
        Err(reason) => {
            outbox.send(&S2C::Rejected { reason });
            std::thread::sleep(Duration::from_millis(300));
            outbox.close();
            return Ok(());
        }
    };
    let result = (|| -> io::Result<()> {
        loop {
            let (op, data) = ws_read(&mut reader)?;
            match op {
                1 => server::dispatch(&state, id, KIND_JSON, &data),
                2 if !data.is_empty() => server::dispatch(&state, id, data[0], &data[1..]),
                8 => {
                    outbox.push(Lane::Control, encode_packet(KIND_RAW_WS, &[&ws_frame(8, &[])]));
                    return Ok(());
                }
                9 => outbox.push(Lane::Control, encode_packet(KIND_RAW_WS, &[&ws_frame(10, &data)])),
                _ => {}
            }
        }
    })();
    server::leave(&state, id);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hearths_own_page_may_talk_to_a_server() {
        let may = |origin: &str, host: &str| own_page(&HashMap::from([("origin".to_string(), origin.to_string()), ("host".to_string(), host.to_string())]), "chat.example.org:7777");
        for h in ["127.0.0.1:7777", "localhost:7777", "192.168.0.50:7777", "MyBox:7777", "mybox.tail1234.ts.net", "[fd7a:115c:a1e0::1]:7777", "chat.example.org:7777"] {
            assert!(may(&format!("http://{h}"), h), "{h}");
        }
        assert!(own_page(&HashMap::new(), ""), "not a browser");
        assert!(!may("https://evil.example", "127.0.0.1:7777"), "another website");
        assert!(!may("http://evil.example:7777", "evil.example:7777"), "a website's name pointed here");
        assert!(!may("http://127.0.0.1:8080", "127.0.0.1:7777"), "another program's page");
        assert!(!may("null", "127.0.0.1:7777") && !may("", ""));
    }

    #[test]
    fn odd_addresses_are_read_without_trouble() {
        assert_eq!(percent_decode("a%20b+c%C3%A9"), "a b cé");
        for s in ["%é%€", "%", "%4", "%zz", "é%4", "%%%"] {
            percent_decode(s);
        }
    }
}
