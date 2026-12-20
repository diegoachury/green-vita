//! Start-up diagnostics of xHome Lab over the production worker, session,
//! transport and Xbox backend. Scripted messages only: no socket is opened.
//! Build with XHOME_LAB=1 to check the Lab side of the backend, without it to
//! check that nothing changed for the rest.
use super::*;
use crate::api::streaming::PlaybackBackendEvent;
use crate::peer_connection::{event::*, message::RTCMessage, state::RTCPeerConnectionState::{self, *}};
use crate::startup::{FILE, Startup};
use crate::streaming::video::{DecodedFrame, DecoderConfig, DirectVideoOutput};
use std::sync::Arc;
use std::time::{Duration, Instant};

const LAB: bool = matches!(option_env!("XHOME_LAB"), Some(v) if v.len() == 1 && v.as_bytes()[0] == b'1');
const LOG: &str = "ux0:data/greenvita-lab/worker-error.log";
const SECRET: &str = "marcador-privado";
const ADDRESS: &str = "203.0.113.77";

fn folder() {
    let folder = std::env::temp_dir().join(format!("gv-start-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("ux0:data/greenvita-lab")).unwrap();
    std::env::set_current_dir(&folder).unwrap();
    let _ = std::fs::remove_file(FILE);
    let _ = std::fs::remove_file(LOG);
}
fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}
fn line(kind: &str) -> String {
    format!("candidate:1 1 udp 1 {ADDRESS} 54321 typ {kind} ufrag {SECRET}")
}

// ---- worker and session --------------------------------------------------------
fn session(peer: Peer, startup: &Startup) -> (session::RtcSession<NoProtocol>, impl Fn(&[u8], Instant) + use<>) {
    let (transport, push) = transport::RtcTransport::for_test(Default::default(), startup.clone());
    let config = session::RtcSessionConfig {
        quality: Default::default(),
        recording: Default::default(),
        stun_server: "",
        route_probe: "",
        audio_sample_rate: 48_000,
        audio_payload_type: 111,
        decoder: DecoderConfig,
        startup: startup.clone(),
    };
    let out = Arc::new(DirectVideoOutput::new(960, 544));
    (session::RtcSession::with_transport(peer, transport, NoProtocol, config, out).unwrap(), push)
}

/// Runs the worker loop until it says `Closed`, with `before` as peer events.
fn run(session: session::RtcSession<NoProtocol>) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    worker::run_for_test(session, false, move |app| {
        let until = Instant::now() + Duration::from_secs(5);
        let mut closed = false;
        while !closed && Instant::now() < until {
            closed = matches!(
                app.events_rx.recv_timeout(Duration::from_millis(50)),
                Ok(worker::RtcWorkerEvent::Closed)
            );
        }
        tx.send(closed).unwrap();
    })
    .unwrap();
    rx.recv().unwrap()
}
fn state(peer: &mut Peer, state: RTCPeerConnectionState) {
    peer.events.push_back(RTCPeerConnectionEvent::OnConnectionStateChangeEvent(state));
}
fn stun(kind: u16) -> Vec<u8> {
    let mut d = kind.to_be_bytes().to_vec();
    d.extend([0, 0, 0x21, 0x12, 0xA4, 0x42]);
    d.extend(*b"abcdefghijkl");
    d
}
fn outgoing(message: Vec<u8>) -> Outgoing {
    let address = "127.0.0.1:9".parse().unwrap();
    let transport = shared::TransportContext {
        local_addr: address,
        peer_addr: address,
        ecn: None,
        transport_protocol: shared::TransportProtocol::UDP,
    };
    Outgoing { message, transport }
}

