//! One in-flight screenshot per stream. Own the pixels before releasing the
//! video target. PNG encoding and all storage work happen on a separate thread.
use super::{
    bar::{Bar, H, W},
    hud_overlay::GlyphCache,
};
use image::ImageEncoder;
use std::io::{self, Write};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, Ordering::*},
        mpsc,
    },
    time::Duration,
};

#[derive(Default)]
pub(crate) struct Shot {
    state: Arc<AtomicU8>,
    waiting: Mutex<Option<mpsc::SyncSender<Vec<u8>>>>,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
}
impl Shot {
    pub fn state(&self) -> u8 {
        self.state.load(Acquire)
    }
    pub fn request(&self, bar: Bar) {
        let Ok(mut writer) = self.writer.try_lock() else {
            return;
        };
        if writer.as_ref().is_some_and(|w| !w.is_finished()) {
            return;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        self.state.store(1, Release);
        *self.waiting.lock().unwrap() = Some(tx);
        let state = self.state.clone();
        let result = std::thread::Builder::new()
            .name("gv-png".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                let ok = match rx.recv_timeout(Duration::from_secs(4)) {
                    Ok(data) => save(data, &bar).is_ok(),
                    Err(_) => false,
                };
                state.store(if ok { 2 } else { 3 }, Release);
            });
        match result {
            Ok(handle) => *writer = Some(handle),
            Err(_) => {
                self.waiting.lock().unwrap().take();
                self.state.store(3, Release);
            }
        }
    }
    /// SAFETY: caller owns a decoded 960 x 544 RGBA target for this call.
    pub unsafe fn capture(&self, ptr: usize, pitch: u32, width: u32, height: u32) {
        if self.state() != 1 || ptr == 0 || width != 960 || height != 544 || pitch < width * 4 {
            return;
        }
        let Ok(mut guard) = self.waiting.try_lock() else {
            return;
        };
        let Some(tx) = guard.take() else { return };
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(W * 544 * 4).is_err() {
            return;
        }
        for y in 0..544 {
            let row = unsafe {
                std::slice::from_raw_parts((ptr as *const u8).add(y * pitch as usize), W * 4)
            };
            bytes.extend_from_slice(row);
        }
        let _ = tx.try_send(bytes);
    }
}
impl Drop for Shot {
    fn drop(&mut self) {
        self.waiting.get_mut().unwrap().take();
        if let Some(w) = self.writer.get_mut().unwrap().take() {
            let _ = w.join();
        }
    }
}

fn save(mut rgba: Vec<u8>, bar: &Bar) -> io::Result<()> {
    use crate::pipeline::recording::picture_file;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let pixels = bar.paint(&mut GlyphCache::default());
    for (dst, &px) in rgba.chunks_exact_mut(4).take(W * H).zip(pixels.iter()) {
        if px != 0 {
            dst.copy_from_slice(&px.to_le_bytes());
        }
    }
    for px in rgba.chunks_exact_mut(4) {
        px[3] = 255;
    }
    let (file, path) = picture_file()?;
    let mut out = io::BufWriter::with_capacity(65536, file);
    let result = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub)
        .write_image(&rgba, 960, 544, image::ExtendedColorType::Rgba8)
        .map_err(|_| io::Error::other("PNG encode"))
        .and_then(|_| out.flush());
    drop(out);
    if result.is_err() {
        // Only the file we just created. A truncated PNG must not appear as a new photo.
        let _ = std::fs::remove_file(path);
    }
    result
}
