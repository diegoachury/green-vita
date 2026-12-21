//! One temporary capability, one file, one foreground confirmation.
//! No directory service. The user-facing warning explains that HTTP is plaintext.
use super::catalog::Item;
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering::*},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
pub const READY: u8 = 0;
pub const REQUEST: u8 = 1;
pub const SENDING: u8 = 2;
pub const DONE: u8 = 3;
pub const ERROR: u8 = 4;
pub const EXPIRED: u8 = 5;

pub struct Share {
    pub url: String,
    pub ip: Ipv4Addr,
    state: Arc<AtomicU8>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    start: Instant,
}
impl Share {
    pub fn open(ip: Ipv4Addr, item: &Item, key: String, download: &str) -> io::Result<Self> {
        if !ip.is_private() && !ip.is_link_local() && !(cfg!(test) && ip.is_loopback()) {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        if key.len() != 32 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let file = item.open()?;
        let listener = TcpListener::bind((ip, 0))?;
        listener.set_nonblocking(true)?;
        let url = format!("http://{}/{key}", listener.local_addr()?);
        let state = Arc::new(AtomicU8::new(READY));
        let cancel = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let (s, c) = (state.clone(), cancel.clone());
        let video = item.video;
        let button = download
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        let handle = thread::Builder::new()
            .name("gv-share".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let result = serve(listener, &key, &button, file, video, &s, &c, start);
                s.store(result.unwrap_or(ERROR), Release);
            })?;
        Ok(Self {
            url,
            ip,
            state,
            cancel,
            handle: Some(handle),
            start,
        })
    }
    pub fn status(&self) -> u8 {
        self.state.load(Acquire)
    }
    pub fn seconds(&self) -> u64 {
        120u64.saturating_sub(self.start.elapsed().as_secs())
    }
    pub fn allow(&self) {
        let _ = self
            .state
            .compare_exchange(REQUEST, SENDING, AcqRel, Acquire);
    }
}
impl Drop for Share {
    fn drop(&mut self) {
        self.cancel.store(true, Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn tick(cancel: &AtomicBool, deadline: Instant) -> io::Result<()> {
    if cancel.load(Acquire) || Instant::now() >= deadline {
        return Err(io::ErrorKind::TimedOut.into());
    }
    thread::sleep(Duration::from_millis(15));
    Ok(())
}
fn send(socket: &mut TcpStream, mut buf: &[u8], cancel: &AtomicBool) -> io::Result<()> {
    let mut deadline = Instant::now() + Duration::from_secs(10);
    while !buf.is_empty() {
        if cancel.load(Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match socket.write(buf) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => {
                buf = &buf[n..];
                deadline = Instant::now() + Duration::from_secs(10)
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => tick(cancel, deadline)?,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
fn path(socket: &mut TcpStream, cancel: &AtomicBool, expiry: Instant) -> Option<String> {
    let mut buf = [0; 4096];
    let mut n = 0;
    let end = expiry.min(Instant::now() + Duration::from_secs(3));
    loop {
        match socket.read(&mut buf[n..]) {
            Ok(0) => return None,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => tick(cancel, end).ok()?,
            Err(_) => return None,
        }
        if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let first = std::str::from_utf8(&buf[..n]).ok()?.lines().next()?;
    let mut parts = first.split(' ');
    if parts.next()? != "GET" {
        return None;
    }
    let target = parts.next()?;
    if !matches!(parts.next()?, "HTTP/1.0" | "HTTP/1.1") || parts.next().is_some() {
        return None;
    }
    Some(target.to_string())
}
const HEAD: &str = "Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n";
#[allow(clippy::too_many_arguments)]
fn serve(
    listener: TcpListener,
    key: &str,
    button: &str,
    mut file: std::fs::File,
    video: bool,
    state: &AtomicU8,
    cancel: &AtomicBool,
    start: Instant,
) -> io::Result<u8> {
    let end = start + Duration::from_secs(120);
    let brand = crate::identity::NAME;
    let root = format!("/{key}");
    let fetch = format!("{root}/file");
    while Instant::now() < end && !cancel.load(Acquire) {
        let mut socket = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(40));
                continue;
            }
            Err(e) => return Err(e),
        };
        socket.set_nonblocking(true)?;
        let p = path(&mut socket, cancel, end);
        if p.as_ref() == Some(&root) {
            let page = format!(
                "<!doctype html><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>{brand}</title><body style='background:#101514;color:white;text-align:center;font:20px system-ui;padding:12vh 10px'><h2>{brand}</h2><p>{}</p><br><a style='color:#052820;background:#61e995;padding:16px;border-radius:20px' href='{fetch}'>{button}</a></body>",
                if video { "MKV" } else { "PNG" }
            );
            let _=send(&mut socket,format!("HTTP/1.1 200 OK\r\n{HEAD}Content-Type: text/html; charset=utf-8\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'\r\nContent-Length: {}\r\n\r\n{page}",page.len()).as_bytes(),cancel);
            continue;
        }
        if p.as_ref() != Some(&fetch) {
            let _ = send(
                &mut socket,
                b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                cancel,
            );
            continue;
        }
        state.store(REQUEST, Release);
        while state.load(Acquire) == REQUEST {
            if tick(cancel, end).is_err() {
                return Ok(EXPIRED);
            }
        }
        if Instant::now() >= end {
            return Ok(EXPIRED);
        }
        drop(listener);
        let len = file.metadata()?.len();
        let ext = if video { "mkv" } else { "png" };
        send(&mut socket,format!("HTTP/1.1 200 OK\r\n{HEAD}Content-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{brand}.{ext}\"\r\nContent-Length: {len}\r\n\r\n").as_bytes(),cancel)?;
        let mut remain = len;
        let mut buf = vec![0; 32768];
        while remain > 0 {
            let n = remain.min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n])?;
            send(&mut socket, &buf[..n], cancel)?;
            remain -= n as u64;
        }
        return Ok(DONE);
    }
    Ok(EXPIRED)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn expired_link_closes_without_accepting_requests() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let file = std::fs::File::open(std::env::current_exe().unwrap()).unwrap();
        let result = serve(
            listener,
            "test",
            "download",
            file,
            false,
            &AtomicU8::new(READY),
            &AtomicBool::new(false),
            Instant::now() - Duration::from_secs(121),
        )
        .unwrap();
        assert_eq!(result, EXPIRED);
        assert!(TcpStream::connect(addr).is_err());
    }
}
