use crate::pipeline::recovery::{lab51::{self, Key}, stream51::{self, Count}};
use anyhow::{Context, Result, bail};
use bytes::Bytes;
use sdl2::audio::{AudioQueue, AudioSpecDesired};
use std::ptr::NonNull;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};

pub const AUDIO_SAMPLE_RATE: i32 = 48_000;
const AUDIO_CHANNELS: usize = 2;

const AUDIO_BYTES_PER_SECOND: u32 = AUDIO_SAMPLE_RATE as u32 * AUDIO_CHANNELS as u32 * 2;
const MAX_QUEUED_AUDIO_BYTES: u32 = AUDIO_BYTES_PER_SECOND * 240 / 1_000;
const AUDIO_START_BUFFER_BYTES: u32 = AUDIO_BYTES_PER_SECOND * 80 / 1_000;
const MAX_OPUS_FRAME_SAMPLES_PER_CHANNEL: usize = 5_760;
const MAX_PENDING_OPUS_PACKETS: usize = 32;
const MAX_PENDING_PCM_BUFFERS: usize = 8;

/// Concealment (Lab, `plc51.on`): at most this much for one loss, and only
/// while everything still to be played fits in `PLC_MAX_QUEUED_BYTES`.
const PLC_MAX_SAMPLES_PER_CHANNEL: usize = AUDIO_SAMPLE_RATE as usize * 60 / 1_000;
const PLC_MAX_QUEUED_BYTES: u32 = AUDIO_BYTES_PER_SECOND * 120 / 1_000;

/// Filling (Lab, `audio51.on`). After a loss the receiver waits 80 ms for the
/// packet, and what is queued here runs out before it says anything. With less
/// than `FILL_BELOW_BYTES` left and nothing on its way, the decoder makes up one
/// more block: a lost packet gets its time back, a late one finds sound still
/// playing. The device takes 21 ms at a time and the app comes every 17.
/// At most this much in a row; then it goes quiet as always.
const FILL_BELOW_BYTES: u32 = AUDIO_BYTES_PER_SECOND * 40 / 1_000;
const FILL_MAX_SAMPLES_PER_CHANNEL: usize = AUDIO_SAMPLE_RATE as usize * 60 / 1_000;
/// Filling for a packet that was only late stays as delay. Owing this much it
/// stops, until losses bring the debt down to the second number. Running dry
/// clears it: playback starts again from `AUDIO_START_BUFFER_BYTES`.
const FILL_OWED_MAX_SAMPLES: usize = AUDIO_SAMPLE_RATE as usize * 60 / 1_000;
const FILL_OWED_RESUME_SAMPLES: usize = AUDIO_SAMPLE_RATE as usize * 20 / 1_000;

const OPUS_OK: i32 = 0;

#[repr(C)]
struct OpusDecoderState {
    _private: [u8; 0],
}

#[link(name = "opus", kind = "static")]
unsafe extern "C" {
    fn opus_decoder_create(
        sample_rate: i32,
        channels: i32,
        error: *mut i32,
    ) -> *mut OpusDecoderState;
    fn opus_decode(
        decoder: *mut OpusDecoderState,
        data: *const u8,
        length: i32,
        pcm: *mut i16,
        frame_size: i32,
        decode_fec: i32,
    ) -> i32;
    fn opus_packet_get_nb_samples(packet: *const u8, length: i32, sample_rate: i32) -> i32;
    fn opus_decoder_destroy(decoder: *mut OpusDecoderState);
    fn opus_decoder_get_size(channels: i32) -> i32;
}

pub(crate) struct NativeOpusDecoder {
    state: NonNull<OpusDecoderState>,
}

unsafe impl Send for NativeOpusDecoder {}

