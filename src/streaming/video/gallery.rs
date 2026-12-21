//! A gallery session owns one off-screen output. Never expose CDRAM to egui.
use super::{
    DecoderConfig, VideoTextureTarget,
    decoder::{DecodeStatus, HwVideoDecoder},
    memory::CdramBlock,
};
use anyhow::Result;
const W: usize = 960;
const H: usize = 544;
const BYTES: u32 = (W * H * 4) as u32;
pub(crate) struct LocalDecoder {
    decoder: HwVideoDecoder,
    output: CdramBlock,
}
impl LocalDecoder {
    pub fn new() -> Result<Self> {
        let decoder = HwVideoDecoder::new(DecoderConfig {
            decode_width: 1280,
            decode_height: 720,
            output_width: W as u32,
            output_height: H as u32,
        })?;
        let output = CdramBlock::allocate("gv_album", BYTES)?;
        // SAFETY: this freshly allocated block has BYTES of exclusive storage.
        // Initialize padding too, in case a movie has cropped edges.
        unsafe { output.ptr.write_bytes(0, BYTES as usize) };
        Ok(Self { decoder, output })
    }
    pub fn feed(&mut self, au: &[u8]) -> Result<bool> {
        Ok(matches!(
            self.decoder.decode(
                au,
                VideoTextureTarget {
                    ptr: self.output.ptr as usize,
                    pitch: W as u32 * 4,
                    capacity: BYTES
                }
            )?,
            DecodeStatus::Picture
        ))
    }
    pub fn pixels(&self, width: usize, height: usize) -> Vec<u8> {
        // SAFETY: called only after Picture, on the decoder thread, before the next
        // decode. The hardware target is a dedicated 960x544 RGBA allocation.
        let src = unsafe { std::slice::from_raw_parts(self.output.ptr.cast::<[u8; 4]>(), W * H) };
        let mut out = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            let row = &src[(y * H / height) * W..];
            for x in 0..width {
                out.extend_from_slice(&row[x * W / width]);
            }
        }
        out
    }
}
