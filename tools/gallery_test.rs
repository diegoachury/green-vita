//! rustc --edition=2024 --test tools/gallery_test.rs -o /tmp/gallery-tests
#[path = "../src/identity.rs"]
mod identity;
#[path = "../src/gallery/playback.rs"]
mod playback;
#[path = "../src/gallery/catalog.rs"]
mod catalog;
#[path = "../src/gallery/mkv.rs"]
mod mkv;
#[path = "../src/gallery/share.rs"]
mod share;
#[path = "../src/pipeline/mkv.rs"]
mod writer;
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, TcpStream},
    time::Duration,
};
fn clip() -> Vec<u8> {
    let mut w = writer::Mkv::new(Vec::new(), 960, 544, &[103, 100, 0, 40], &[104, 9]).unwrap();
    w.video(0, true, &[0, 0, 0, 1, 101, 1, 2, 0, 0, 1, 6, 1])
        .unwrap();
    w.indicators(0, 1000, "FPS").unwrap();
    w.video(5030, true, &[0, 0, 1, 101, 9]).unwrap();
    w.audio(5020, &[1, 2, 3]).unwrap();
    w.finish().unwrap()
}
#[test]
fn packet_roundtrip() {
    let mut r = mkv::Reader::new(std::io::Cursor::new(clip()));
    let Some(mkv::Packet::Video(0, f)) = r.packet().unwrap() else {
        panic!()
    };
    assert_eq!(
        &f,
        &[
            0, 0, 0, 1, 103, 100, 0, 40, 0, 0, 0, 1, 104, 9, 0, 0, 0, 1, 101, 1, 2, 0, 0, 0, 1, 6,
            1
        ]
    );
    assert_eq!(r.packet().unwrap().unwrap().ms(), 5030);
    let Some(mkv::Packet::Audio(5020, a)) = r.packet().unwrap() else {
        panic!()
    };
    assert_eq!(a, vec![1, 2, 3]);
    assert!(r.packet().unwrap().is_none());
}
#[test]
fn partial_and_corrupt_files() {
    let mut b = clip();
    for n in 0..b.len() {
        let mut r = mkv::Reader::new(&b[..n]);
        while let Ok(Some(_)) = r.packet() {}
        let old = b[n];
        b[n] ^= 0xff;
        let mut r = mkv::Reader::new(&b[..]);
        while let Ok(Some(_)) = r.packet() {}
        b[n] = old;
    }
}
fn request(s: &share::Share, path: &str) -> TcpStream {
    let mut tcp = TcpStream::connect(s.url.split('/').nth(2).unwrap()).unwrap();
    tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    write!(tcp, "GET /{path} HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
    tcp
}
#[test]
fn one_file_one_confirmation() {
    let key = "00112233445566778899aabbccddeeff";
    for video in [false, true] {
        let item = catalog::Item {
            path: std::env::current_exe().unwrap(),
            video,
            stamp: 0,
            bytes: std::env::current_exe().unwrap().metadata().unwrap().len(),
        };
        let s = share::Share::open(Ipv4Addr::LOCALHOST, &item, key.into(), "Descargar").unwrap();
        assert!(s.ip.is_loopback() && s.seconds() <= 120);
        for bad in ["", "wrong/file", "../secret", "%2e%2e/", "settings.json"] {
            let mut reply = String::new();
            request(&s, bad).read_to_string(&mut reply).unwrap();
            assert!(reply.starts_with("HTTP/1.1 404"));
        }
        let mut reply = String::new();
        request(&s, key).read_to_string(&mut reply).unwrap();
        assert!(reply.contains("Descargar"));
        assert!(reply.contains("<title>greenvita-51</title>"));
        assert_eq!(s.status(), share::READY);
        s.allow();
        assert_eq!(s.status(), share::READY);
        let mut socket = request(&s, &format!("{key}/file"));
        for _ in 0..80 {
            if s.status() == share::REQUEST {
                break;
            }
            std::thread::sleep(Duration::from_millis(15))
        }
        assert_eq!(s.status(), share::REQUEST);
        socket.set_nonblocking(true).unwrap();
        assert_eq!(
            socket.read(&mut [0; 1]).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        socket.set_nonblocking(false).unwrap();
        s.allow();
        let mut out = vec![];
        socket.read_to_end(&mut out).unwrap();
        let i = out.windows(4).position(|x| x == b"\r\n\r\n").unwrap() + 4;
        let ext = if video { "mkv" } else { "png" };
        let header = std::str::from_utf8(&out[..i]).unwrap();
        assert!(header.contains(&format!("filename=\"greenvita-51.{ext}\"")));
        assert_eq!(&out[i..], std::fs::read(&item.path).unwrap().as_slice());
        assert!(TcpStream::connect(s.url.split('/').nth(2).unwrap()).is_err());
        let s = share::Share::open(Ipv4Addr::LOCALHOST, &item, key.into(), "x").unwrap();
        let addr = s.url.split('/').nth(2).unwrap().to_owned();
        drop(s);
        assert!(TcpStream::connect(addr).is_err());
    }
}

#[test]
fn duration_is_a_hint_and_never_consumes_the_first_frame() {
    let data = clip();
    let mut file = std::io::Cursor::new(&data);
    assert_eq!(mkv::duration_hint(&mut file, data.len() as u64), Some(5030));
    assert_eq!(file.position(), 0);
}
#[test]
fn cancelling_while_waiting_closes_the_connection_without_a_body() {
    let key = "ff112233445566778899aabbccddeeff";
    let exe = std::env::current_exe().unwrap();
    let item = catalog::Item {
        bytes: exe.metadata().unwrap().len(),
        path: exe,
        video: false,
        stamp: 0,
    };
    let s = share::Share::open(Ipv4Addr::LOCALHOST, &item, key.into(), "Download").unwrap();
    let mut socket = request(&s, &format!("{key}/file"));
    for _ in 0..80 {
        if s.status() == share::REQUEST {
            break;
        }
        std::thread::sleep(Duration::from_millis(15))
    }
    assert_eq!(s.status(), share::REQUEST);
    drop(s);
    let mut body = Vec::new();
    let _ = socket.read_to_end(&mut body);
    assert!(body.is_empty());
}

#[test]
fn fork_gallery_uses_the_existing_album() {
    assert_eq!(identity::NAME, "greenvita-51");
    assert_eq!(identity::data_path!("/recordings"), "ux0:data/greenvita-lab/recordings");
    let config = include_str!("../Cargo.toml");
    for line in [r#"name = "greenvita-51""#, r#"title_id = "GVLAB0001""#, r#"title_name = "greenvita-51""#] {
        assert!(config.lines().any(|s| s == line));
    }
}