/// `Failed` and `Closed` reach the app as one event. The app used to say
/// "connection closed by the console" for both.
#[test]
fn startup_a_failed_peer_is_not_a_console_that_closed() {
    for (last, reason, words) in [
        (Failed, "fin: el peer WebRTC paso a fallido", "falló"),
        (Closed, "fin: el peer WebRTC paso a cerrado (origen desconocido)", "se cerró"),
    ] {
        folder();
        let startup = Startup::new(true, true);
        let mut peer = Peer::default();
        peer.outgoing.extend([outgoing(stun(1)), outgoing(stun(1))]);
        state(&mut peer, New);
        state(&mut peer, last);
        let (session, push) = session(peer, &startup);
        push(&stun(0x0101), Instant::now());
        push(&[1, 2, 3], Instant::now());
        assert!(run(session));
        let text = read(FILE);
        assert!(text.contains(reason), "{text}");
        assert!(text.contains("peer ultimo util: nuevo"));
        assert!(text.contains("conectado: nunca"));
        assert!(text.contains("udp enviado: datagramas=2 bytes=40 errores=0"));
        assert!(text.contains("stun peticion=2"));
        assert!(text.contains("udp recibido: datagramas=2 bytes=23 errores=0"));
        assert!(text.contains("stun respuesta ok=1"));
        assert!(text.contains("rtp video: primero=nunca"));
        assert!(!text.contains("onsola"));
        let (key, details) = startup.closed_screen().unwrap();
        assert_eq!(key, "error-webrtc-session");
        assert!(details.contains(words) && details.contains(FILE) && !details.contains("onsol"));
    }
}

/// A valid answer may wait in the FIFO when the session ends.
#[test]
fn startup_counts_what_arrived_before_the_first_pump() {
    folder();
    let startup = Startup::new(true, true);
    let (session, push) = session(Peer::default(), &startup);
    push(&stun(0x0101), Instant::now());
    startup.finish(crate::startup::End::PeerFailed);
    let text = read(FILE);
    assert!(text.contains("udp recibido: datagramas=1 bytes=20 errores=0"), "{text}");
    assert!(text.contains("stun respuesta ok=1"));
    drop(session);
}

#[test]
fn startup_a_fatal_read_is_an_error_and_an_idle_socket_is_not() {
    use std::io::{Error, ErrorKind::*};
    folder();
    let startup = Startup::new(true, true);
    let from = "192.0.2.1:5".parse().unwrap();
    let mut buffer = [0xFF; 64];
    buffer[..20].copy_from_slice(&stun(1));
    // Only the bytes read count, not the rest of the buffer.
    assert_eq!(transport::observed(&startup, Ok((20, from)), &buffer).unwrap(), (20, from));
    for kind in [WouldBlock, WouldBlock, ConnectionReset] {
        let read = transport::observed(&startup, Err(Error::new(kind, SECRET)), &buffer);
        assert_eq!(read.unwrap_err().kind(), kind, "the loop sees the same result");
    }
    startup.finish(crate::startup::End::PeerFailed);
    let text = read(FILE);
    assert!(text.contains("udp recibido: datagramas=1 bytes=20 errores=1"), "{text}");
    assert!(text.contains("stun peticion=1, stun respuesta ok=0"));
    assert!(!text.contains(SECRET));
}

#[test]
fn startup_pump_errors_are_raw_only_outside_lab() {
    let error = Error::msg(format!("{SECRET} {ADDRESS}"));
    let lab = worker::pump_error_status(&Startup::new(true, true), 3, &error);
    assert_eq!(lab, "WebRTC pump error; retrying (3)");
    let other = worker::pump_error_status(&Startup::default(), 3, &error);
    assert_eq!(other, format!("WebRTC pump error; retrying (3): {SECRET} {ADDRESS}"));
}

#[test]
fn startup_is_silent_for_every_other_session() {
    folder();
    for startup in [Startup::default(), Startup::new(false, true), Startup::new(true, false)] {
        let mut peer = Peer::default();
        state(&mut peer, Failed);
        let (session, push) = session(peer, &startup);
        push(&stun(1), Instant::now());
        assert!(run(session));
        assert_eq!(startup.closed_screen(), None, "the previous message stays");
    }
    assert!(!std::path::Path::new(FILE).exists());
}

