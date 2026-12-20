//! Stand-ins for the crates behind the RTC path, just enough to compile the
//! production files on a host with `rustc` alone. Nothing here is a protocol
//! implementation: the fake peer hands over packets as they come.
#![allow(clippy::all)]
use std::any::Any;
use std::collections::VecDeque;
use std::fmt;
use std::net::SocketAddr;
use std::ops::Deref;
use std::time::Instant;

// ---- anyhow ----------------------------------------------------------------
pub struct Error(String);
pub type Result<T, E = Error> = std::result::Result<T, E>;
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl<E: std::error::Error> From<E> for Error {
    fn from(e: E) -> Self {
        Self(e.to_string())
    }
}
impl Error {
    pub fn msg(text: impl fmt::Display) -> Self {
        Self(text.to_string())
    }
    /// Only a timeout keeps its type here, recognized by tokio's text.
    pub fn is<E: 'static>(&self) -> bool {
        use std::any::TypeId;
        TypeId::of::<E>() == TypeId::of::<time::error::Elapsed>() && self.0.contains("deadline has elapsed")
    }
    /// One cause, itself, which also plays `reqwest::Error`.
    pub fn chain(&self) -> impl Iterator<Item = &Self> {
        std::iter::once(self)
    }
    pub fn downcast_ref<E: 'static>(&self) -> Option<&E> {
        (self as &dyn Any).downcast_ref()
    }
    pub fn is_connect(&self) -> bool {
        self.0.contains("error connecting")
    }
}
#[macro_export]
macro_rules! anyhow {
    ($($arg:tt)*) => { $crate::Error::msg(format!($($arg)*)) };
}
#[macro_export]
macro_rules! bail {
    ($($arg:tt)*) => { return Err($crate::Error::msg(format!($($arg)*))) };
}
pub trait Context<T> {
    fn context<C: fmt::Display>(self, c: C) -> Result<T>;
    fn with_context<C: fmt::Display>(self, c: impl FnOnce() -> C) -> Result<T>;
}
impl<T, E: fmt::Display> Context<T> for std::result::Result<T, E> {
    fn context<C: fmt::Display>(self, c: C) -> Result<T> {
        self.map_err(|e| Error(format!("{c}: {e}")))
    }
    fn with_context<C: fmt::Display>(self, c: impl FnOnce() -> C) -> Result<T> {
        self.map_err(|e| Error(format!("{}: {e}", c())))
    }
}
impl<T> Context<T> for Option<T> {
    fn context<C: fmt::Display>(self, c: C) -> Result<T> {
        self.ok_or_else(|| Error::msg(c))
    }
    fn with_context<C: fmt::Display>(self, c: impl FnOnce() -> C) -> Result<T> {
        self.ok_or_else(|| Error::msg(c()))
    }
}

