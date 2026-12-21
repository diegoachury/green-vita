//! A gallery session owns one off-screen output. Never expose CDRAM to egui.
use super::{
    DecoderConfig, VideoTextureTarget,
    decoder::{DecodeStatus, HwVideoDecoder},
    memory::CdramBlock,
};
use anyhow::Result;
const W: usize = 480;
const H: usize = 272;
// Keep the old allocation as a guard. The AVC scaler writes the gallery
// texture size directly instead of making the CPU subsample uncached CDRAM.
const BYTES: u32 = 960 * 544 * 4;
pub(crate) struct LocalDecoder {
    decoder: HwVideoDecoder,
    output: CdramBlock,
}
impl LocalDecoder {
    pub fn new() -> Result<Self> {
        let decoder = HwVideoDecoder::for_gallery(DecoderConfig {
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
        // decode. The hardware target is a dedicated RGBA allocation with a pitch of W pixels.
        let src = unsafe { std::slice::from_raw_parts(self.output.ptr.cast::<[u8; 4]>(), W * H) };
        if (width, height) == (W, H) {
            let bytes = src.as_flattened();
            let mut out = vec![0u8; bytes.len()];
            // SAFETY: the source is the completed CDRAM surface and the
            // destination is private, non-overlapping and equally sized.
            // This call is synchronous. No pointers survive this method.
            let rc = unsafe {
                vitasdk_sys::sceDmacMemcpy(
                    out.as_mut_ptr().cast(),
                    bytes.as_ptr().cast(),
                    bytes.len() as u32,
                )
            };
            if rc < 0 {
                out.copy_from_slice(bytes);
            }
            return out;
        }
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