#[test]
fn startup_says_what_arrived_without_a_picture() {
    folder();
    let startup = Startup::new(true, true);
    let mut peer = Peer::default();
    peer.offer = format!("a=ice-pwd:{SECRET}\r\na={}\r\n", line("host"));
    state(&mut peer, Connected);
    for text in [line("srflx"), String::new()] {
        peer.events.push_back(RTCPeerConnectionEvent::OnIceCandidateEvent(IceEvent { candidate: Candidate(text) }));
    }
    for (track, receiver_id) in [(VIDEO_TRACK, 1), ("audio", AUDIO_RECEIVER)] {
        peer.events.push_back(RTCPeerConnectionEvent::OnTrack(RTCTrackEvent::OnOpen(OpenTrack {
            track_id: track.to_owned(),
            receiver_id,
            ssrc: VIDEO_SSRC,
        })));
    }
    for track in [VIDEO_TRACK, "audio", "audio"] {
        peer.incoming.push_back(RTCMessage::RtpPacket(track.to_owned(), rtp::Packet::default()));
    }
    let (mut session, _push) = session(peer, &startup);
    session.create_offer().unwrap();
    session.set_remote_answer(format!("v=0\r\na={}\r\na=end-of-candidates\r\n", line("relay"))).unwrap();
    session.transport.socket.fail.store(true, std::sync::atomic::Ordering::Relaxed);
    session.peer.outgoing.push_back(outgoing(stun(1)));
    block_on(session.pump()).unwrap();
    state(&mut session.peer, Failed);
    assert!(run(session));
    let text = read(FILE);
    for part in [
        "peer actual: fallido",
        "peer ultimo util: conectado",
        "ice local en SDP: host=1",
        "ice local del motor: host=0 srflx=1",
        "ice remoto en SDP: host=0 srflx=0 prflx=0 relay=1 otro=0, marca de fin: ",
        "udp enviado: datagramas=0 bytes=0 errores=1",
    ] {
        assert!(text.contains(part), "{part} in {text}");
    }
    let rtp = |media: &str| text.lines().find(|l| l.starts_with(media)).unwrap().to_owned();
    assert!(rtp("rtp video").ends_with("paquetes=1") && !rtp("rtp video").contains("nunca"));
    assert!(rtp("rtp audio").ends_with("paquetes=2") && !rtp("rtp audio").contains("nunca"));
    for private in [SECRET, ADDRESS, "54321", "ice-pwd", "abcdefghijkl"] {
        assert!(!text.contains(private), "{private}");
    }
}

#[test]
fn startup_leaves_no_file_once_there_was_a_picture() {
    folder();
    let startup = Startup::new(true, true);
    let (mut session, _push) = session(Peer::default(), &startup);
    session.video.latest_frame = Some((1, DecodedFrame));
    // The picture is taken in one turn of the loop, the failure comes after.
    *session.video.decoder.latest_result.lock().unwrap() = Some(Ok(DecodedFrame));
    block_on(session.pump()).unwrap();
    state(&mut session.peer, Failed);
    assert!(run(session));
    assert!(!std::path::Path::new(FILE).exists());
    assert_eq!(startup.closed_screen(), None);
}

#[test]
fn startup_is_saved_when_the_app_stops_first() {
    folder();
    let startup = Startup::new(true, true);
    let (session, _push) = session(Peer::default(), &startup);
    worker::run_for_test(session, false, |_| std::thread::sleep(Duration::from_millis(20))).unwrap();
    assert!(read(FILE).contains("fin: la app detuvo la sesion"));
}

#[test]
fn startup_a_stun_query_without_an_answer_is_not_an_error() {
    use crate::startup::Discovery;
    use crate::transport::discovery;
    let silent = Err(time::error::Elapsed).context("STUN request timed out");
    let failed = Err(std::io::Error::other("no route")).context("failed to send STUN request");
    assert_eq!(discovery(&Ok(Some("192.0.2.1:5".parse().unwrap()))), Discovery::Usable);
    assert_eq!(discovery(&Ok(None)), Discovery::Unusable);
    assert_eq!(discovery(&silent), Discovery::Silent);
    assert_eq!(discovery(&failed), Discovery::Error);
}

// ---- Xbox backend ----------------------------------------------------------------
fn start(path: &str, service: Service) -> (backend::XboxStreamingBackend, Stream) {
    let service = Arc::new(std::sync::Mutex::new(Service { path: path.to_owned(), ..service }));
    let stream = Stream { session_id: SECRET.to_owned(), service };
    let backend =
        backend::XboxStreamingBackend::start(stream.clone(), true, Default::default(), Default::default()).unwrap();
    (backend, stream)
}
const HOME: &str = "v5/sessions/home/marcador-privado";
const CLOUD: &str = "v5/sessions/cloud/marcador-privado";