// ---- bytes -----------------------------------------------------------------
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Bytes(std::sync::Arc<Vec<u8>>);
impl Bytes {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn copy_from_slice(data: &[u8]) -> Self {
        data.to_vec().into()
    }
    pub fn from_static(data: &'static [u8]) -> Self {
        data.to_vec().into()
    }
}
impl From<Vec<u8>> for Bytes {
    fn from(v: Vec<u8>) -> Self {
        Self(v.into())
    }
}
impl Deref for Bytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}
impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x?}", &self.0[..])
    }
}
#[derive(Clone, Default, Debug)]
pub struct BytesMut(Vec<u8>);
impl From<&[u8]> for BytesMut {
    fn from(v: &[u8]) -> Self {
        Self(v.to_vec())
    }
}
impl Deref for BytesMut {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

// ---- tokio -----------------------------------------------------------------
pub mod net {
    use super::*;
    #[derive(Default)]
    pub struct UdpSocket {
        pub sent: std::sync::Mutex<Vec<Vec<u8>>>,
        pub fail: std::sync::atomic::AtomicBool,
    }
    impl UdpSocket {
        pub fn from_std(_: std::net::UdpSocket) -> std::io::Result<Self> {
            Ok(Self::default())
        }
        pub async fn send_to(&self, data: &[u8], _: SocketAddr) -> std::io::Result<usize> {
            if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(std::io::Error::other("refused"));
            }
            self.sent.lock().unwrap().push(data.to_vec());
            Ok(data.len())
        }
        pub async fn readable(&self) -> std::io::Result<()> {
            Ok(())
        }
    }
}
pub mod sync {
    #[derive(Default)]
    pub struct Notify;
    impl Notify {
        pub fn new() -> Self {
            Self
        }
        pub fn notify_one(&self) {}
        pub async fn notified(&self) {}
    }
}
/// Polled by `is_finished`, so a test decides when a job is done.
pub mod task {
    use std::{cell::RefCell, pin::Pin, task::*};
    enum Job<T> {
        Running(Pin<Box<dyn Future<Output = T>>>),
        Done(Option<T>),
    }
    pub struct JoinHandle<T>(RefCell<Job<T>>);
    impl<T> JoinHandle<T> {
        pub fn is_finished(&self) -> bool {
            let mut job = self.0.borrow_mut();
            if let Job::Running(future) = &mut *job {
                match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                    Poll::Ready(value) => *job = Job::Done(Some(value)),
                    Poll::Pending => return false,
                }
            }
            true
        }
        pub fn abort(&self) {}
    }
    impl<T> Unpin for JoinHandle<T> {}
    impl<T> Future for JoinHandle<T> {
        type Output = Result<T, std::io::Error>;
        fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output> {
            if !self.is_finished() {
                return Poll::Pending;
            }
            let Job::Done(value) = &mut *self.0.borrow_mut() else { unreachable!() };
            Poll::Ready(Ok(value.take().unwrap()))
        }
    }
    pub fn spawn<T>(future: impl Future<Output = T> + 'static) -> JoinHandle<T> {
        JoinHandle(RefCell::new(Job::Running(Box::pin(future))))
    }
}
pub use task::spawn;
pub mod time {
    pub mod error {
        #[derive(Debug)]
        pub struct Elapsed;
        impl std::fmt::Display for Elapsed {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("deadline has elapsed")
            }
        }
    }
    pub async fn sleep(_: std::time::Duration) {}
    pub async fn timeout<T>(
        _: std::time::Duration,
        f: impl Future<Output = T>,
    ) -> std::result::Result<T, error::Elapsed> {
        Ok(f.await)
    }
}
pub mod runtime {
    pub struct Builder;
    pub struct Runtime;
    impl Builder {
        pub fn new_current_thread() -> Self {
            Self
        }
        pub fn enable_all(&mut self) -> &mut Self {
            self
        }
        pub fn build(&mut self) -> std::io::Result<Runtime> {
            Ok(Runtime)
        }
    }
    impl Runtime {
        pub fn block_on<T>(&self, f: impl Future<Output = T>) -> T {
            super::block_on(f)
        }
    }
}
/// Checks that every branch type-checks; runs none of them.
#[macro_export]
macro_rules! select {
    ($($name:pat = $future:expr => $body:block $(,)?)*) => {
        if false { $(let $name = $future.await; $body;)* }
    };
}
pub fn block_on<T>(f: impl Future<Output = T>) -> T {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

// ---- h264_reader: start codes, NAL types, and a test-only SPS whose three
// bytes after the header are width/16, height/16 and "complete" ----------------
pub mod nal {
    #[derive(PartialEq, Eq)]
    pub enum UnitType {
        SliceLayerWithoutPartitioningIdr,
        SeqParameterSet,
        Other,
    }
    pub struct NalHeader(pub u8);
    impl NalHeader {
        pub fn nal_unit_type(&self) -> UnitType {
            match self.0 & 31 {
                5 => UnitType::SliceLayerWithoutPartitioningIdr,
                7 => UnitType::SeqParameterSet,
                _ => UnitType::Other,
            }
        }
    }
    pub struct RefNal<'a>(pub &'a [u8]);
    pub trait Nal {
        fn header(&self) -> Result<NalHeader, ()>;
        fn is_complete(&self) -> bool;
        fn rbsp_bits(&self) -> Vec<u8>;
    }
    impl Nal for RefNal<'_> {
        fn header(&self) -> Result<NalHeader, ()> {
            self.0.first().map(|b| NalHeader(*b)).ok_or(())
        }
        fn is_complete(&self) -> bool {
            true
        }
        fn rbsp_bits(&self) -> Vec<u8> {
            self.0[1..].to_vec()
        }
    }
    pub mod sps {
        pub struct Colour {
            pub matrix_coefficients: u8,
        }
        pub struct Signal {
            pub colour_description: Option<Colour>,
        }
        pub struct Vui {
            pub video_signal_type: Option<Signal>,
        }
        pub struct SeqParameterSet {
            size: (u32, u32),
            pub vui_parameters: Option<Vui>,
        }
        impl SeqParameterSet {
            pub fn from_bits(bits: Vec<u8>) -> Result<Self, ()> {
                let [w, h, ..] = bits[..] else { return Err(()) };
                let size = (u32::from(w) * 16, u32::from(h) * 16);
                Ok(Self { size, vui_parameters: None })
            }
            pub fn pixel_dimensions(&self) -> Result<(u32, u32), ()> {
                Ok(self.size)
            }
        }
    }
}
pub mod push {
    pub enum NalInterest {
        Ignore,
        Buffer,
    }
}
pub mod annexb {
    use super::{nal::RefNal, push::NalInterest};
    pub struct AnnexBReader<F>(F);
    impl<F: FnMut(RefNal<'_>) -> NalInterest> AnnexBReader<F> {
        pub fn accumulate(f: F) -> Self {
            Self(f)
        }
        pub fn push(&mut self, mut data: &[u8]) {
            while let Some(at) = data.windows(3).position(|w| w == [0, 0, 1]) {
                data = &data[at + 3..];
                let end = data.windows(3).position(|w| w == [0, 0, 1]).unwrap_or(data.len());
                (self.0)(RefNal(&data[..end]));
            }
        }
        pub fn reset(&mut self) {}
    }
}