impl NativeOpusDecoder {
    pub(crate) fn new() -> Result<Self> {
        let mut error = OPUS_OK;
        // SAFETY: libopus initializes and exclusively owns the returned opaque decoder state.
        let state =
            unsafe { opus_decoder_create(AUDIO_SAMPLE_RATE, AUDIO_CHANNELS as i32, &mut error) };
        if error != OPUS_OK {
            if !state.is_null() {
                // SAFETY: a non-null state returned by libopus must be released with this function.
                unsafe { opus_decoder_destroy(state) };
            }
            bail!("libopus failed to create a decoder: error {error}");
        }
        let state = NonNull::new(state).context("libopus returned a null decoder")?;
        Ok(Self { state })
    }

    #[cfg(target_os = "vita")]
    pub(crate) fn clip_pcm(&mut self, packet: &[u8]) -> Result<Vec<i16>> {
        let mut pcm = vec![0; MAX_OPUS_FRAME_SAMPLES_PER_CHANNEL * AUDIO_CHANNELS];
        let samples = self.decode(packet, &mut pcm)?;
        pcm.truncate(samples * AUDIO_CHANNELS);
        Ok(pcm)
    }

    fn decode(&mut self, packet: &[u8], pcm: &mut [i16]) -> Result<usize> {
        let packet_len = i32::try_from(packet.len()).context("Opus packet is too large")?;
        // SAFETY: `state` is a live decoder, and `pcm` has room for the maximum Opus frame.
        let decoded = unsafe {
            opus_decode(
                self.state.as_ptr(),
                packet.as_ptr(),
                packet_len,
                pcm.as_mut_ptr(),
                MAX_OPUS_FRAME_SAMPLES_PER_CHANNEL as i32,
                0,
            )
        };
        if decoded < OPUS_OK {
            bail!("libopus decode error {decoded}");
        }
        Ok(decoded as usize)
    }

    /// Duration of a packet in samples per channel; 0 if it is not valid.
    fn duration(packet: &[u8]) -> usize {
        // SAFETY: libopus reads at most the two header bytes it is told exist.
        let samples = unsafe {
            opus_packet_get_nb_samples(packet.as_ptr(), packet.len() as i32, AUDIO_SAMPLE_RATE)
        };
        usize::try_from(samples).unwrap_or(0)
    }

    /// Takes over everything `other` knows, so that this one can guess what comes
    /// next while `other` goes on as if nobody had.
    fn copy_from(&mut self, other: &Self) {
        // SAFETY: both states were created for `AUDIO_CHANNELS` and so have this
        // size; libopus documents them as one block that a plain copy duplicates.
        unsafe {
            let size = opus_decoder_get_size(AUDIO_CHANNELS as i32).max(0) as usize;
            std::ptr::copy_nonoverlapping(
                other.state.as_ptr().cast::<u8>(), self.state.as_ptr().cast::<u8>(), size,
            );
        }
    }

    /// Makes up one lost block of `samples` per channel from the sound before it.
    fn conceal(&mut self, samples: usize, pcm: &mut [i16]) -> Result<()> {
        if pcm.len() < samples * AUDIO_CHANNELS {
            bail!("no room to conceal audio");
        }
        // SAFETY: `state` is a live decoder, a null packet means a lost one, and
        // `pcm` has room for the samples asked for.
        let decoded = unsafe {
            opus_decode(
                self.state.as_ptr(),
                std::ptr::null(),
                0,
                pcm.as_mut_ptr(),
                samples as i32,
                0,
            )
        };
        if decoded != samples as i32 {
            bail!("libopus concealment error {decoded}");
        }
        Ok(())
    }
}

impl Drop for NativeOpusDecoder {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner and the state has not previously been destroyed.
        unsafe { opus_decoder_destroy(self.state.as_ptr()) };
    }
}

/// A received packet and the lost blocks before it. They travel together, so
/// concealment never takes the place of real sound in a channel.
/// An empty packet asks for one block of filling.
struct Job {
    lost: usize,
    packet: Bytes,
}

/// What a job decodes to; no samples at all if the packet was not valid.
struct Pcm {
    samples: Vec<i16>,
    /// How many of them, at the front, are made up.
    concealed: usize,
}