fn next_event(backend: &mut backend::XboxStreamingBackend) -> PlaybackBackendEvent {
    for _ in 0..500 {
        if let Some(event) = backend.try_recv_event() {
            return event;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("no event");
}

#[test]
fn startup_a_worker_error_is_closed_text_only_in_a_lab_home_session() {
    for path in [HOME, CLOUD] {
        folder();
        let raw = format!("xCloud request failed with 503 Service Unavailable: {SECRET} {ADDRESS}");
        let (mut backend, _) = start(path, Service { worker_error: Some(raw.clone()), ..Default::default() });
        let PlaybackBackendEvent::Error(message) = next_event(&mut backend) else { panic!("not an error") };
        let screen = backend.error_screen();
        let log = read(LOG);
        if LAB && path == HOME {
            let (key, details) = screen.unwrap();
            assert_eq!(key, "error-class-server", "the reason is not lost");
            for text in [&message, &details, &log, &read(FILE), &backend.description()] {
                assert!(!text.is_empty() && !text.contains(SECRET) && !text.contains(ADDRESS), "{text}");
            }
            assert!(log.contains("etapa: crear peer, clase: servidor"));
            assert!(read(FILE).contains("fin: error del worker"));
        } else {
            assert_eq!(screen, None);
            assert_eq!(message, raw);
            assert!(log.is_empty(), "never persist a raw service response");
            assert!(!std::path::Path::new(FILE).exists());
            assert!(backend.description().contains("xCloud session"));
        }
    }
}

/// The text the worker would save now: its thread is played by the test.
fn saved(backend: backend::XboxStreamingBackend, handle: Startup) -> String {
    drop(backend);
    handle.finish(crate::startup::End::PeerFailed);
    read(FILE)
}

#[test]
fn startup_counts_posts_polls_and_retries_of_its_own_attempt() {
    if !LAB {
        return;
    }
    folder();
    let private = format!("error connecting {ADDRESS} {SECRET}");
    let service = Service {
        posts: [Err(private.clone()), Ok(())].into(),
        polls: [Ok(Some(vec![line("host"), line("host"), line("relay")]))].into(),
        ..Default::default()
    };
    let (mut backend, stream) = start(HOME, service);
    let (mut other, _) = start(HOME, Service::default());
    let events = stream.service.lock().unwrap().events.take().unwrap();
    let candidate = |text| peer_connection::transport::RTCIceCandidateInit { candidate: text, ..Default::default() };
    events.send(worker::RtcWorkerEvent::LocalCandidates(vec![candidate(line("host")), candidate(line("srflx"))])).unwrap();
    assert!(backend.try_recv_event().is_none());
    let mut tick = |times: u32| {
        for _ in 0..times {
            block_on(backend.maintain());
            block_on(other.maintain());
        }
    };
    tick(3); // the first POST fails before it leaves
    std::thread::sleep(Duration::from_millis(520));
    tick(3); // and goes out again
    events.send(worker::RtcWorkerEvent::LocalCandidates(vec![candidate(String::new())])).unwrap();
    assert!(backend.try_recv_event().is_none());
    block_on(backend.maintain());
    block_on(backend.maintain()); // this one never settles
    let handle = backend.startup_for_test();
    let text = saved(backend, handle);
    assert!(text.contains("enviados=3 pendiente=si ok=1 errores=1 reintentos=1 abandonados=0 candidatos_publicados=2"), "{text}");
    assert!(text.contains("ultimo_error=red"));
    assert!(text.contains("con_datos=1 errores=0"));
    assert!(text.contains("ice remoto por consulta: host=1 srflx=0 prflx=0 relay=1"));
    assert!(!text.contains(SECRET) && !text.contains(ADDRESS));
    assert!(text.contains("fin: la app detuvo la sesion"), "dropping the backend came first");
    let handle = other.startup_for_test();
    let text = saved(other, handle);
    let last = text.rsplit("== intento xHome ==").next().unwrap();
    assert!(last.contains("enviados=0 pendiente=no") && last.contains("hechas=1 pendiente=si"), "{last}");
}

#[test]
fn startup_names_a_session_the_service_gave_up() {
    if !LAB {
        return;
    }
    folder();
    let (mut backend, _) = start(HOME, Service { keepalive: Some("SessionNotActive"), ..Default::default() });
    assert_eq!(block_on(backend.maintain()), None);
    assert_eq!(block_on(backend.maintain()).as_deref(), Some("SessionNotActive"));
    let handle = backend.startup_for_test();
    assert!(saved(backend, handle).contains("fin: el servicio dijo que la sesion no esta activa"));
}