// ---- rtcp ------------------------------------------------------------------
pub trait RtcpPacket: Any {
    fn as_any(&self) -> &dyn Any;
}
impl<T: Any> RtcpPacket for T {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
pub use RtcpPacket as Packet;
pub mod reception_report {
    #[derive(Debug, Default, Clone, PartialEq)]
    pub struct ReceptionReport {
        pub ssrc: u32,
        pub fraction_lost: u8,
        pub total_lost: u32,
        pub last_sequence_number: u32,
        pub jitter: u32,
        pub last_sender_report: u32,
        pub delay: u32,
    }
}
pub mod receiver_report {
    #[derive(Default)]
    pub struct ReceiverReport {
        pub ssrc: u32,
        pub reports: Vec<super::reception_report::ReceptionReport>,
        pub profile_extensions: Vec<u8>,
    }
}
pub mod source_description {
    pub enum SdesType {
        SdesCname,
    }
    pub struct SourceDescriptionItem {
        pub sdes_type: SdesType,
        pub text: super::Bytes,
    }
    pub struct SourceDescriptionChunk {
        pub source: u32,
        pub items: Vec<SourceDescriptionItem>,
    }
    pub struct SourceDescription {
        pub chunks: Vec<SourceDescriptionChunk>,
    }
}
pub mod payload_feedbacks {
    pub mod picture_loss_indication {
        pub struct PictureLossIndication {
            pub sender_ssrc: u32,
            pub media_ssrc: u32,
        }
    }
}
pub mod transport_feedbacks {
    pub mod transport_layer_nack {
        #[derive(Clone, Debug, PartialEq)]
        pub struct NackPair {
            pub packet_id: u16,
            pub lost_packets: u16,
        }
        #[derive(Clone, Debug)]
        pub struct TransportLayerNack {
            pub sender_ssrc: u32,
            pub media_ssrc: u32,
            pub nacks: Vec<NackPair>,
        }
    }
    pub mod transport_layer_cc {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        pub enum SymbolTypeTcc {
            #[default]
            PacketNotReceived,
            PacketReceivedSmallDelta,
            PacketReceivedLargeDelta,
        }
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        pub enum StatusChunkTypeTcc {
            #[default]
            RunLengthChunk,
            StatusVectorChunk,
        }
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        pub enum SymbolSizeTypeTcc {
            #[default]
            OneBit,
            TwoBit,
        }
        #[derive(Clone, Debug, PartialEq)]
        pub struct RunLengthChunk {
            pub type_tcc: StatusChunkTypeTcc,
            pub packet_status_symbol: SymbolTypeTcc,
            pub run_length: u16,
        }
        #[derive(Clone, Debug, PartialEq)]
        pub struct StatusVectorChunk {
            pub type_tcc: StatusChunkTypeTcc,
            pub symbol_size: SymbolSizeTypeTcc,
            pub symbol_list: Vec<SymbolTypeTcc>,
        }
        #[derive(Clone, Debug, PartialEq)]
        pub enum PacketStatusChunk {
            RunLengthChunk(RunLengthChunk),
            StatusVectorChunk(StatusVectorChunk),
        }
        #[derive(Clone, Debug, PartialEq)]
        pub struct RecvDelta {
            pub type_tcc_packet: SymbolTypeTcc,
            pub delta: i64,
        }
        #[derive(Clone, Debug)]
        pub struct TransportLayerCc {
            pub sender_ssrc: u32,
            pub media_ssrc: u32,
            pub base_sequence_number: u16,
            pub packet_status_count: u16,
            pub reference_time: u32,
            pub fb_pkt_count: u8,
            pub packet_chunks: Vec<PacketStatusChunk>,
            pub recv_deltas: Vec<RecvDelta>,
        }
    }
}
/// RFC 4585 generic NACK only, for media.rs `nack_tests`.
pub mod packet {
    use super::{RtcpPacket, transport_feedbacks::transport_layer_nack::*};
    pub fn marshal(packets: &[Box<dyn RtcpPacket>]) -> Result<Vec<u8>, ()> {
        let mut out = Vec::new();
        for packet in packets {
            let nack = (**packet).as_any().downcast_ref::<TransportLayerNack>().ok_or(())?;
            out.extend([0x81, 205]);
            out.extend((2 + nack.nacks.len() as u16).to_be_bytes());
            out.extend(nack.sender_ssrc.to_be_bytes());
            out.extend(nack.media_ssrc.to_be_bytes());
            for pair in &nack.nacks {
                out.extend(pair.packet_id.to_be_bytes());
                out.extend(pair.lost_packets.to_be_bytes());
            }
        }
        Ok(out)
    }
    pub fn unmarshal(data: &mut &[u8]) -> Result<Vec<Box<dyn RtcpPacket>>, ()> {
        let word = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        let nacks = data[12..]
            .chunks(4)
            .map(|c| NackPair {
                packet_id: u16::from_be_bytes([c[0], c[1]]),
                lost_packets: u16::from_be_bytes([c[2], c[3]]),
            })
            .collect();
        Ok(vec![Box::new(TransportLayerNack { sender_ssrc: word(4), media_ssrc: word(8), nacks })])
    }
}

// ---- rtc_media -------------------------------------------------------------
#[derive(Debug)]
pub struct Sample {
    pub data: Bytes,
    pub packet_timestamp: u32,
    pub prev_dropped_packets: u16,
    pub prev_padding_packets: u16,
}
pub mod io {
    /// The reorder buffer of rtc-media 0.20.0-rc.2 for Opus, where each packet
    /// is a whole sample: same releases, same order, same dropped counts.
    /// tools/audio_host.rs compares it with the original.
    pub mod sample_builder {
        use crate::stubs::{Sample, rtp};
        use std::cmp::Ordering::{self, *};
        use std::collections::HashMap;
        /// Sequence numbers from `.0` up to, not including, `.1`.
        #[derive(Clone, Copy, Default)]
        struct Span(u16, u16);
        impl Span {
            fn empty(self) -> bool {
                self.0 == self.1
            }
            /// Where a sequence number falls: before, inside (Equal) or after.
            fn side(self, seq: u16) -> Option<Ordering> {
                let inside = seq.wrapping_sub(self.0) < self.1.wrapping_sub(self.0);
                Some(match (self.empty(), inside) {
                    (true, _) => return None,
                    (_, true) => Equal,
                    _ if self.0.wrapping_sub(seq) <= seq.wrapping_sub(self.1) => Less,
                    _ => Greater,
                })
            }
        }
        pub struct SampleBuilder<T> {
            max_late: u16,
            max_units: u32,
            rate: u32,
            buffer: HashMap<u16, rtp::Packet>,
            filled: Span,
            active: Span,
            ready: std::collections::VecDeque<Sample>,
            dropped: u16,
            kind: std::marker::PhantomData<T>,
        }
        impl<T> SampleBuilder<T> {
            pub fn new(max_late: u16, _: T, rate: u32) -> Self {
                Self {
                    max_late,
                    max_units: 0,
                    rate,
                    buffer: HashMap::new(),
                    filled: Span::default(),
                    active: Span::default(),
                    ready: Default::default(),
                    dropped: 0,
                    kind: std::marker::PhantomData,
                }
            }
            pub fn with_max_time_delay(mut self, delay: std::time::Duration) -> Self {
                self.max_units = (u128::from(self.rate) * delay.as_millis() / 1_000) as u32;
                self
            }
            fn too_old(&self) -> bool {
                let len = self.filled.1.wrapping_sub(self.filled.0);
                let ts = |i: u16| self.buffer.get(&self.filled.0.wrapping_add(i)).map(|p| p.header.timestamp);
                let (first, last) = ((0..len).find_map(ts), (1..len).rev().find_map(ts));
                let Some((first, last)) = first.zip(last) else { return false };
                self.max_units != 0 && last.wrapping_sub(first) > self.max_units
            }
            fn skip_head(&mut self) {
                self.buffer.remove(&self.filled.0);
                self.filled.0 = self.filled.0.wrapping_add(1);
            }
            fn purge_consumed(&mut self) {
                if !self.filled.empty() && self.active.side(self.filled.0) == Some(Less) {
                    self.skip_head();
                }
            }
            pub fn push(&mut self, packet: rtp::Packet) {
                let seq = packet.header.sequence_number;
                self.buffer.insert(seq, packet);
                match self.filled.side(seq) {
                    None => self.filled = Span(seq, seq.wrapping_add(1)),
                    Some(Less) => self.filled.0 = seq,
                    Some(Greater) => self.filled.1 = seq.wrapping_add(1),
                    Some(Equal) => {}
                }
                self.purge_consumed();
                while !self.filled.empty() && (self.too_old() || self.count() > self.max_late) {
                    if self.active.empty() {
                        self.active = self.filled;
                    }
                    if !self.active.empty() && self.active.0 == self.filled.0 {
                        if self.build(true) {
                            continue;
                        }
                        self.dropped += 1;
                        self.active.0 = self.active.0.wrapping_add(1);
                    }
                    self.skip_head();
                }
            }
            fn count(&self) -> u16 {
                let n = self.filled.0.wrapping_sub(self.filled.1);
                n.min(n.wrapping_neg())
            }
            fn build(&mut self, purging: bool) -> bool {
                if self.active.empty() {
                    self.active = self.filled;
                }
                if self.active.empty() {
                    return false;
                }
                if self.filled.side(self.active.1) == Some(Equal) {
                    self.active.1 = self.filled.1;
                }
                let seq = self.active.0;
                let after = seq.wrapping_add(1);
                let Some(packet) = self.buffer.get(&seq) else { return false };
                if !purging && !self.buffer.contains_key(&after) {
                    return false;
                }
                self.active.0 = after;
                if packet.payload.is_empty() {
                    return false;
                }
                self.ready.push_back(Sample {
                    data: packet.payload.clone(),
                    packet_timestamp: packet.header.timestamp,
                    prev_dropped_packets: std::mem::take(&mut self.dropped),
                    prev_padding_packets: 0,
                });
                if !self.filled.empty() && matches!(Span(seq, after).side(self.filled.0), Some(Less | Equal)) {
                    self.skip_head();
                }
                self.purge_consumed();
                true
            }
            pub fn pop(&mut self) -> Option<Sample> {
                self.build(false);
                self.ready.pop_front()
            }
        }
    }
}

// ---- rtc -------------------------------------------------------------------
pub mod rtp {
    use super::Bytes;
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Extension {
        pub id: u8,
        pub payload: Bytes,
    }
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Header {
        pub marker: bool,
        pub payload_type: u8,
        pub sequence_number: u16,
        pub timestamp: u32,
        pub ssrc: u32,
        pub extensions: Vec<Extension>,
    }
    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct Packet {
        pub header: Header,
        pub payload: Bytes,
    }
    pub mod packetizer {
        pub trait Depacketizer {
            fn depacketize(&mut self, packet: &super::Bytes) -> Result<super::Bytes, ()>;
            fn is_partition_head(&self, payload: &super::Bytes) -> bool;
        }
    }
    pub mod codec {
        pub mod opus {
            pub struct OpusPacket;
        }
        /// RFC 6184 depacketizer for the differential oracle in rtp_tests.rs,
        /// written from the RFC and the rules quoted in assembler.rs.
        pub mod h264 {
            use super::super::{Bytes, packetizer::Depacketizer};
            #[derive(Default)]
            pub struct H264Packet {
                fragments: Option<Vec<u8>>,
            }
            impl Depacketizer for H264Packet {
                fn depacketize(&mut self, p: &Bytes) -> Result<Bytes, ()> {
                    const START: [u8; 4] = [0, 0, 0, 1];
                    if p.len() <= 1 || (p.len() == 2 && p[0] & 31 != 9) {
                        return Err(());
                    }
                    let mut out = Vec::new();
                    match p[0] & 31 {
                        1..=23 => {
                            out.extend(START);
                            out.extend_from_slice(p);
                        }
                        24 => {
                            let mut rest = &p[1..];
                            while !rest.is_empty() {
                                let (size, tail) = rest.split_first_chunk::<2>().ok_or(())?;
                                let size = usize::from(u16::from_be_bytes(*size));
                                out.extend(START);
                                out.extend_from_slice(tail.get(..size).ok_or(())?);
                                rest = &tail[size..];
                            }
                        }
                        28 => {
                            let body = self.fragments.get_or_insert_default();
                            body.extend_from_slice(&p[2..]);
                            if p[1] & 0x40 != 0 {
                                out.extend(START);
                                out.push((p[0] & 0x60) | (p[1] & 31));
                                out.append(&mut self.fragments.take().unwrap());
                            }
                        }
                        _ => return Err(()),
                    }
                    Ok(out.into())
                }
                fn is_partition_head(&self, p: &Bytes) -> bool {
                    p.len() >= 2 && (!matches!(p[0] & 31, 28 | 29) || p[1] & 0x80 != 0)
                }
            }
        }
    }
}
pub mod sansio {
    pub trait Protocol {}
}
pub mod shared {
    use super::*;
    pub enum TransportProtocol {
        UDP,
    }
    pub struct TransportContext {
        pub local_addr: SocketAddr,
        pub peer_addr: SocketAddr,
        pub ecn: Option<()>,
        pub transport_protocol: TransportProtocol,
    }
    pub struct TaggedBytesMut {
        pub now: Instant,
        pub transport: TransportContext,
        pub message: BytesMut,
    }
}
pub mod data_channel {
    pub type RTCDataChannelId = u16;
}
pub mod media_stream {
    pub type MediaStreamTrackId = String;
}
pub mod rtp_transceiver {
    pub type RTCRtpReceiverId = u32;
    pub mod rtp_sender {
        #[derive(PartialEq)]
        pub enum RtpCodecKind {
            Audio,
            Video,
        }
    }
}
pub mod statistics {
    pub enum StatsSelector {
        None,
    }
    pub mod stats {
        pub enum RTCStatsType {
            RemoteOutboundRTP,
        }
    }
    pub mod report {
        pub struct RemoteOutbound {
            pub reports_sent: u64,
        }
        pub enum RTCStatsReportEntry {
            RemoteOutboundRtp(RemoteOutbound),
            Other,
        }
    }
}
pub mod peer_connection {
    pub mod state {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum RTCPeerConnectionState {
            New,
            Connected,
            Disconnected,
            Closed,
            Failed,
        }
    }
    pub mod transport {
        #[derive(Default, Clone)]
        pub struct RTCIceCandidateInit {
            pub candidate: String,
            pub sdp_mid: Option<String>,
            pub sdp_mline_index: Option<u16>,
            pub username_fragment: Option<String>,
            pub url: Option<String>,
        }
    }
    pub mod sdp {
        #[derive(Clone, Default)]
        pub struct RTCSessionDescription {
            pub sdp: String,
        }
        impl RTCSessionDescription {
            pub fn answer(sdp: String) -> Result<Self, std::io::Error> {
                Ok(Self { sdp })
            }
        }
    }
    pub mod message {
        use crate::stubs::{Bytes, data_channel::RTCDataChannelId, media_stream::MediaStreamTrackId, rtp};
        pub struct DataChannelMessage {
            pub data: Bytes,
        }
        pub enum RTCMessage {
            RtpPacket(MediaStreamTrackId, rtp::Packet),
            DataChannelMessage(RTCDataChannelId, DataChannelMessage),
            Other,
        }
    }
    pub mod event {
        use super::{state::RTCPeerConnectionState, transport::RTCIceCandidateInit};
        use crate::stubs::{data_channel::RTCDataChannelId, media_stream::MediaStreamTrackId};
        pub struct Candidate(pub String);
        impl Candidate {
            pub fn to_json(&self) -> Result<RTCIceCandidateInit, ()> {
                Ok(RTCIceCandidateInit { candidate: self.0.clone(), ..Default::default() })
            }
        }
        pub struct IceEvent {
            pub candidate: Candidate,
        }
        pub struct IceError {
            pub address: String,
            pub port: u16,
            pub url: String,
            pub error_code: u16,
            pub error_text: String,
        }
        pub struct OpenTrack {
            pub track_id: MediaStreamTrackId,
            pub receiver_id: u32,
            pub ssrc: u32,
        }
        pub enum RTCTrackEvent {
            OnOpen(OpenTrack),
            Other,
        }
        pub enum RTCDataChannelEvent {
            OnOpen(RTCDataChannelId),
            Other,
        }
        pub enum RTCPeerConnectionEvent {
            OnConnectionStateChangeEvent(RTCPeerConnectionState),
            OnIceCandidateEvent(IceEvent),
            OnIceCandidateErrorEvent(IceError),
            OnTrack(RTCTrackEvent),
            OnDataChannel(RTCDataChannelEvent),
            Other,
        }
    }
}

// ---- the fake peer ---------------------------------------------------------
use peer_connection::{event::*, message::RTCMessage, sdp::RTCSessionDescription, transport::RTCIceCandidateInit};
use rtp_transceiver::rtp_sender::RtpCodecKind;

pub struct Outgoing {
    pub message: Vec<u8>,
    pub transport: shared::TransportContext,
}
/// "Decrypts" a datagram by parsing its RTP header; RTCP is logged and queued.
#[derive(Default)]
pub struct Peer {
    pub events: VecDeque<RTCPeerConnectionEvent>,
    pub incoming: VecDeque<RTCMessage>,
    pub outgoing: VecDeque<Outgoing>,
    /// Cost of one `handle_read`.
    pub read_cost: std::time::Duration,
    pub deadline: Option<Instant>,
    pub timeouts: Vec<Instant>,
    pub plis: Vec<Instant>,
    pub refuse_pli: bool,
    pub nacked: Vec<u16>,
    pub offer: String,
}
pub const VIDEO_SSRC: u32 = 7;
pub const VIDEO_TRACK: &str = "video";
pub const AUDIO_TRACK: &str = "audio";
pub const AUDIO_PT: u8 = 111;

impl Peer {
    pub fn handle_read(&mut self, read: shared::TaggedBytesMut) -> Result<()> {
        let from = Instant::now();
        while from.elapsed() < self.read_cost {}
        let d = &read.message[..];
        if d.len() < 12 {
            return Ok(());
        }
        let header = rtp::Header {
            marker: d[1] & 128 != 0,
            payload_type: d[1] & 127,
            sequence_number: u16::from_be_bytes([d[2], d[3]]),
            timestamp: u32::from_be_bytes(d[4..8].try_into().unwrap()),
            ssrc: VIDEO_SSRC,
            extensions: Vec::new(),
        };
        let packet = rtp::Packet { header, payload: Bytes::copy_from_slice(&d[12..]) };
        let track = if packet.header.payload_type == AUDIO_PT { AUDIO_TRACK } else { VIDEO_TRACK };
        self.incoming.push_back(RTCMessage::RtpPacket(track.to_owned(), packet));
        Ok(())
    }
    pub fn poll_read(&mut self) -> Option<RTCMessage> {
        self.incoming.pop_front()
    }
    pub fn poll_event(&mut self) -> Option<RTCPeerConnectionEvent> {
        self.events.pop_front()
    }
    pub fn poll_write(&mut self) -> Option<Outgoing> {
        self.outgoing.pop_front()
    }
    pub fn poll_timeout(&mut self) -> Option<Instant> {
        self.deadline
    }
    pub fn handle_timeout(&mut self, now: Instant) -> Result<()> {
        self.timeouts.push(now);
        self.deadline = None;
        Ok(())
    }
    pub fn rtp_receiver(&mut self, id: u32) -> Option<Receiver<'_>> {
        Some(Receiver(self, id))
    }
    pub fn create_offer(&mut self, _: Option<()>) -> Result<RTCSessionDescription> {
        Ok(RTCSessionDescription { sdp: self.offer.clone() })
    }
    pub fn set_local_description(&mut self, _: RTCSessionDescription) -> Result<()> {
        Ok(())
    }
    pub fn set_remote_description(&mut self, _: RTCSessionDescription) -> Result<()> {
        Ok(())
    }
    pub fn add_remote_candidate(&mut self, _: RTCIceCandidateInit) -> Result<()> {
        Ok(())
    }
    pub fn close(&mut self) -> Result<()> {
        Ok(())
    }
    pub fn get_stats(&mut self, _: Instant, _: statistics::StatsSelector) -> Stats {
        Stats
    }
}
pub struct Receiver<'a>(&'a mut Peer, u32);
pub struct Track(u32);
pub const AUDIO_RECEIVER: u32 = 2;
impl Track {
    pub fn kind(&self) -> RtpCodecKind {
        if self.0 == AUDIO_RECEIVER { RtpCodecKind::Audio } else { RtpCodecKind::Video }
    }
}
impl Receiver<'_> {
    pub fn track(&self) -> Track {
        Track(self.1)
    }
    pub fn write_rtcp(&mut self, packets: Vec<Box<dyn RtcpPacket>>) -> Result<()> {
        use payload_feedbacks::picture_loss_indication::PictureLossIndication;
        use transport_feedbacks::transport_layer_nack::TransportLayerNack;
        for packet in &packets {
            let any = (**packet).as_any();
            let head = if any.is::<PictureLossIndication>() {
                if self.0.refuse_pli {
                    return Err(Error("refused".to_owned()));
                }
                self.0.plis.push(Instant::now());
                [0x81, 206]
            } else if let Some(nack) = any.downcast_ref::<TransportLayerNack>() {
                for pair in &nack.nacks {
                    let more = (0..16).filter(|i| pair.lost_packets & (1 << i) != 0);
                    self.0.nacked.push(pair.packet_id);
                    self.0.nacked.extend(more.map(|i| pair.packet_id.wrapping_add(i + 1)));
                }
                [0x81, 205]
            } else {
                continue;
            };
            let address = "127.0.0.1:9".parse().unwrap();
            self.0.outgoing.push_back(Outgoing {
                message: head.to_vec(),
                transport: shared::TransportContext {
                    local_addr: address,
                    peer_addr: address,
                    ecn: None,
                    transport_protocol: shared::TransportProtocol::UDP,
                },
            });
        }
        Ok(())
    }
}
#[derive(Default)]
pub struct InboundRtp {
    pub received_rtp_stream_stats: ReceivedRtp,
    pub retransmitted_packets_received: u64,
}
#[derive(Default)]
pub struct ReceivedRtp {
    pub rtp_stream_stats: StreamStats,
}
pub struct StreamStats {
    pub kind: RtpCodecKind,
}
impl Default for StreamStats {
    fn default() -> Self {
        Self { kind: RtpCodecKind::Video }
    }
}
pub struct TransportStats {
    pub srtp_cipher: String,
}
pub struct Stats;
impl Stats {
    pub fn transport(&self) -> Option<TransportStats> {
        None
    }
    pub fn iter_by_type(
        &self,
        _: statistics::stats::RTCStatsType,
    ) -> impl Iterator<Item = &statistics::report::RTCStatsReportEntry> {
        [].into_iter()
    }
    pub fn inbound_rtp_streams(&self) -> impl Iterator<Item = InboundRtp> {
        [].into_iter()
    }
}