pub struct AudioRenderer {
    queue: AudioQueue<i16>,
    packets_tx: SyncSender<Job>,
    samples_rx: Receiver<Pcm>,
    /// Jobs the worker has and this side has not got back.
    in_flight: u32,
    started: bool,
    /// Made up in a row since the last real sound, in samples per channel.
    filled: usize,
    /// Made up and not matched by a loss: delay that filling added, as above.
    owed: usize,
    /// `owed` reached its maximum and has not come down yet.
    resting: bool,
    /// Length of the last real block, in samples per channel.
    block: usize,
    /// Since when nothing plays, after having played. Lab report only.
    quiet_since: Option<std::time::Instant>,
}

impl AudioRenderer {
    pub fn new(audio: &sdl2::AudioSubsystem) -> Result<Self> {
        let desired = AudioSpecDesired {
            freq: Some(AUDIO_SAMPLE_RATE),
            channels: Some(AUDIO_CHANNELS as u8),
            samples: Some(1024),
        };
        let queue = audio
            .open_queue(None, &desired)
            .map_err(anyhow::Error::msg)
            .context("failed to open SDL audio queue")?;
        let spec = queue.spec();
        if spec.freq != AUDIO_SAMPLE_RATE || spec.channels != AUDIO_CHANNELS as u8 {
            eprintln!(
                "SDL audio opened as {} Hz / {} channel(s), requested {} Hz / {} channel(s)",
                spec.freq, spec.channels, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS
            );
        }
        let (packets_tx, samples_rx) = spawn_decode_worker()?;

        Ok(Self {
            queue,
            packets_tx,
            samples_rx,
            in_flight: 0,
            started: false,
            filled: 0,
            owed: 0,
            resting: false,
            block: 0,
            quiet_since: None,
        })
    }

    #[cfg(target_os = "vita")]
    pub(crate) fn clip(&mut self, frames: Vec<Vec<i16>>, paused: bool, reset: bool) {
        if reset {
            self.queue.pause();
            self.queue.clear();
            self.started = false;
        }
        for samples in frames {
            if self.queue.size() > AUDIO_BYTES_PER_SECOND / 5 {
                self.queue.clear();
            }
            let _ = self.queue.queue_audio(&samples);
        }
        if paused { self.queue.pause() } else { self.queue.resume() }
    }

    pub fn submit_packets(&mut self, packets: Vec<Bytes>) {
        // SDL reports queued PCM bytes. Measure them before submitting new
        // audio, using the device's actual frequency and channel count.
        let queued = self.queue.size();
        let spec = self.queue.spec();
        let bytes_per_second = spec.freq.max(1) as u64
            * u64::from(spec.channels.max(1)) * size_of::<i16>() as u64;
        crate::streaming::video::metrics::METRICS.audio_queue_ms
            .store(u64::from(queued) * 1000 / bytes_per_second, Ordering::Relaxed);
        if self.started && queued == 0 {
            lab51::add(Key::AudioEmpty, 1);
            stream51::add(Count::AudioEmpty, 1);
            self.quiet_since = stream51::on().then(std::time::Instant::now);
            (self.owed, self.resting) = (0, false);
            self.queue.pause();
            self.started = false;
        }

        let mut lost = 0;
        for packet in packets {
            // Not sound: the receiver says that a block was lost here.
            if packet.is_empty() {
                lost += 1;
                self.owed = self.owed.saturating_sub(self.block);
                self.resting &= self.owed > FILL_OWED_RESUME_SAMPLES;
                continue;
            }
            let job = Job { lost: std::mem::take(&mut lost), packet };
            let sent = match self.packets_tx.try_send(job) {
                Err(TrySendError::Disconnected(job)) => {
                    eprintln!("Audio decode worker stopped; restarting");
                    self.restart_decode_worker();
                    self.packets_tx.try_send(job)
                }
                sent => sent,
            };
            match sent {
                Ok(()) => self.in_flight += 1,
                Err(_) => lab51::add(Key::AudioLocalDrop, 1),
            }
        }

        self.take_samples();
        // After taking them: nothing that has been decoded is left out.
        if lab51::audio() && self.started && self.in_flight == 0 && self.queue.size() < FILL_BELOW_BYTES {
            self.fill();
        }
    }

