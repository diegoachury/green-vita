use super::{
    catalog::Item,
    mkv::{Packet, Reader},
};
use crate::streaming::{audio::NativeOpusDecoder, video::gallery::LocalDecoder};
use anyhow::{Result, ensure};
use std::{
    io::BufReader,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::*},
    },
    thread::{self, JoinHandle},
};

#[derive(Default)]
pub struct Output {
    pub image: Option<egui::ColorImage>,
    pub sound: Vec<Vec<i16>>,
    pub ms: u64,
    pub error: bool,
    pub finished: bool,
    pub duration: Option<u64>,
}
#[derive(Default)]
struct Shared {
    out: Mutex<Output>,
    stop: AtomicBool,
    playback: super::playback::Playback,
}
pub struct Job {
    pub id: usize,
    pub play: bool,
    inner: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}
impl Job {
    pub fn start(id: usize, item: Item, detail: bool, play: bool) -> Self {
        let inner = Arc::new(Shared::default());
        let work = inner.clone();
        let thread = thread::Builder::new()
            .name("gv-album".into())
            .stack_size(1024 * 1024)
            .spawn(move || {
                let ok = if item.video {
                    video(&item, detail, play, &work)
                } else {
                    photo(&item, detail, &work)
                };
                let mut out = work.out.lock().unwrap();
                out.error = ok.is_err();
                out.finished = true;
            })
            .ok();
        if thread.is_none() {
            let mut out = inner.out.lock().unwrap();
            out.error = true;
            out.finished = true
        }
        Self {
            id,
            play,
            inner,
            thread,
        }
    }
    pub fn poll(&self) -> Output {
        std::mem::take(&mut *self.inner.out.lock().unwrap())
    }
    pub fn pause(&self, p: bool) {
        self.inner.playback.pause(p)
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.inner.stop.store(true, Release);
        self.inner.playback.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
fn photo(item: &Item, detail: bool, state: &Shared) -> Result<()> {
    ensure!(item.bytes <= 8 * 1024 * 1024);
    let mut reader =
        image::ImageReader::with_format(BufReader::new(item.open()?), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(960);
    limits.max_image_height = Some(544);
    limits.max_alloc = Some(12 * 1024 * 1024);
    reader.limits(limits);
    let im = reader.decode()?;
    let rgb = if detail {
        im.into_rgba8()
    } else {
        im.thumbnail(224, 126).into_rgba8()
    };
    state.out.lock().unwrap().image = Some(egui::ColorImage::from_rgba_unmultiplied(
        [rgb.width() as _, rgb.height() as _],
        &rgb,
    ));
    Ok(())
}
fn video(item: &Item, detail: bool, play: bool, state: &Shared) -> Result<()> {
    // The live decoder is idle while browsing. Use its core for playback too.
    #[cfg(target_os = "vita")]
    if play {
        // SAFETY: change only this worker's affinity. Failure leaves the default.
        unsafe {
            vitasdk_sys::sceKernelChangeThreadCpuAffinityMask(
                vitasdk_sys::sceKernelGetThreadId(),
                vitasdk_sys::SCE_KERNEL_CPU_MASK_USER_2 as i32,
            );
        }
    }
    let mut f = item.open()?;
    let duration = super::mkv::duration_hint(&mut f, item.bytes);
    state.out.lock().unwrap().duration = duration;
    let mut r = Reader::new(f);
    let mut decoder = LocalDecoder::new()?;
    let mut audio = if play {
        Some(NativeOpusDecoder::new()?)
    } else {
        None
    };
    let mut shown = false;
    let mut stats = PlaybackStats::default();
    let mut last_image = None;
    let mut packets = 0;
    while !state.stop.load(Acquire) {
        let Some(packet) = r.packet()? else { break };
        packets += 1;
        ensure!(shown || packets <= 120);
        let ms = packet.ms();
        if play && !state.playback.wait_for(ms) {
            return Ok(());
        }
        match packet {
            Packet::Video(_, data) => {
                stats.video += 1;
                let start = std::time::Instant::now();
                let picture = decoder.feed(&data)?;
                stats.decode_us += start.elapsed().as_micros();
                if !picture {
                    continue;
                }
                // Keep decoder references intact. Limit CPU readback and UI uploads to 30 Hz.
                if !super::playback::display_due(last_image, ms, state.playback.elapsed()) {
                    continue;
                }
                let (w, h) = if detail { (480, 272) } else { (224, 126) };
                // Decoder outputs opaque RGBA. No alpha conversion required.
                let start = std::time::Instant::now();
                let im = egui::ColorImage::from_rgba_premultiplied([w, h], &decoder.pixels(w, h));
                let mut out = state.out.lock().unwrap();
                stats.copy_us += start.elapsed().as_micros();
                stats.copied += 1;
                stats.replaced += u64::from(out.image.is_some());
                out.image = Some(im);
                out.ms = out.ms.max(ms);
                last_image = Some(ms);
                shown = true;
                if !play {
                    break;
                }
            }
            Packet::Audio(_, bytes) => {
                if let Some(a) = &mut audio {
                    let pcm = a.clip_pcm(&bytes)?;
                    let mut out = state.out.lock().unwrap();
                    if out.sound.len() < 10 {
                        // The recorder can omit damaged pictures until the next
                        // keyframe. The playhead still follows the audible track.
                        out.ms = out.ms.max(ms);
                        out.sound.push(pcm)
                    }
                }
            }
        }
    }
    #[cfg(target_os = "vita")]
    if play && crate::streaming::video::metrics::log_enabled() && !state.stop.load(Acquire) {
        let _ = std::fs::write(
            crate::identity::data_path!("/gallery-playback.txt"),
            format!(
                "video={} copied={} replaced={} decode_us={} copy_us={} active_ms={}\n",
                stats.video,
                stats.copied,
                stats.replaced,
                stats.decode_us,
                stats.copy_us,
                state.playback.elapsed().as_millis()
            ),
        );
    }
    ensure!(shown);
    Ok(())
}

#[derive(Default)]
struct PlaybackStats {
    video: u64,
    copied: u64,
    replaced: u64,
    decode_us: u128,
    copy_us: u128,
}
