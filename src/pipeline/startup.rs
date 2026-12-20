//! Private start-up summary of one xHome attempt (Lab builds only).
//!
//! Answers "how far did it get?" when a home session ends before its first
//! picture. It only observes: nothing in the session reads it back.
//!
//! What it can hold is closed by construction: counters, milliseconds since the
//! attempt began and the variants of the enums below. Addresses, ports, names,
//! identifiers, SDP, candidates, packets and error texts are looked at to pick
//! a variant and never stored, so they cannot reach the file.
//!
//! One `Startup` per attempt, shared by its worker and its backend: a reconnect
//! gets another one, and a late answer of the old attempt stays with the old.
//! The file is written once, by the RTC worker thread when its session is over.
//!
//! Host test: rustc --edition=2024 --test src/pipeline/startup.rs
#[cfg(test)]
#[path = "../identity.rs"]
mod identity;
#[cfg(not(test))]
use crate::identity;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const FOLDER: &str = identity::data_path!("");
pub(crate) const FILE: &str = identity::data_path!("/startup.txt");
/// Attempts kept in the file, the newest last.
const KEPT: usize = 8;
/// A larger file is not ours: start over.
const MAX_FILE: u64 = 64 * 1024;
const HEAD: &str = "== intento xHome ==\n";

/// An enum whose only representation outside the code is a fixed text.
macro_rules! closed {
    ($name:ident { $($(#[$doc:meta])* $variant:ident = $text:literal,)* }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum $name { $($(#[$doc])* $variant,)* }
        impl $name {
            const ALL: &'static [Self] = &[$(Self::$variant,)*];
            const fn text(self) -> &'static str {
                match self { $(Self::$variant => $text,)* }
            }
        }
        impl Closed for $name {
            fn index(self) -> u32 { self as u32 }
            fn from_index(i: u32) -> Option<Self> { Self::ALL.get(i as usize).copied() }
        }
    };
}
trait Closed: Copy {
    fn index(self) -> u32;
    fn from_index(i: u32) -> Option<Self>;
}

closed!(Stage {
    Peer = "crear peer",
    Socket = "socket y descubrimiento STUN",
    Offer = "crear oferta",
    Exchange = "intercambio SDP",
    Answer = "aplicar respuesta SDP",
    Running = "sesion en marcha",
});
closed!(End {
    PeerFailed = "el peer WebRTC paso a fallido",
    PeerClosed = "el peer WebRTC paso a cerrado (origen desconocido)",
    WorkerError = "error del worker",
    WorkerPanic = "fallo interno del worker",
    ServiceInactive = "el servicio dijo que la sesion no esta activa",
    AppStop = "la app detuvo la sesion",
});
closed!(ErrorClass {
    Auth = "autorizacion",
    RateLimit = "limite de peticiones",
    Server = "servidor",
    Timeout = "tiempo agotado",
    Dns = "dns",
    Network = "red",
    Other = "otro",
});
closed!(Discovery {
    Usable = "respuesta usable",
    Unusable = "respuesta sin direccion",
    Silent = "sin respuesta",
    Error = "error",
});
closed!(PeerState {
    New = "nuevo",
    Connecting = "conectando",
    Connected = "conectado",
    Disconnected = "desconectado",
    Failed = "fallido",
    Closed = "cerrado",
    Other = "otro",
});
closed!(Candidate {
    Host = "host",
    Srflx = "srflx",
    Prflx = "prflx",
    Relay = "relay",
    Other = "otro",
});
closed!(Source {
    OfferSdp = "local en SDP",
    Gathered = "local del motor",
    AnswerSdp = "remoto en SDP",
    Polled = "remoto por consulta",
});
closed!(Datagram {
    StunRequest = "stun peticion",
    StunSuccess = "stun respuesta ok",
    StunFailure = "stun respuesta error",
    StunOther = "stun otro",
    Dtls = "dtls",
    Media = "rtp/rtcp",
    Other = "otro",
});
closed!(Media {
    Audio = "audio",
    Video = "video",
});
closed!(Direction {
    Sent = "enviado",
    Received = "recibido",
});

impl ErrorClass {
    /// From the key `app::error_classify` gives for an error text.
    pub(crate) fn from_key(key: Option<&str>) -> Self {
        match key {
            Some("error-class-auth") => Self::Auth,
            Some("error-class-ratelimit") => Self::RateLimit,
            Some("error-class-server") => Self::Server,
            Some("error-class-timeout") => Self::Timeout,
            Some("error-class-dns") => Self::Dns,
            Some("error-class-network") => Self::Network,
            _ => Self::Other,
        }
    }
    fn key(self) -> Option<&'static str> {
        Some(match self {
            Self::Auth => "error-class-auth",
            Self::RateLimit => "error-class-ratelimit",
            Self::Server => "error-class-server",
            Self::Timeout => "error-class-timeout",
            Self::Dns => "error-class-dns",
            Self::Network => "error-class-network",
            Self::Other => return None,
        })
    }
}

impl PeerState {
    /// From the variant name, so this file does not depend on the crate's enum.
    pub(crate) fn from_name(name: &str) -> Self {
        match name {
            "New" => Self::New,
            "Connecting" => Self::Connecting,
            "Connected" => Self::Connected,
            "Disconnected" => Self::Disconnected,
            "Failed" => Self::Failed,
            "Closed" => Self::Closed,
            _ => Self::Other,
        }
    }
    fn useful(self) -> bool {
        matches!(self, Self::New | Self::Connecting | Self::Connected)
    }
}

impl Datagram {
    /// By shape only (RFC 7983, RFC 8489). A match says what the datagram looks
    /// like. It does not say who sent it, nor that it is authentic.
    fn of(d: &[u8]) -> Self {
        match d.first() {
            Some(0..=3) if d.len() >= 20 && d[4..8] == [0x21, 0x12, 0xA4, 0x42] => {
                let length = usize::from(u16::from_be_bytes([d[2], d[3]]));
                if length % 4 != 0 || length + 20 != d.len() {
                    return Self::Other;
                }
                match u16::from_be_bytes([d[0], d[1]]) {
                    0x0001 => Self::StunRequest,
                    0x0101 => Self::StunSuccess,
                    0x0111 => Self::StunFailure,
                    _ => Self::StunOther,
                }
            }
            Some(20..=63) if d.len() >= 13 => Self::Dtls,
            Some(128..=191) if d.len() >= 8 => Self::Media,
            _ => Self::Other,
        }
    }
}

/// What a candidate line is: its type, or the end-of-candidates marker.
fn candidate(line: &str) -> Option<Candidate> {
    let line = line.trim();
    let line = line.strip_prefix("a=").unwrap_or(line);
    if line.is_empty() || line.eq_ignore_ascii_case("end-of-candidates") {
        return None;
    }
    let mut words = line.split_whitespace();
    Some(match words.by_ref().find(|w| *w == "typ").and_then(|_| words.next()) {
        Some("host") => Candidate::Host,
        Some("srflx") => Candidate::Srflx,
        Some("prflx") => Candidate::Prflx,
        Some("relay") => Candidate::Relay,
        _ => Candidate::Other,
    })
}

/// One remote-candidate response, before and after it is normalized.
#[derive(Default)]
pub(crate) struct RemoteResponse {
    end: bool,
    /// Entries that gave no usable candidate (unreadable or not IPv4).
    unusable: u32,
    derived: u32,
}
impl RemoteResponse {
    /// `line`: `None` if it could not be read. `kept`: survived normalization.
    /// `derived`: candidates rebuilt from its Teredo address.
    pub(crate) fn note(&mut self, line: Option<&str>, kept: bool, derived: usize) {
        self.derived += derived as u32;
        if line.is_some_and(|line| candidate(line).is_none()) {
            self.end = true;
        } else if !kept {
            self.unusable += 1;
        }
    }
}

/// How a POST of local candidates settled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Post {
    Ok,
    /// Goes out again after a wait.
    Retry(ErrorClass),
    Dropped(ErrorClass),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Poll {
    Empty,
    Candidates,
    Failed(ErrorClass),
}

/// 0 = never, else 1 + value.
#[derive(Default)]
struct Slot(AtomicU32);
impl Slot {
    fn set(&self, value: u32) {
        self.0.store(value.saturating_add(1), Relaxed);
    }
    fn first(&self, value: u32) -> bool {
        // The load keeps the per-packet path free of a locked operation.
        self.0.load(Relaxed) == 0
            && self.0.compare_exchange(0, value.saturating_add(1), Relaxed, Relaxed).is_ok()
    }
    fn get(&self) -> Option<u32> {
        self.0.load(Relaxed).checked_sub(1)
    }
    fn closed<T: Closed>(&self) -> Option<T> {
        self.get().and_then(T::from_index)
    }
    fn ms(&self) -> String {
        self.get().map_or_else(|| "nunca".to_owned(), |ms| format!("{ms} ms"))
    }
}

#[derive(Default)]
struct Flow {
    packets: AtomicU32,
    bytes: AtomicU32,
    errors: AtomicU32,
    first: Slot,
    last: Slot,
    kinds: [AtomicU32; Datagram::ALL.len()],
}
#[derive(Default)]
struct Candidates {
    kinds: [AtomicU32; Candidate::ALL.len()],
    end: Slot,
}
#[derive(Default)]
struct Requests {
    started: AtomicU32,
    pending: AtomicBool,
    ok: AtomicU32,
    empty: AtomicU32,
    failed: AtomicU32,
    retried: AtomicU32,
    dropped: AtomicU32,
    /// Candidates in the requests that settled well.
    delivered: AtomicU32,
    batch: AtomicU32,
    first_ok: Slot,
    class: Slot,
}

/// The zero of every time in the summary.
struct Began(Instant);
impl Default for Began {
    fn default() -> Self {
        Self(Instant::now())
    }
}

#[derive(Default)]
struct Attempt {
    began: Began,
    /// The first decoded picture: from here on nothing is recorded or written.
    image: AtomicBool,
    finished: AtomicBool,
    saved: AtomicBool,
    stage: Slot,
    stage_at: Slot,
    end: Slot,
    end_at: Slot,
    class: Slot,
    discovery: Slot,
    discovery_took: Slot,
    discovery_added: AtomicBool,
    peer: Slot,
    peer_at: Slot,
    useful: Slot,
    useful_at: Slot,
    connected: Slot,
    flows: [Flow; Direction::ALL.len()],
    candidates: [Candidates; Source::ALL.len()],
    added: AtomicU32,
    refused: AtomicU32,
    unusable: AtomicU32,
    derived: AtomicU32,
    posts: Requests,
    polls: Requests,
    media: [Slot; Media::ALL.len()],
    media_packets: [AtomicU32; Media::ALL.len()],
}

fn bump(counter: &AtomicU32, by: usize) {
    counter.fetch_add(by as u32, Relaxed);
}

impl Attempt {
    fn now(&self) -> u32 {
        self.at(Instant::now())
    }
    fn at(&self, at: Instant) -> u32 {
        at.saturating_duration_since(self.began.0).as_millis().min(u32::MAX as u128 - 1) as u32
    }
    fn count(&self, source: Source, line: &str) {
        let totals = &self.candidates[source as usize];
        match candidate(line) {
            Some(kind) => bump(&totals.kinds[kind as usize], 1),
            None => {
                totals.end.first(self.now());
            }
        }
    }
    /// The real reason is the first one: stopping a dead session adds nothing.
    fn end(&self, end: End) {
        if self.end.first(end.index()) {
            self.end_at.set(self.now());
        }
    }
}

/// Handle to the summary of one attempt. The default one does nothing.
#[derive(Clone, Default)]
pub(crate) struct Startup(Option<Arc<Attempt>>);

impl Startup {
    pub(crate) fn new(home: bool, lab_build: bool) -> Self {
        Self((home && lab_build).then(Arc::default))
    }

    /// A home session of a Lab build: its logs and messages must be closed ones.
    pub(crate) fn enabled(&self) -> bool {
        self.0.is_some()
    }

    fn live(&self) -> Option<&Attempt> {
        self.0.as_deref().filter(|a| !a.image.load(Relaxed) && !a.finished.load(Relaxed))
    }

    pub(crate) fn stage(&self, stage: Stage) {
        if let Some(a) = self.live() {
            a.stage.set(stage.index());
            a.stage_at.set(a.now());
        }
    }

    /// The STUN query made before the session exists, on the same socket.
    pub(crate) fn discovery(&self, result: Discovery, asked: Instant) {
        if let Some(a) = self.live() {
            a.discovery.set(result.index());
            a.discovery_took.set(asked.elapsed().as_millis() as u32);
        }
    }

    /// The address it found is a local candidate now.
    pub(crate) fn discovery_added(&self) {
        if let Some(a) = self.live() {
            a.discovery_added.store(true, Relaxed);
        }
    }

    pub(crate) fn sdp(&self, source: Source, sdp: &str) {
        if let Some(a) = self.live() {
            for line in sdp.lines().map(str::trim) {
                if line.starts_with("a=candidate:") || line == "a=end-of-candidates" {
                    a.count(source, line);
                }
            }
        }
    }

    pub(crate) fn candidate(&self, source: Source, line: &str) {
        if let Some(a) = self.live() {
            a.count(source, line);
        }
    }

    /// The service may repeat its list on every poll: keep the largest answer.
    pub(crate) fn remote_response(&self, response: RemoteResponse) {
        if let Some(a) = self.live() {
            a.unusable.fetch_max(response.unusable, Relaxed);
            a.derived.fetch_max(response.derived, Relaxed);
            if response.end {
                a.candidates[Source::Polled as usize].end.first(a.now());
            }
        }
    }

    /// The WebRTC engine took, or refused, a polled candidate.
    pub(crate) fn remote_added(&self, ok: bool) {
        if let Some(a) = self.live() {
            bump(if ok { &a.added } else { &a.refused }, 1);
        }
    }

    pub(crate) fn peer(&self, state: PeerState) {
        if let Some(a) = self.live() {
            let now = a.now();
            a.peer.set(state.index());
            a.peer_at.set(now);
            if state.useful() {
                a.useful.set(state.index());
                a.useful_at.set(now);
            }
            if state == PeerState::Connected {
                a.connected.first(now);
            }
        }
    }

    /// One datagram of the running session. `ok`: the socket took it. `at`: its
    /// arrival, or `None` for now.
    pub(crate) fn datagram(&self, direction: Direction, data: &[u8], ok: bool, at: Option<Instant>) {
        let Some(a) = self.live() else { return };
        let flow = &a.flows[direction as usize];
        if !ok {
            bump(&flow.errors, 1);
            return;
        }
        let at = at.map_or_else(|| a.now(), |at| a.at(at));
        flow.first.first(at);
        flow.last.set(at);
        bump(&flow.packets, 1);
        bump(&flow.bytes, data.len());
        bump(&flow.kinds[Datagram::of(data) as usize], 1);
    }

    /// An RTP packet that the engine decrypted and handed to its track.
    pub(crate) fn rtp(&self, media: Media) {
        if let Some(a) = self.live() {
            a.media[media as usize].first(a.now());
            bump(&a.media_packets[media as usize], 1);
        }
    }

    pub(crate) fn image(&self) {
        if let Some(a) = self.live() {
            a.image.store(true, Relaxed);
        }
    }

    pub(crate) fn post_started(&self, candidates: usize) {
        if let Some(a) = self.live() {
            bump(&a.posts.started, 1);
            a.posts.batch.store(candidates as u32, Relaxed);
            a.posts.pending.store(true, Relaxed);
        }
    }

    pub(crate) fn post_settled(&self, post: Post) {
        let Some(a) = self.live() else { return };
        let posts = &a.posts;
        posts.pending.store(false, Relaxed);
        let class = match post {
            Post::Ok => {
                bump(&posts.ok, 1);
                posts.delivered.fetch_add(posts.batch.load(Relaxed), Relaxed);
                posts.first_ok.first(a.now());
                return;
            }
            Post::Retry(class) => {
                bump(&posts.retried, 1);
                class
            }
            Post::Dropped(class) => {
                bump(&posts.dropped, 1);
                class
            }
        };
        bump(&posts.failed, 1);
        posts.class.set(class.index());
    }

    pub(crate) fn poll_started(&self) {
        if let Some(a) = self.live() {
            bump(&a.polls.started, 1);
            a.polls.pending.store(true, Relaxed);
        }
    }

    pub(crate) fn poll_settled(&self, poll: Poll) {
        let Some(a) = self.live() else { return };
        a.polls.pending.store(false, Relaxed);
        match poll {
            Poll::Empty => bump(&a.polls.empty, 1),
            Poll::Candidates => {
                bump(&a.polls.ok, 1);
                a.polls.first_ok.first(a.now());
            }
            Poll::Failed(class) => {
                bump(&a.polls.failed, 1);
                a.polls.class.set(class.index());
            }
        }
    }

    /// Why the session is over, if nothing said so before. Writes nothing.
    pub(crate) fn end(&self, end: End) {
        if let Some(a) = self.live() {
            a.end(end);
        }
    }

    /// Ends the attempt and saves its summary if no picture was ever decoded.
    /// For the worker thread, once its session no longer runs.
    pub(crate) fn finish(&self, end: End) {
        let Some(a) = self.live() else { return };
        a.end(end);
        let saved = save(&a.text());
        a.saved.store(saved.is_ok(), Relaxed);
        a.finished.store(true, Relaxed);
    }

    /// `finish` for an error, whose class also serves the message on screen.
    pub(crate) fn finish_error(&self, end: End, class: ErrorClass) {
        if let Some(a) = self.0.as_deref() {
            a.class.set(class.index());
        }
        self.finish(end);
    }

    /// Stands in for the raw text of a worker error in logs.
    pub(crate) fn error_line(&self) -> Option<String> {
        let a = self.0.as_deref()?;
        let stage = a.stage.closed::<Stage>().map_or("ninguna", Stage::text);
        let class = a.class.closed().unwrap_or(ErrorClass::Other).text();
        Some(format!("xHome Lab: error del worker, etapa: {stage}, clase: {class}"))
    }

    /// Reason key and neutral details for the screen of a worker error.
    pub(crate) fn error_screen(&self) -> Option<(&'static str, String)> {
        let a = self.0.as_deref()?;
        let key = a.class.closed().and_then(ErrorClass::key).unwrap_or("error-webrtc-session");
        Some((key, a.notice("La sesión WebRTC terminó por un error.")))
    }

    /// The same for a peer that ended before the first picture. `None` keeps
    /// the message of every other session.
    pub(crate) fn closed_screen(&self) -> Option<(&'static str, String)> {
        let a = self.0.as_deref().filter(|a| !a.image.load(Relaxed))?;
        let what = match a.end.closed() {
            Some(End::PeerFailed) => "La conexión WebRTC falló antes de recibir imagen.",
            _ => "La conexión WebRTC se cerró antes de recibir imagen.",
        };
        Some(("error-webrtc-session", a.notice(what)))
    }
}

impl Attempt {
    /// No figures here: `error_classify` reads numbers as HTTP codes.
    fn notice(&self, what: &str) -> String {
        if self.image.load(Relaxed) {
            what.to_owned()
        } else if self.saved.load(Relaxed) {
            format!("{what} Causa sin determinar. Resumen en {FILE}")
        } else {
            format!("{what} Causa sin determinar. No se pudo guardar el resumen.")
        }
    }

    fn text(&self) -> String {
        let n = |counter: &AtomicU32| counter.load(Relaxed);
        let yes = |flag: &AtomicBool| if flag.load(Relaxed) { "si" } else { "no" };
        let mut out = String::from(HEAD);
        let mut line = |text: String| {
            let _ = writeln!(out, "{text}");
        };
        line(format!(
            "fin: {}, {}",
            self.end.closed().map_or("desconocido", End::text),
            self.end_at.ms()
        ));
        line(format!(
            "etapa alcanzada: {}, {}",
            self.stage.closed().map_or("ninguna", Stage::text),
            self.stage_at.ms()
        ));
        if let Some(class) = self.class.closed::<ErrorClass>() {
            line(format!("clase del error: {}", class.text()));
        }
        line(format!(
            "stun previo: {}, duro {}, candidato anadido: {}",
            self.discovery.closed().map_or("sin completar", Discovery::text),
            self.discovery_took.ms(),
            yes(&self.discovery_added)
        ));
        line(format!(
            "peer actual: {}, {}",
            self.peer.closed().map_or("sin cambios", PeerState::text),
            self.peer_at.ms()
        ));
        line(format!(
            "peer ultimo util: {}, {}, conectado: {}",
            self.useful.closed().map_or("ninguno", PeerState::text),
            self.useful_at.ms(),
            self.connected.ms()
        ));
        for (source, totals) in Source::ALL.iter().zip(&self.candidates) {
            let kinds: Vec<String> = Candidate::ALL
                .iter()
                .zip(&totals.kinds)
                .map(|(kind, count)| format!("{}={}", kind.text(), n(count)))
                .collect();
            line(format!(
                "ice {}: {}, marca de fin: {}",
                source.text(),
                kinds.join(" "),
                totals.end.ms()
            ));
        }
        line(format!(
            "ice remoto en el motor: aceptados={} rechazados={} sin_ipv4_util={} derivados_teredo={}",
            n(&self.added),
            n(&self.refused),
            n(&self.unusable),
            n(&self.derived)
        ));
        let class = |r: &Requests| r.class.closed().map_or("ninguno", ErrorClass::text);
        let (posts, polls) = (&self.posts, &self.polls);
        line(format!(
            "post ice local: enviados={} pendiente={} ok={} errores={} reintentos={} abandonados={} \
             candidatos_publicados={} primer_ok={} ultimo_error={}",
            n(&posts.started), yes(&posts.pending), n(&posts.ok), n(&posts.failed),
            n(&posts.retried), n(&posts.dropped), n(&posts.delivered), posts.first_ok.ms(), class(posts)
        ));
        line(format!(
            "consulta ice remoto: hechas={} pendiente={} vacias={} con_datos={} errores={} \
             primera_con_datos={} ultimo_error={}",
            n(&polls.started), yes(&polls.pending), n(&polls.empty), n(&polls.ok),
            n(&polls.failed), polls.first_ok.ms(), class(polls)
        ));
        for (direction, flow) in Direction::ALL.iter().zip(&self.flows) {
            line(format!(
                "udp {}: datagramas={} bytes={} errores={} primero={} ultimo={}",
                direction.text(), n(&flow.packets), n(&flow.bytes), n(&flow.errors),
                flow.first.ms(), flow.last.ms()
            ));
            let kinds: Vec<String> = Datagram::ALL
                .iter()
                .zip(&flow.kinds)
                .map(|(kind, count)| format!("{}={}", kind.text(), n(count)))
                .collect();
            line(format!("  por forma: {}", kinds.join(", ")));
        }
        for ((media, first), packets) in Media::ALL.iter().zip(&self.media).zip(&self.media_packets) {
            line(format!("rtp {}: primero={} paquetes={}", media.text(), first.ms(), n(packets)));
        }
        line("imagen decodificada: no".to_owned());
        out
    }
}

/// Adds `text` to the file and drops its oldest attempts.
fn save(text: &str) -> std::io::Result<()> {
    // The worker of a replaced session may end while the next one fails.
    static WRITING: Mutex<()> = Mutex::new(());
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(FOLDER)?;
    let old = std::fs::metadata(FILE)
        .ok()
        .filter(|file| file.len() <= MAX_FILE)
        .and_then(|_| std::fs::read_to_string(FILE).ok())
        .unwrap_or_default();
    let blocks: Vec<&str> = old.split(HEAD).skip(1).collect();
    let mut all = String::new();
    for block in &blocks[blocks.len().saturating_sub(KEPT - 1)..] {
        all.push_str(HEAD);
        all.push_str(block);
    }
    all.push_str(text);
    // As `fs_utils::write_file_truncating`: the Vita may not truncate.
    let _ = std::fs::remove_file(FILE);
    std::fs::write(FILE, all)
}

#[cfg(test)]
#[path = "../app/error_classify.rs"]
mod error_classify;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const ADDRESS: &str = "203.0.113.77";
    const SECRET: &str = "marcador-privado";

    fn folder() {
        let folder = std::env::temp_dir().join(format!("gv-startup-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::env::set_current_dir(&folder).unwrap();
        let _ = std::fs::remove_file(FILE);
    }
    fn file() -> String {
        std::fs::read_to_string(FILE).unwrap_or_default()
    }
    fn stun(kind: u16, body: usize) -> Vec<u8> {
        let mut d = kind.to_be_bytes().to_vec();
        d.extend((body as u16).to_be_bytes());
        d.extend([0x21, 0x12, 0xA4, 0x42]);
        d.extend([7; 12]);
        d.extend(vec![0; body]);
        d
    }
    fn got(s: &Startup) -> String {
        s.0.as_ref().unwrap().text()
    }

    #[test]
    fn only_a_home_session_of_a_lab_build_records() {
        folder();
        for (home, lab) in [(false, false), (false, true), (true, false)] {
            let s = Startup::new(home, lab);
            s.datagram(Direction::Sent, &stun(1, 0), true, None);
            s.finish_error(End::WorkerError, ErrorClass::Server);
            assert!(!s.enabled());
            assert_eq!((s.error_line(), s.error_screen(), s.closed_screen()), (None, None, None));
        }
        Startup::default().finish(End::PeerFailed);
        assert!(!std::path::Path::new(FILE).exists());
        assert!(Startup::new(true, true).enabled());
    }

    #[test]
    fn datagrams_are_told_apart_by_shape_and_bad_ones_are_other() {
        use Datagram::*;
        let mut no_cookie = stun(1, 0);
        no_cookie[4] = 0;
        let mut wrong_length = stun(1, 8);
        wrong_length.pop();
        for (data, kind) in [
            (stun(0x0001, 8), StunRequest),
            (stun(0x0101, 12), StunSuccess),
            (stun(0x0111, 0), StunFailure),
            (stun(0x0011, 0), StunOther),
            (no_cookie, Other),
            (wrong_length, Other),
            (stun(1, 2), Other),
            (stun(1, 0)[..19].to_vec(), Other),
            (vec![], Other),
            (vec![0], Other),
            (vec![22; 13], Dtls),
            (vec![22; 12], Other),
            (vec![128; 12], Media),
            (vec![128; 3], Other),
            (vec![255; 40], Other),
        ] {
            assert_eq!(Datagram::of(&data), kind, "{data:02x?}");
        }
    }

    #[test]
    fn both_directions_and_failed_sends_are_counted_apart() {
        let s = Startup::new(true, true);
        let t = s.0.as_ref().unwrap().began.0;
        let at = |ms| t + Duration::from_millis(ms);
        s.datagram(Direction::Sent, &stun(1, 0), true, Some(at(40)));
        s.datagram(Direction::Sent, &stun(1, 0), true, Some(at(90)));
        s.datagram(Direction::Sent, &stun(1, 0), false, Some(at(95)));
        s.datagram(Direction::Received, &stun(0x0101, 4), true, Some(at(120)));
        let text = got(&s);
        assert!(text.contains("udp enviado: datagramas=2 bytes=40 errores=1 primero=40 ms ultimo=90 ms"), "{text}");
        assert!(text.contains("udp recibido: datagramas=1 bytes=24 errores=0 primero=120 ms ultimo=120 ms"));
        assert!(text.contains("stun peticion=2, stun respuesta ok=0"));
        assert!(text.contains("stun peticion=0, stun respuesta ok=1"));
    }

    #[test]
    fn candidates_are_counted_by_type_with_the_end_apart() {
        let s = Startup::new(true, true);
        s.sdp(
            Source::OfferSdp,
            &format!("v=0\r\nc=IN IP4 {ADDRESS}\r\na=candidate:1 1 udp 1 {ADDRESS} 5000 typ host\r\na=end-of-candidates\r\n"),
        );
        s.candidate(Source::Gathered, &format!("candidate:2 1 udp 1 {ADDRESS} 6000 typ srflx raddr 10.0.0.2 rport 1"));
        s.candidate(Source::Gathered, "candidate:broken");
        s.candidate(Source::Gathered, "");
        s.candidate(Source::Polled, "candidate:3 1 UDP 1 typ typ relay");
        let text = got(&s);
        assert!(text.contains("local en SDP: host=1 srflx=0 prflx=0 relay=0 otro=0, marca de fin: 0 ms"), "{text}");
        assert!(text.contains("local del motor: host=0 srflx=1 prflx=0 relay=0 otro=1, marca de fin: "));
        assert!(!text.contains("srflx=1 prflx=0 relay=0 otro=1, marca de fin: nunca"));
        assert!(text.contains("remoto por consulta: host=0 srflx=0 prflx=0 relay=0 otro=1, marca de fin: nunca"));
        assert!(text.contains("remoto en SDP: host=0 srflx=0 prflx=0 relay=0 otro=0, marca de fin: nunca"));
    }

    #[test]
    fn repeated_remote_answers_do_not_add_up() {
        let s = Startup::new(true, true);
        for _ in 0..3 {
            let mut r = RemoteResponse::default();
            r.note(Some("candidate:1 1 udp 1 2001:0::1 5 typ host"), false, 2);
            r.note(Some("candidate:1 1 udp 1 192.0.2.1 5 typ host"), true, 0);
            r.note(None, false, 0);
            r.note(Some("a=end-of-candidates"), false, 0);
            s.remote_response(r);
        }
        s.remote_added(true);
        s.remote_added(false);
        let text = got(&s);
        assert!(text.contains("aceptados=1 rechazados=1 sin_ipv4_util=2 derivados_teredo=2"), "{text}");
        assert!(!text.contains("remoto por consulta: host=0 srflx=0 prflx=0 relay=0 otro=0, marca de fin: nunca"));
    }

    #[test]
    fn posts_and_polls_keep_pending_errors_and_retries() {
        let s = Startup::new(true, true);
        s.post_started(3);
        assert!(got(&s).contains("enviados=1 pendiente=si ok=0"));
        s.post_settled(Post::Retry(ErrorClass::Dns));
        s.post_started(3);
        s.post_settled(Post::Ok);
        s.post_started(1);
        s.post_settled(Post::Dropped(ErrorClass::Timeout));
        for poll in [Poll::Empty, Poll::Candidates, Poll::Failed(ErrorClass::Server)] {
            s.poll_started();
            s.poll_settled(poll);
        }
        s.poll_started();
        let text = got(&s);
        assert!(text.contains(
            "enviados=3 pendiente=no ok=1 errores=2 reintentos=1 abandonados=1 candidatos_publicados=3"
        ), "{text}");
        assert!(text.contains("ultimo_error=tiempo agotado"));
        assert!(text.contains("hechas=4 pendiente=si vacias=1 con_datos=1 errores=1"));
        assert!(text.contains("ultimo_error=servidor"));
    }

    #[test]
    fn the_last_useful_peer_state_survives_the_failure() {
        let s = Startup::new(true, true);
        for name in ["New", "Connecting", "Disconnected", "Failed"] {
            s.peer(PeerState::from_name(name));
        }
        let text = got(&s);
        assert!(text.contains("peer actual: fallido"));
        assert!(text.contains("peer ultimo util: conectando"));
        assert!(text.contains("conectado: nunca"));
        assert_eq!(PeerState::from_name(SECRET), PeerState::Other);
    }

    #[test]
    fn the_first_reason_wins_and_the_file_is_written_once() {
        folder();
        let s = Startup::new(true, true);
        s.end(End::ServiceInactive);
        s.finish(End::AppStop);
        s.finish(End::PeerFailed);
        s.rtp(Media::Video);
        let text = file();
        assert_eq!(text.matches(HEAD).count(), 1);
        assert!(text.contains("fin: el servicio dijo que la sesion no esta activa"));
        assert!(text.contains("rtp video: primero=nunca paquetes=0"));
    }

    #[test]
    fn a_picture_ends_the_summary_without_a_file() {
        folder();
        let s = Startup::new(true, true);
        s.rtp(Media::Video);
        s.image();
        s.datagram(Direction::Received, &[128; 12], true, None);
        s.finish(End::PeerFailed);
        assert_eq!(file(), "");
        assert!(got(&s).contains("udp recibido: datagramas=0"));
        assert_eq!(s.closed_screen(), None, "as before once there was a picture");
        // A worker error stays closed for the whole Lab session.
        s.finish_error(End::WorkerError, ErrorClass::Other);
        assert_eq!(file(), "");
        assert_eq!(s.error_screen().unwrap().1, "La sesión WebRTC terminó por un error.");
    }

    #[test]
    fn attempts_do_not_mix_and_the_file_is_bounded() {
        folder();
        let old = Startup::new(true, true);
        let new = Startup::new(true, true);
        old.peer(PeerState::Connecting);
        new.peer(PeerState::New);
        old.post_started(1);
        new.finish(End::PeerFailed);
        old.post_settled(Post::Ok);
        old.finish(End::AppStop);
        let text = file();
        let blocks: Vec<&str> = text.split(HEAD).skip(1).collect();
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].contains("peer actual: nuevo") && blocks[0].contains("enviados=0"));
        assert!(blocks[1].contains("peer actual: conectando") && blocks[1].contains("ok=1"));
        for _ in 0..KEPT + 3 {
            Startup::new(true, true).finish(End::PeerClosed);
        }
        let text = file();
        assert_eq!(text.matches(HEAD).count(), KEPT);
        assert!(!text.contains("conectando") && text.len() as u64 <= MAX_FILE / 2);
        std::fs::write(FILE, vec![b'x'; MAX_FILE as usize + 1]).unwrap();
        Startup::new(true, true).finish(End::PeerClosed);
        assert_eq!(file().matches(HEAD).count(), 1);
        assert!(!file().contains('x') || !file().contains("xxx"));
    }

    #[test]
    fn nothing_private_reaches_the_file_or_the_screen() {
        folder();
        let s = Startup::new(true, true);
        let line = format!("candidate:9 1 udp 1 {ADDRESS} 54321 typ {SECRET} ufrag {SECRET}");
        s.sdp(Source::AnswerSdp, &format!("a=ice-pwd:{SECRET}\r\na={line}\r\n"));
        s.candidate(Source::Gathered, &line);
        s.candidate(Source::Polled, &line);
        let mut r = RemoteResponse::default();
        r.note(Some(&line), false, 0);
        s.remote_response(r);
        s.datagram(Direction::Received, SECRET.as_bytes(), true, None);
        s.peer(PeerState::from_name(SECRET));
        s.finish_error(End::WorkerError, ErrorClass::from_key(Some(SECRET)));
        let all = format!("{}{:?}{:?}{:?}", file(), s.error_line(), s.error_screen(), s.closed_screen());
        for private in [SECRET, ADDRESS, "54321", "candidate:", "ufrag", "ice-pwd"] {
            assert!(!all.contains(private), "{private} in {all}");
        }
        // Only printable ASCII words and whole numbers: no address fits.
        assert!(file().bytes().all(|b| b == b'\n' || (32..127).contains(&b)));
        assert!(!file().split(|c: char| !c.is_ascii_digit() && c != '.').any(|w| w.contains('.') && w.len() > 1));
    }

    #[test]
    fn screens_are_neutral_and_keep_their_reason() {
        folder();
        for end in [End::PeerFailed, End::PeerClosed] {
            let s = Startup::new(true, true);
            s.finish(end);
            let (key, details) = s.closed_screen().unwrap();
            assert_eq!(key, "error-webrtc-session");
            assert_eq!(error_classify::classify_error(&details), None, "{details}");
            assert!(details.contains(FILE) && !details.contains("onsol"));
        }
        for class in ErrorClass::ALL {
            let s = Startup::new(true, true);
            s.finish_error(End::WorkerError, *class);
            let (key, details) = s.error_screen().unwrap();
            assert_eq!(ErrorClass::from_key(Some(key)), *class);
            assert_eq!(error_classify::classify_error(&details), None, "{details}");
        }
    }

    #[test]
    fn a_file_that_cannot_be_written_is_said_so() {
        folder();
        let _ = std::fs::remove_dir_all("ux0:data");
        std::fs::write("ux0:data", "").unwrap();
        let s = Startup::new(true, true);
        s.finish(End::PeerFailed);
        std::fs::remove_file("ux0:data").unwrap();
        let (_, details) = s.closed_screen().unwrap();
        assert!(details.contains("No se pudo guardar") && !details.contains(FILE));
    }
}