    /// Asks for one block of filling, within the limits.
    fn fill(&mut self) {
        self.resting |= self.owed + self.block > FILL_OWED_MAX_SAMPLES;
        if self.resting || self.block == 0 || self.filled + self.block > FILL_MAX_SAMPLES_PER_CHANNEL {
            return;
        }
        if self.packets_tx.try_send(Job { lost: 0, packet: Bytes::new() }).is_ok() {
            stream51::add(Count::AudioFillAsked, 1);
            self.in_flight += 1;
        }
    }

    fn take_samples(&mut self) {
        loop {
            match self.samples_rx.try_recv() {
                Ok(mut pcm) => {
                    self.in_flight = self.in_flight.saturating_sub(1);
                    if pcm.samples.is_empty() {
                        // Not a valid packet, or no filling to be had.
                        stream51::add(Count::AudioFillUnused, u64::from(pcm.concealed > 0));
                        continue;
                    }
                    let filling = pcm.concealed == pcm.samples.len();
                    let concealed = if filling {
                        // It ran out meanwhile: start again with real sound.
                        if !self.started {
                            stream51::add(Count::AudioFillUnused, 1);
                            continue;
                        }
                        self.filled += self.block;
                        self.owed += self.block;
                        stream51::add(Count::AudioFillMs, (self.block * 1_000 / AUDIO_SAMPLE_RATE as usize) as u64);
                        stream51::max(Count::AudioOwedMaxMs, (self.owed * 1_000 / AUDIO_SAMPLE_RATE as usize) as u64);
                        0
                    } else {
                        self.filled = 0;
                        self.block = (pcm.samples.len() - pcm.concealed) / AUDIO_CHANNELS;
                        self.trim_concealment(&mut pcm)
                    };
                    let samples = pcm.samples;
                    let sample_bytes = (samples.len() * size_of::<i16>()) as u32;
                    if self.queue.size().saturating_add(sample_bytes) > MAX_QUEUED_AUDIO_BYTES {
                        lab51::add(Key::AudioClear, 1);
                        self.queue.pause();
                        self.queue.clear();
                        self.started = false;
                    }
                    match self.queue.queue_audio(&samples) {
                        Ok(()) if concealed > 0 => {
                            let per_ms = AUDIO_SAMPLE_RATE as usize * AUDIO_CHANNELS / 1_000;
                            lab51::add(Key::AudioPlcMs, (concealed / per_ms) as u64);
                        }
                        Ok(()) => {}
                        Err(error) => eprintln!("Failed to queue SDL audio: {error}"),
                    }
                    if !self.started && self.queue.size() >= AUDIO_START_BUFFER_BYTES {
                        self.queue.resume();
                        self.started = true;
                        if let Some(since) = self.quiet_since.take() {
                            stream51::add(Count::AudioQuietMs, since.elapsed().as_millis() as u64);
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    eprintln!("Audio decode worker output disconnected; restarting");
                    self.restart_decode_worker();
                    break;
                }
            }
        }
    }

    /// Keeps only the made-up blocks that fit under the latency limit once all
    /// the real sound on its way is counted. Returns how many samples stay.
    fn trim_concealment(&self, pcm: &mut Pcm) -> usize {
        if pcm.concealed == 0 {
            return 0;
        }
        let block = pcm.samples.len() - pcm.concealed;
        let real = (block * size_of::<i16>()) as u32 * (self.in_flight + 1);
        let room = PLC_MAX_QUEUED_BYTES.saturating_sub(self.queue.size().saturating_add(real));
        let keep = (room as usize / size_of::<i16>() / block * block).min(pcm.concealed);
        pcm.samples.drain(keep..pcm.concealed);
        keep
    }

    fn restart_decode_worker(&mut self) {
        lab51::add(Key::AudioLocalDrop, u64::from(std::mem::take(&mut self.in_flight)));
        self.queue.pause();
        self.queue.clear();
        self.started = false;
        (self.filled, self.owed, self.resting, self.block) = (0, 0, false, 0);
        match spawn_decode_worker() {
            Ok((packets_tx, samples_rx)) => {
                self.packets_tx = packets_tx;
                self.samples_rx = samples_rx;
            }
            Err(error) => eprintln!("Failed to restart audio decode worker: {error:#}"),
        }
    }
}

fn spawn_decode_worker() -> Result<(SyncSender<Job>, Receiver<Pcm>)> {
    let (packets_tx, packets_rx) = sync_channel::<Job>(MAX_PENDING_OPUS_PACKETS);
    let (samples_tx, samples_rx) = sync_channel::<Pcm>(MAX_PENDING_PCM_BUFFERS);

    let mut decoder = NativeOpusDecoder::new().context("failed to create Opus decoder")?;

    std::thread::Builder::new()
        .name("green-vita-audio-decode".to_owned())
        .spawn(move || {
            let room = PLC_MAX_SAMPLES_PER_CHANNEL + MAX_OPUS_FRAME_SAMPLES_PER_CHANNEL;
            let mut decode_buf = vec![0i16; room * AUDIO_CHANNELS];
            // Without sound before it there is nothing to continue.
            let mut heard = false;
            // Filling comes from a copy: a packet that was only late finds the
            // decoder as it left it. In blocks like the last one.
            let (mut last, mut filling) = (0, false);
            let mut copy: Option<NativeOpusDecoder> = None;
            while let Ok(Job { lost, packet }) = packets_rx.recv() {
                if packet.is_empty() {
                    if copy.is_none() {
                        copy = NativeOpusDecoder::new().map_err(|e| eprintln!("No decoder to fill with: {e:#}")).ok();
                    }
                    let mut samples = 0;
                    if let Some(copy) = copy.as_mut().filter(|_| heard) {
                        if !std::mem::replace(&mut filling, true) {
                            copy.copy_from(&decoder);
                        }
                        match copy.conceal(last, &mut decode_buf) {
                            Ok(()) => samples = last * AUDIO_CHANNELS,
                            Err(error) => eprintln!("Failed to fill audio: {error}"),
                        }
                    }
                    let pcm = Pcm { samples: decode_buf[..samples].to_vec(), concealed: last * AUDIO_CHANNELS };
                    if samples_tx.send(pcm).is_err() {
                        break;
                    }
                    stream51::add(Count::AudioDecoded, 1);
                    continue;
                }
                let mut concealed = 0;
                if lost > 0 && heard && lab51::plc() {
                    // The receiver confirmed lost blocks as long as this packet. The
                    // last one decoded may be another: the app can drop some too.
                    let block = NativeOpusDecoder::duration(&packet);
                    let fit = PLC_MAX_SAMPLES_PER_CHANNEL.checked_div(block).unwrap_or(0);
                    for _ in 0..lost.min(fit) {
                        if let Err(error) = decoder.conceal(block, &mut decode_buf[concealed..]) {
                            eprintln!("Failed to conceal lost audio: {error}");
                            break;
                        }
                        concealed += block * AUDIO_CHANNELS;
                    }
                }
                let sample_count = match decoder.decode(&packet, &mut decode_buf[concealed..]) {
                    Ok(samples_per_channel) => {
                        heard = true;
                        (last, filling) = (samples_per_channel, false);
                        concealed + samples_per_channel * AUDIO_CHANNELS
                    }
                    Err(error) => {
                        eprintln!("Failed to decode Opus audio packet: {error}");
                        concealed = 0;
                        filling = false;
                        0
                    }
                };

                let pcm = Pcm { samples: decode_buf[..sample_count].to_vec(), concealed };
                if samples_tx.send(pcm).is_err() {
                    break;
                }
                stream51::add(Count::AudioDecoded, 1);
            }
        })
        .context("failed to spawn audio decode worker")?;

    Ok((packets_tx, samples_rx))
}
