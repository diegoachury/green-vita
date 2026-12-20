use super::{ice, service::Batch};
use crate::api::streaming::rtc::peer::FeedbackPeer as RTCPeerConnection;
use crate::pipeline::startup::{Direction, Discovery, Startup};
use crate::streaming::video::metrics::METRICS;
use anyhow::{Context, Result};
use bytes::BytesMut;
use rtc::sansio::Protocol;
use rtc::shared::{TaggedBytesMut, TransportContext, TransportProtocol};
use std::net::{SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

/// A datagram captured by the dedicated receive thread together with its true
/// wire-arrival instant.
struct CapturedDatagram {
    data: BytesMut,
    peer_addr: SocketAddr,
    at: Instant,
    /// µs since RX_CLOCK at capture (true wire arrival) — feeds TWCC stamps.
    at_us: u64,
}

/// Per-session counters shared with the receiver's 1 Hz log.
#[derive(Default)]
pub(super) struct LinkStats {
    pub packet_gap_ms: AtomicU32,
    pub sent_bytes: AtomicU32,
    pub received_bytes: AtomicU32,
    pub offered_bytes: AtomicU32,
    pub discarded: AtomicU32,
    pub queue_max_us: AtomicU32,
    pub limit: AtomicU32,
    pub elapsed_ms: AtomicU32,
    pub feedback_errors: AtomicU32,
}

/// UDP/ICE transport shared by WebRTC streaming providers.
pub(crate) struct RtcTransport {
    pub(crate) socket: UdpSocket,
    local_addr: SocketAddr,
    datagrams: Receiver<CapturedDatagram>,
    stop_rx: Arc<AtomicBool>,
    pub(super) arrivals: crate::pipeline::arrivals::Arrivals,
    pub(super) stats: Arc<LinkStats>,
    /// Every datagram captured before this instant has been read: the arrival of
    /// the last one, or the moment the channel was found empty.
    pub(super) seen: Instant,
    /// xHome Lab: start-up summary of this attempt. Does nothing elsewhere.
    pub(super) startup: Startup,
}

/// How the STUN query went, without its address or its error text.
pub(super) fn discovery(found: &Result<Option<SocketAddr>>) -> Discovery {
    match found {
        Ok(Some(_)) => Discovery::Usable,
        Ok(None) => Discovery::Unusable,
        Err(error) if error.is::<tokio::time::error::Elapsed>() => Discovery::Silent,
        Err(_) => Discovery::Error,
    }
}

/// Notes one read of the socket as it comes, before the FIFO and the Lab
/// limiter: what the session never gets to handle was still received.
pub(super) fn observed(
    startup: &Startup,
    read: std::io::Result<(usize, SocketAddr)>,
    buffer: &[u8],
) -> std::io::Result<(usize, SocketAddr)> {
    match &read {
        Ok((n, _)) => startup.datagram(Direction::Received, &buffer[..*n], true, None),
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {}
        // The receive thread stops here.
        Err(_) => startup.datagram(Direction::Received, &[], false, None),
    }
    read
}

impl Drop for RtcTransport {
    fn drop(&mut self) {
        // A silent UDP peer will never trigger a failing tx.send. Quit even
        // when recv_from returns WouldBlock forever after disconnect.
        self.stop_rx.store(true, Ordering::Release);
        // Dropping datagrams also wakes a sender blocked on a full channel.
    }
}

impl RtcTransport {
    pub(crate) async fn bind(
        peer: &mut RTCPeerConnection,
        stun_server: &str,
        route_probe: &str,
        lab_kbps: u32,
        startup: &Startup,
    ) -> Result<Self> {
        let std_socket = StdUdpSocket::bind("0.0.0.0:0")
            .context("failed to bind UDP socket for WebRTC transport")?;
        std_socket
            .set_nonblocking(true)
            .context("failed to set UDP socket non-blocking")?;
        // Perf-plan stage 0 probe + stage 4 re-test (buffer only). The probe
        // reports the kernel's default UDP receive buffer; stage 4 then raises
        // it to 512 packets with a step-down ladder.
        //
        // History: stage 4 (2026-11-25) raised the buffer to 294 912 B AND
        // lowered the RX thread priority to 64. Device A/B on 2026-11-26 showed
        // that combination adds standing latency the CSV cannot see (0.3.2 with
        // the 124 800 B default: no accumulation; 0.3.3 with 294 912 B: ~1 s
        // within a minute), so both were reverted (4ba69db). That A/B only
        // disproved the buffer as a cause of ACCUMULATION; the stage's actual
        // target -- damage in busy sessions -- was never tested. This re-test
        // changes the buffer alone and keeps the RX thread at its default
        // priority, so the two effects stay separable.
        #[cfg(target_os = "vita")]
        {
            use std::os::fd::AsRawFd;
            unsafe extern "C" {
                fn getsockopt(
                    fd: i32,
                    level: i32,
                    optname: i32,
                    optval: *mut std::ffi::c_void,
                    optlen: *mut u32,
                ) -> i32;
                // C signature: socklen_t is passed BY VALUE for setsockopt
                // (getsockopt takes a pointer).
                fn setsockopt(
                    fd: i32,
                    level: i32,
                    optname: i32,
                    optval: *const std::ffi::c_void,
                    optlen: u32,
                ) -> i32;
            }
            let level = vitasdk_sys::SCE_NET_SOL_SOCKET as i32;
            let optname = vitasdk_sys::SCE_NET_SO_RCVBUF as i32;
            let fd = std_socket.as_raw_fd();
            let mut size: i32 = 0;
            let mut length: u32 = std::mem::size_of::<i32>() as u32;
            let probe = unsafe {
                getsockopt(fd, level, optname, (&mut size as *mut i32).cast(), &mut length)
            };
            if probe == 0 {
                // Session-constant CSV column (perf plan 2026-11-24): stderr is
                // not retrievable from the device, the CSV is.
                METRICS
                    .rcvbuf_def_bytes
                    .store(size.max(0) as u64, Ordering::Relaxed);
                eprintln!("WebRTC UDP receive buffer (kernel default): {size} bytes");
            } else {
                eprintln!(
                    "WebRTC UDP receive buffer size unavailable (getsockopt returned {probe})"
                );
            }

            // Perf-plan stage 4 (buffer-only re-test): target 512 packets
            // (~1.1 KB each = 589 824 B), stepping down to 256 then 128 packets
            // if the OS refuses, instead of the 124 800-byte default (~113
            // packets). Measured pile-ups reached 95 packets = 77 % of that
            // default while the RX thread was starved. The RX thread priority is
            // deliberately left at its default in this build.
            let ladder = [589_824i32, 294_912, 147_456];
            let mut requested: i32 = 0;
            for candidate in ladder {
                let result = unsafe {
                    setsockopt(
                        fd,
                        level,
                        optname,
                        (&candidate as *const i32).cast(),
                        std::mem::size_of::<i32>() as u32,
                    )
                };
                if result == 0 {
                    requested = candidate;
                    break;
                }
            }
            let mut effective: i32 = 0;
            let mut effective_len: u32 = std::mem::size_of::<i32>() as u32;
            let queried = unsafe {
                getsockopt(
                    fd,
                    level,
                    optname,
                    (&mut effective as *mut i32).cast(),
                    &mut effective_len,
                )
            };
            if queried != 0 {
                // Fall back to what we know: our request, else the default.
                effective = if requested != 0 { requested } else { size };
            }

            if crate::identity::DIAGNOSTICS {
                // stderr is not retrievable from the device, so keep one line on
                // disk next to metrics.csv / rtp-dump.bin for the FTP pull.
                // `requested_bytes=0` would mean the ladder did not run.
                let _ = std::fs::create_dir_all(crate::identity::data_path!(""));
                let _ = std::fs::write(
                    crate::identity::data_path!("/rcvbuf.txt"),
                    format!(
                        "default_bytes={} requested_bytes={} effective_bytes={}\n",
                        size.max(0),
                        requested.max(0),
                        effective.max(0)
                    ),
                );
            }
            eprintln!(
                "SO_RCVBUF: default {} requested {} effective {}",
                size.max(0),
                requested.max(0),
                effective.max(0)
            );
        }
        let socket_addr = std_socket
            .local_addr()
            .context("failed to read local UDP socket address")?;
        let local_addr = ice::add_host_candidate(peer, socket_addr.port(), route_probe)
            .context("failed to add local host ICE candidate")?;

        // Dedicated RX thread: drains the kernel buffer within ~1 ms regardless of
        // render/presentation load on the UI thread (vita-moonlight-relay's fix for
        // "image lags behind while controls responsive"). The cloned fd shares the
        // O_NONBLOCK flag with the async twin on POSIX, so the thread polls with a
        // 1 ms sleep instead of blocking.
        let rx_socket = std_socket
            .try_clone()
            .context("failed to clone UDP socket for receive thread")?;
        let socket = UdpSocket::from_std(std_socket)
            .context("failed to register UDP socket with the async runtime")?;
        let asked = Instant::now();
        let found =
            ice::discover_server_reflexive_candidate(&socket, local_addr, stun_server).await;
        startup.discovery(discovery(&found), asked);
        match found {
            Ok(Some(public_addr)) => {
                if let Err(error) =
                    ice::add_srflx_candidate(peer, public_addr, local_addr, stun_server)
                {
                    if startup.enabled() {
                        eprintln!("Failed to add server-reflexive ICE candidate");
                    } else {
                        eprintln!("Failed to add server-reflexive ICE candidate: {error:#}");
                    }
                } else {
                    startup.discovery_added();
                }
            }
            Ok(None) => eprintln!("STUN request produced no usable response"),
            Err(_) if startup.enabled() => eprintln!("STUN discovery failed"),
            Err(error) => eprintln!("STUN discovery failed: {error:#}"),
        }

        ice::local_candidate(peer, String::new(), None)
            .context("failed to signal end-of-candidates")?;

        let (tx, datagrams) = mpsc::sync_channel::<CapturedDatagram>(2048);
        let stats = Arc::new(LinkStats::default());
        let rx = stats.clone();
        let stop_rx = Arc::new(AtomicBool::new(false));
        let stopped = stop_rx.clone();
        let rx_startup = startup.clone();
        thread::Builder::new()
            .name("rtc-recv".into())
            .spawn(move || {
                // RX stays UNPINNED (floats over all user cores). History: the
                // original `0b0010` pin was an invalid mask and never applied;
                // 0.5.2 pinned RX to core 2 and device metrics got worse (rx gap
                // median 2.4 -> 4.3 ms, max 5.9 -> 11.4 ms; 2026-12-13, 195 s):
                // the high-priority decoder thread shares core 2. Core 1 holds
                // the TIME_CRITICAL RTC worker. Unpinned is what every build
                // before 0.5.2 actually ran.
                crate::shell::power::note_thread_pin(
                    "rtc-recv",
                    vitasdk_sys::SCE_KERNEL_CPU_MASK_USER_ALL,
                    0,
                    false,
                );
                // Stage 4 (2026-11-25) also lowered this thread's priority to 64
                // (Vita: 0 = highest, 0x7F = lowest, default 32). The 2026-11-26
                // A/B could not separate the buffer from the priority, so this
                // buffer-only re-test keeps the default priority: the thread
                // keeps the priority it had in 0.3.2 and only the socket buffer
                // changes.
                let mut buf = vec![0u8; 2048];
                // Arm the arrival clock BEFORE the first recv so every
                // capture instant is >= the anchor (no duration underflow).
                std::sync::LazyLock::force(&crate::api::streaming::rtc::rtp::RX_CLOCK);
                // Perf-plan stage 0 probe: datagrams drained since the last
                // idle moment; its maximum is reported as rx_drain_max.
                let mut drained_since_idle: u64 = 0;
                // Pause probe (perf plan 2026-11-25): time of the previous poll
                // of the socket; the largest poll-to-poll interval is reported
                // as rx_gap_max_us (how long this thread went unscheduled).
                let mut last_poll_at = Instant::now();
                let mut last_rx: Option<Instant> = None;
                let mut lab = crate::pipeline::downlink_lab::Downlink::<CapturedDatagram>::new(lab_kbps);
                let mut epoch: Option<Instant> = None;
                let mut limited_to = 0;
                while !stopped.load(Ordering::Acquire) {
                    {
                        let now = Instant::now();
                        METRICS.rx_gap_max_us.fetch_max(
                            now.duration_since(last_poll_at).as_micros() as u64,
                            Ordering::Relaxed,
                        );
                        last_poll_at = now;
                    }
                    // Drain even when recv_from would block. Use the simulated
                    // departure time, including when this thread wakes up late.
                    if let Some(start) = epoch {
                        let t = start.elapsed().as_micros() as u64;
                        let limit = lab.active_kbps(t);
                        rx.limit.store(limit, Ordering::Relaxed);
                        crate::pipeline::recovery::limited(&mut limited_to, limit);
                        rx.elapsed_ms.store((t / 1000) as u32, Ordering::Relaxed);
                        while let Some((exit, mut packet)) = lab.pop(t) {
                            let at = start + Duration::from_micros(exit);
                            let wait = at.saturating_duration_since(packet.at).as_micros() as u32;
                            rx.queue_max_us.fetch_max(wait, Ordering::Relaxed);
                            packet.at = at;
                            packet.at_us += u64::from(wait);
                            if tx.send(packet).is_err() { return; }
                        }
                    }
                    let read = rx_socket.recv_from(&mut buf);
                    match observed(&rx_startup, read, &buf) {
                        Ok((n, peer_addr)) => {
                            let at = Instant::now();
                            if let Some(prev) = last_rx.replace(at) {
                                rx.packet_gap_ms.fetch_max(at.duration_since(prev).as_millis() as u32, Ordering::Relaxed);
                            }
                            drained_since_idle += 1;
                            // Raw SR census at the true wire layer (RFC 7983:
                            // V=2 + PT=200; SRTCP keeps the 8-byte header in
                            // clear; STUN/DTLS have V!=2 and RTP payload types
                            // never equal 200 under mux rules). Splits "console
                            // never SRs us" from "fork drops inbound RTCP after
                            // this point" — compare vs CSV rtcp_sr_count (the
                            // crate's post-read stats).
                            if n >= 2 && buf[0] >> 6 == 2 && buf[1] == 200 {
                                METRICS.rtcp_sr_raw.fetch_add(1, Ordering::Relaxed);
                                // The SR body is SRTCP-encrypted: only the first 8 bytes
                                // (V/P/RC, PT, sender SSRC) are in clear, bytes 8-11
                                // are the SRTCP index and 12+ is ciphertext. Parsing
                                // `buf[8..20]` therefore yielded the index plus
                                // ciphertext, not NTP/RTP timestamps — the 2026-11-26
                                // lobby session showed a non-monotone NTP "anchor"
                                // (1.05-2.75e12) and a structurally dead
                                // capture_to_arrival metric. The SRTCP key lives inside
                                // the rtc crate, so the body stays unread here; only the
                                // LOCAL arrival instant and the census are recorded.
                                if n >= 28 {
                                    let sr_anchor_local_us = crate::api::streaming::rtc::media::PROCESS_START.elapsed().as_micros() as u64;
                                    // Wall clock at SR arrival: UNIX epoch microseconds.
                                    let sr_anchor_local_wall_us = std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.as_micros() as u64)
                                        .unwrap_or(0);
                                    METRICS.sr_anchor_local_us.store(sr_anchor_local_us, Ordering::Relaxed);
                                    METRICS.sr_anchor_local_wall_us.store(sr_anchor_local_wall_us, Ordering::Relaxed);
                                }
                            }
                            rx.received_bytes.fetch_add(n as u32, Ordering::Relaxed);
                            let datagram = CapturedDatagram {
                                data: BytesMut::from(&buf[..n]),
                                peer_addr,
                                at,
                                at_us: at
                                    .duration_since(*crate::api::streaming::rtc::rtp::RX_CLOCK)
                                    .as_micros() as u64,
                            };
                            if lab_kbps > 0 && epoch.is_none() && n >= 12
                                && buf[0] >> 6 == 2 && matches!(buf[1] & 127, 100 | 102)
                            {
                                epoch = Some(at);
                            }
                            if let Some(start) = epoch {
                                let bytes = n + 28; // IPv4 + UDP, all inbound traffic
                                rx.offered_bytes.fetch_add(bytes as u32, Ordering::Relaxed);
                                let t = at.duration_since(start).as_micros() as u64;
                                if !lab.push(t, bytes, datagram) {
                                    rx.discarded.fetch_add(1, Ordering::Relaxed);
                                }
                            } else if tx.send(datagram).is_err() {
                                break;
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            if drained_since_idle > 0 {
                                METRICS
                                    .rx_drain_max
                                    .fetch_max(drained_since_idle, Ordering::Relaxed);
                                drained_since_idle = 0;
                            }
                            thread::sleep(Duration::from_millis(1));
                        }
                        Err(error) => {
                            eprintln!("WebRTC receive thread stopped: {error}");
                            break;
                        }
                    }
                }
            })
            .context("failed to spawn WebRTC receive thread")?;

        Ok(Self {
            socket,
            local_addr,
            datagrams,
            stop_rx,
            arrivals: Default::default(),
            stats,
            seen: Instant::now(),
            startup: startup.clone(),
        })
    }

    pub(crate) async fn flush(&self, peer: &mut RTCPeerConnection) {
        while let Some(outgoing) = peer.poll_write() {
            // Counts TWCC feedback (RTPFB, PT=205, FMT=15) that actually
            // leaves the socket. VERIFIED 2026-10-30: has counted ZERO — the
            // registry is silent and the manual sender is stubbed; this
            // counter goes live with 2c (flag-gated TWCC-alone send).
            let bytes = &outgoing.message;
            // 2c diagnostic: ANY RTPFB (PT=205) leaving, any FMT — splits
            // "interceptor emits nothing" from "emits but mis-tagged".
            if bytes.len() >= 2 && bytes[1] == 205 {
                crate::streaming::video::metrics::METRICS
                    .rtcp_rtpfb_any
                    .fetch_add(1, Ordering::Relaxed);
            }
            let feedback = bytes.len() >= 2 && bytes[1] == 205 && bytes[0] & 0x1F == 15;
            // S5b: NACK (RTPFB FMT=1) leaving the socket — socket-truth
            // count (packets, not seqs) for CSV rtcp_nack_sent.
            if bytes.len() >= 2 && bytes[1] == 205 && bytes[0] & 0x1F == 1 {
                crate::streaming::video::metrics::METRICS
                    .rtcp_nack_sent
                    .fetch_add(1, Ordering::Relaxed);
            }
            // A PLI (PSFB, PT=206, FMT=1) leaves as a packet of its own; SRTCP
            // keeps this header in the clear.
            let pli = bytes.len() >= 2 && bytes[1] == 206 && bytes[0] & 0x1F == 1;
            let sent = self
                .socket
                .send_to(&outgoing.message, outgoing.transport.peer_addr)
                .await;
            self.startup.datagram(Direction::Sent, &bytes[..], sent.is_ok(), None);
            if let Err(error) = sent {
                if !self.startup.enabled() {
                    eprintln!(
                        "Failed to send WebRTC UDP packet to {}: {error}",
                        outgoing.transport.peer_addr
                    );
                }
                if feedback {
                    self.stats.feedback_errors.fetch_add(1, Ordering::Relaxed);
                }
            } else {
                self.stats.sent_bytes.fetch_add(bytes.len() as u32, Ordering::Relaxed);
                if feedback { METRICS.twcc_sent.fetch_add(1, Ordering::Relaxed); }
                if pli {
                    METRICS.pli_sent.fetch_add(1, Ordering::Relaxed);
                    crate::pipeline::recovery::note(
                        crate::pipeline::recovery::Kind::PliSent, 0, bytes.len() as u32,
                    );
                }
            }
        }
    }

    /// True means a work boundary, not that a packet was lost. The next
    /// receive starts with the next FIFO entry without a readability wait.
    pub(crate) fn receive(&mut self, peer: &mut RTCPeerConnection, sliced: bool) -> bool {
        let mut batch = Batch::default();
        let mut elapsed = Duration::ZERO;
        let mut yielded = false;
        loop {
            let asked = Instant::now();
            match self.datagrams.try_recv() {
                Ok(datagram) => {
                    self.seen = self.seen.max(datagram.at);
                    self.arrivals.offer(&datagram.data, datagram.at_us);
                    let handle_started = Instant::now();
                    if let Err(error) = peer.handle_read(TaggedBytesMut {
                        now: datagram.at,
                        transport: TransportContext {
                            local_addr: self.local_addr,
                            peer_addr: datagram.peer_addr,
                            ecn: None,
                            transport_protocol: TransportProtocol::UDP,
                        },
                        message: datagram.data,
                    }) {
                        if self.startup.enabled() {
                            eprintln!("Failed to handle a WebRTC UDP packet");
                        } else {
                            eprintln!(
                                "Failed to handle WebRTC UDP packet from {}: {error}",
                                datagram.peer_addr
                            );
                        }
                    }
                    // Perf-plan stage 0 probe: RTC-thread CPU spent in the
                    // WebRTC read path (SRTP decrypt, RTP demux) per second.
                    let finished = Instant::now();
                    METRICS.rtc_cpu_us.fetch_add(
                        finished.saturating_duration_since(handle_started).as_micros() as u64,
                        Ordering::Relaxed,
                    );
                    elapsed = batch.completed(handle_started, finished);
                    if batch.boundary(sliced, elapsed) {
                        yielded = true;
                        break;
                    }
                }
                Err(TryRecvError::Empty) => {
                    self.seen = asked;
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.seen = asked;
                    eprintln!("WebRTC receive channel closed");
                    break;
                }
            }
        }
        if batch.count > 0 {
            METRICS.rx_batch_max_packets.fetch_max(batch.count as u64, Ordering::Relaxed);
            METRICS.rx_batch_max_us.fetch_max(elapsed.as_micros() as u64, Ordering::Relaxed);
            if yielded {
                METRICS.rx_batch_yields.fetch_add(1, Ordering::Relaxed);
            }
        }
        yielded
    }
}

/// Tests put datagrams straight into the receive FIFO: no thread, no socket I/O.
#[cfg(test)]
impl RtcTransport {
    pub(super) fn for_test(
        socket: UdpSocket,
        startup: Startup,
    ) -> (Self, impl Fn(&[u8], Instant) + use<>) {
        let (tx, datagrams) = mpsc::sync_channel::<CapturedDatagram>(2048);
        let address: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let epoch = *crate::api::streaming::rtc::rtp::RX_CLOCK;
        let transport = Self {
            socket,
            local_addr: address,
            datagrams,
            stop_rx: Arc::new(AtomicBool::new(false)),
            arrivals: Default::default(),
            stats: Default::default(),
            seen: Instant::now(),
            startup: startup.clone(),
        };
        let send = move |data: &[u8], at: Instant| {
            let _ = observed(&startup, Ok((data.len(), address)), data);
            let at_us = at.saturating_duration_since(epoch).as_micros() as u64;
            tx.try_send(CapturedDatagram { data: BytesMut::from(data), peer_addr: address, at, at_us })
                .unwrap();
        };
        (transport, send)
    }
}
