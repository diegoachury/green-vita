//! Matroska writer for recording a stream as received: H.264 + stereo Opus,
//! nothing re-encoded, plus a subtitle track with the live indicators.
//!
//! It only appends. The segment and its clusters have an unknown size and
//! there is no duration or index, so a file cut short by a crash plays up to
//! its last complete block. Remuxing (`ffmpeg -i in.mkv -c copy out.mkv`) adds
//! the duration and index that players want for fast seeking.
//!
//! - Each accepted frame is one `write_all` and nothing is held back; wrap
//!   the writer in a `BufWriter` to group them. The only buffer is reused and
//!   grows to the largest frame (`MAX_FRAME`).
//! - Times are milliseconds from any origin shared by all tracks. Audio and
//!   video may arrive slightly out of order with each other; within one track
//!   the caller should keep them increasing.
//! - Video before the first keyframe cannot be decoded and is skipped. Audio
//!   never is.
//! - `InvalidInput` means that frame was refused, nothing was written and
//!   recording can go on. After any other error the file may end in a partial
//!   block, so later frames are refused: stop and call `finish`.

#[cfg(test)]
#[path = "../identity.rs"]
mod identity;
#[cfg(not(test))]
use crate::identity;
use std::io::{Error, ErrorKind, Result, Write};

const MAX_FRAME: usize = 4 << 20;
/// A cluster also ends after this long without a keyframe.
const CLUSTER_MS: i128 = 5_000;
const UNKNOWN_SIZE: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

const VIDEO: u8 = 1;
const AUDIO: u8 = 2;
const INDICATORS: u8 = 3;
/// The longest line that fits the width in `ass_header`'s font size.
const MAX_INDICATORS: usize = 105;

const EBML: u32 = 0x1A45_DFA3;
const EBML_VERSION: u32 = 0x4286;
const EBML_READ_VERSION: u32 = 0x42F7;
const EBML_MAX_ID_LENGTH: u32 = 0x42F2;
const EBML_MAX_SIZE_LENGTH: u32 = 0x42F3;
const DOC_TYPE: u32 = 0x4282;
const DOC_TYPE_VERSION: u32 = 0x4287;
const DOC_TYPE_READ_VERSION: u32 = 0x4285;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TIMESTAMP_SCALE: u32 = 0x2AD7B1;
const MUXING_APP: u32 = 0x4D80;
const WRITING_APP: u32 = 0x5741;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_NUMBER: u32 = 0xD7;
const TRACK_UID: u32 = 0x73C5;
const TRACK_TYPE: u32 = 0x83;
const FLAG_DEFAULT: u32 = 0x88;
const FLAG_LACING: u32 = 0x9C;
const LANGUAGE: u32 = 0x22B59C;
const CODEC_ID: u32 = 0x86;
const CODEC_PRIVATE: u32 = 0x63A2;
const SEEK_PRE_ROLL: u32 = 0x56BB;
const VIDEO_SETTINGS: u32 = 0xE0;
const PIXEL_WIDTH: u32 = 0xB0;
const PIXEL_HEIGHT: u32 = 0xBA;
const AUDIO_SETTINGS: u32 = 0xE1;
const SAMPLING_FREQUENCY: u32 = 0xB5;
const CHANNELS: u32 = 0x9F;
const CLUSTER: u32 = 0x1F43_B675;
const CLUSTER_TIMESTAMP: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const BLOCK: u32 = 0xA1;
const BLOCK_DURATION: u32 = 0x9B;

pub struct Mkv<W: Write> {
    writer: W,
    scratch: Vec<u8>,
    cluster_ms: Option<u64>,
    video_started: bool,
    indicators_written: u64,
    failed: bool,
}

impl<W: Write> Mkv<W> {
    /// `sps` and `pps` are bare NAL units, without start code or length.
    pub fn new(writer: W, width: u32, height: u32, sps: &[u8], pps: &[u8]) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(invalid("video size is zero"));
        }
        let avcc = avc_configuration(sps, pps)?;
        let mut mkv = Self {
            writer,
            scratch: Vec::new(),
            cluster_ms: None,
            video_started: false,
            indicators_written: 0,
            failed: false,
        };
        write_header(&mut mkv.scratch, width, height, &avcc);
        mkv.emit()?;
        Ok(mkv)
    }

    /// One access unit in Annex B form; `key` when it contains an IDR.
    /// Parameter sets inside it are kept, so a later SPS change still plays.
    pub fn video(&mut self, ms: u64, key: bool, annex_b: &[u8]) -> Result<()> {
        let start = find_start_code(annex_b, 0).ok_or_else(|| invalid("no Annex B start code"))?;
        if annex_b[..start].iter().any(|byte| *byte != 0) {
            return Err(invalid("data before the first start code"));
        }
        check_size(annex_b)?;
        if !key && !self.video_started {
            return Ok(());
        }
        self.block(VIDEO, ms, key, None, |out| append_length_prefixed(out, annex_b, start))?;
        self.video_started = true;
        Ok(())
    }

    /// One Opus packet (48 kHz, stereo).
    pub fn audio(&mut self, ms: u64, opus: &[u8]) -> Result<()> {
        if opus.is_empty() {
            return Err(invalid("empty Opus packet"));
        }
        check_size(opus)?;
        self.block(AUDIO, ms, true, None, |out| {
            out.extend_from_slice(opus);
            Ok(())
        })
    }

    /// One line of indicators, shown from `ms` for `duration_ms`: printable
    /// ASCII without `{`, `}` or `\`, which ASS reads as commands. A line that
    /// is still on screen when the next one starts pushes it to a second row.
    pub fn indicators(&mut self, ms: u64, duration_ms: u64, text: &str) -> Result<()> {
        if duration_ms == 0 {
            return Err(invalid("indicators without duration"));
        }
        if text.is_empty() || text.len() > MAX_INDICATORS {
            return Err(invalid("indicators are empty or too long"));
        }
        if !text.bytes().all(|b| matches!(b, b' '..=b'~') && !matches!(b, b'{' | b'}' | b'\\')) {
            return Err(invalid("indicators need plain ASCII text"));
        }
        // ReadOrder, Layer, Style, Name, three margins, Effect, Text. Players
        // drop lines whose ReadOrder they have already seen.
        let order = self.indicators_written;
        self.block(INDICATORS, ms, true, Some(duration_ms), |out| {
            out.extend_from_slice(format!("{order},0,Default,,0,0,0,,{text}").as_bytes());
            Ok(())
        })?;
        self.indicators_written += 1;
        Ok(())
    }

    /// Flushes and returns the writer; the file is already complete.
    pub fn finish(mut self) -> Result<W> {
        self.writer.flush()?;
        Ok(self.writer)
    }

    fn block(
        &mut self,
        track: u8,
        ms: u64,
        key: bool,
        duration_ms: Option<u64>,
        payload: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<()> {
        // A block stores a signed 16-bit offset from its cluster, so audio
        // older than the keyframe that opened the cluster still fits.
        let offset = self
            .cluster_ms
            .filter(|_| !(track == VIDEO && key))
            .map(|cluster| i128::from(ms) - i128::from(cluster))
            .filter(|offset| *offset <= CLUSTER_MS)
            .and_then(|offset| i16::try_from(offset).ok());

        self.scratch.clear();
        if offset.is_none() {
            put_id(&mut self.scratch, CLUSTER);
            self.scratch.extend_from_slice(&UNKNOWN_SIZE);
            put_uint(&mut self.scratch, CLUSTER_TIMESTAMP, ms);
        }
        // Only a block inside a group can state its duration.
        let group = duration_ms.map(|_| open_element(&mut self.scratch, BLOCK_GROUP));
        let id = if group.is_some() { BLOCK } else { SIMPLE_BLOCK };
        let block = open_element(&mut self.scratch, id);
        self.scratch.push(0x80 | track);
        self.scratch.extend_from_slice(&offset.unwrap_or(0).to_be_bytes());
        // The flag exists only in a SimpleBlock; a group without references
        // to other blocks is a keyframe already.
        self.scratch.push(if key && group.is_none() { 0x80 } else { 0 });
        payload(&mut self.scratch)?;
        close_element(&mut self.scratch, block);
        if let (Some(group), Some(duration)) = (group, duration_ms) {
            put_uint(&mut self.scratch, BLOCK_DURATION, duration);
            close_element(&mut self.scratch, group);
        }

        self.emit()?;
        if offset.is_none() {
            self.cluster_ms = Some(ms);
        }
        Ok(())
    }

    fn emit(&mut self) -> Result<()> {
        if self.failed {
            return Err(Error::other("recording stopped by an earlier write error"));
        }
        let result = self.writer.write_all(&self.scratch);
        self.failed = result.is_err();
        result
    }
}

fn invalid(message: &'static str) -> Error {
    Error::new(ErrorKind::InvalidInput, message)
}

fn check_size(frame: &[u8]) -> Result<()> {
    if frame.len() > MAX_FRAME {
        return Err(invalid("frame too large"));
    }
    Ok(())
}

/// Index of the next `00 00 01` at or after `at`.
fn find_start_code(data: &[u8], mut at: usize) -> Option<usize> {
    while at + 2 < data.len() {
        match data[at + 2] {
            0 => at += 1,
            1 if data[at] == 0 && data[at + 1] == 0 => return Some(at),
            _ => at += 3,
        }
    }
    None
}

/// Replaces start codes with four-byte lengths. `start` is the first one.
fn append_length_prefixed(out: &mut Vec<u8>, data: &[u8], start: usize) -> Result<()> {
    let mut next = Some(start);
    let mut found = false;
    while let Some(start) = next {
        next = find_start_code(data, start + 3);
        let mut nal = &data[start + 3..next.unwrap_or(data.len())];
        // A NAL unit never ends in zero: these are padding or the first byte
        // of a four-byte start code.
        while let [rest @ .., 0] = nal {
            nal = rest;
        }
        if !nal.is_empty() {
            out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
            out.extend_from_slice(nal);
            found = true;
        }
    }
    if found { Ok(()) } else { Err(invalid("access unit has no NAL units")) }
}

/// AVCDecoderConfigurationRecord (`avcC`, ISO/IEC 14496-15).
fn avc_configuration(sps: &[u8], pps: &[u8]) -> Result<Vec<u8>> {
    if sps.len() < 4 || sps[0] & 0x1F != 7 {
        return Err(invalid("not an SPS NAL unit"));
    }
    if pps.is_empty() || pps[0] & 0x1F != 8 {
        return Err(invalid("not a PPS NAL unit"));
    }
    let length = |nal: &[u8]| {
        u16::try_from(nal.len()).map(u16::to_be_bytes).map_err(|_| invalid("parameter set too large"))
    };
    let mut avcc = vec![1, sps[1], sps[2], sps[3], 0xFC | 3, 0xE0 | 1];
    avcc.extend_from_slice(&length(sps)?);
    avcc.extend_from_slice(sps);
    avcc.push(1);
    avcc.extend_from_slice(&length(pps)?);
    avcc.extend_from_slice(pps);
    match sps[1] {
        66 | 77 | 88 => {}
        // High profile also states the chroma format and bit depths: 4:2:0
        // with 8 bits, the only kind the Vita decodes.
        100 => avcc.extend_from_slice(&[0xFC | 1, 0xF8, 0xF8, 0]),
        _ => return Err(invalid("unsupported H.264 profile")),
    }
    Ok(avcc)
}

/// Identification header for 48 kHz stereo. The pre-skip is zero: the
/// recording joins a running stream, so there is no encoder start to trim.
fn opus_head() -> [u8; 19] {
    let mut head = *b"OpusHead\x01\x02\0\0\0\0\0\0\0\0\0";
    head[12..16].copy_from_slice(&48_000_u32.to_le_bytes());
    head
}

/// Script header: one bold monospaced line, light on a translucent dark box,
/// centred at the top. Courier New is on Windows and macOS and has a metric
/// equivalent on most Linux systems; its characters are 0.53 of the font size
/// wide, so `MAX_INDICATORS` of them take 95 % of the width.
fn ass_header(width: u32, height: u32) -> String {
    let size = (u64::from(width) * 17 / 1000).max(1);
    let margin = height / 90;
    format!(
        "[Script Info]\r\n\
         ScriptType: v4.00+\r\n\
         PlayResX: {width}\r\n\
         PlayResY: {height}\r\n\
         WrapStyle: 2\r\n\
         ScaledBorderAndShadow: yes\r\n\
         \r\n\
         [V4+ Styles]\r\n\
         Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, \
         BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, \
         BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\r\n\
         Style: Default,Courier New,{size},&H00F0F0F0,&H00F0F0F0,&H50000000,\
         &H50000000,-1,0,0,0,100,100,0,0,3,4,0,8,0,0,{margin},1\r\n\
         \r\n\
         [Events]\r\n\
         Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\r\n"
    )
}

fn write_header(out: &mut Vec<u8>, width: u32, height: u32, avcc: &[u8]) {
    put_master(out, EBML, |out| {
        put_uint(out, EBML_VERSION, 1);
        put_uint(out, EBML_READ_VERSION, 1);
        put_uint(out, EBML_MAX_ID_LENGTH, 4);
        put_uint(out, EBML_MAX_SIZE_LENGTH, 8);
        put_bytes(out, DOC_TYPE, b"matroska");
        put_uint(out, DOC_TYPE_VERSION, 4);
        put_uint(out, DOC_TYPE_READ_VERSION, 2);
    });
    put_id(out, SEGMENT);
    out.extend_from_slice(&UNKNOWN_SIZE);
    put_master(out, INFO, |out| {
        put_uint(out, TIMESTAMP_SCALE, 1_000_000); // block times in ms
        put_bytes(out, MUXING_APP, identity::NAME.as_bytes());
        put_bytes(out, WRITING_APP, identity::NAME.as_bytes());
    });
    put_master(out, TRACKS, |out| {
        put_master(out, TRACK_ENTRY, |out| {
            put_track(out, VIDEO, 1, b"V_MPEG4/ISO/AVC", avcc);
            put_master(out, VIDEO_SETTINGS, |out| {
                put_uint(out, PIXEL_WIDTH, width.into());
                put_uint(out, PIXEL_HEIGHT, height.into());
            });
        });
        put_master(out, TRACK_ENTRY, |out| {
            put_track(out, AUDIO, 2, b"A_OPUS", &opus_head());
            put_uint(out, SEEK_PRE_ROLL, 80_000_000); // ns, as Opus asks
            put_master(out, AUDIO_SETTINGS, |out| {
                put_bytes(out, SAMPLING_FREQUENCY, &48_000_f64.to_be_bytes());
                put_uint(out, CHANNELS, 2);
            });
        });
        put_master(out, TRACK_ENTRY, |out| {
            put_track(out, INDICATORS, 17, b"S_TEXT/ASS", ass_header(width, height).as_bytes());
            put_uint(out, FLAG_DEFAULT, 1);
        });
    });
}

fn put_track(out: &mut Vec<u8>, number: u8, kind: u64, codec: &[u8], private: &[u8]) {
    put_uint(out, TRACK_NUMBER, number.into());
    put_uint(out, TRACK_UID, number.into());
    put_uint(out, TRACK_TYPE, kind);
    put_uint(out, FLAG_LACING, 0);
    put_bytes(out, LANGUAGE, b"und");
    put_bytes(out, CODEC_ID, codec);
    put_bytes(out, CODEC_PRIVATE, private);
}

/// IDs already contain their length marker: write them without leading zeros.
fn put_id(out: &mut Vec<u8>, id: u32) {
    out.extend_from_slice(&id.to_be_bytes()[id.leading_zeros() as usize / 8..]);
}

/// Starts an element whose size `close_element` fills in. Returns where its
/// content begins.
fn open_element(out: &mut Vec<u8>, id: u32) -> usize {
    put_id(out, id);
    out.extend_from_slice(&[0; 4]);
    out.len()
}

fn close_element(out: &mut [u8], content: usize) {
    // Four-byte size; MAX_FRAME keeps it far below the 2^28 limit.
    let size = (out.len() - content) as u32 | 0x1000_0000;
    out[content - 4..content].copy_from_slice(&size.to_be_bytes());
}

fn put_bytes(out: &mut Vec<u8>, id: u32, data: &[u8]) {
    put_id(out, id);
    // Header elements only, all far below 2^28 bytes.
    let size = data.len() as u32;
    if size < 0x7F {
        out.push(0x80 | size as u8);
    } else {
        out.extend_from_slice(&(size | 0x1000_0000).to_be_bytes());
    }
    out.extend_from_slice(data);
}

fn put_uint(out: &mut Vec<u8>, id: u32, value: u64) {
    let skip = (value.leading_zeros() as usize / 8).min(7);
    put_bytes(out, id, &value.to_be_bytes()[skip..]);
}

fn put_master(out: &mut Vec<u8>, id: u32, children: impl FnOnce(&mut Vec<u8>)) {
    let mut body = Vec::new();
    children(&mut body);
    put_bytes(out, id, &body);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPS: &[u8] = &[0x67, 100, 0, 31, 0xAC];
    const PPS: &[u8] = &[0x68, 0xEE, 0x3C, 0x80 | 1];
    const IDR: &[u8] = &[0, 0, 0, 1, 0x65, 1, 2, 3];
    const P: &[u8] = &[0, 0, 1, 0x41, 9];

    #[derive(Debug, PartialEq, Clone)]
    struct Block {
        track: u8,
        ms: i128,
        key: bool,
        data: Vec<u8>,
        duration: Option<u64>,
    }

    #[derive(Debug, Default)]
    struct Parsed {
        leaves: Vec<(u32, Vec<u8>)>,
        clusters: Vec<u64>,
        blocks: Vec<Block>,
    }

    fn number(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0, |n, b| n << 8 | u64::from(*b))
    }

    /// Independent reader: stops at the first incomplete element.
    fn parse(mut data: &[u8]) -> Parsed {
        let mut parsed = Parsed::default();
        loop {
            let Some(&first) = data.first() else { return parsed };
            let id_len = first.leading_zeros() as usize + 1;
            assert!(id_len <= 4, "bad id {first:#x}");
            let Some(&size_first) = data.get(id_len) else { return parsed };
            let size_len = size_first.leading_zeros() as usize + 1;
            assert!(size_len <= 8, "bad size");
            let Some(size) = data.get(id_len..id_len + size_len) else { return parsed };
            let id = number(&data[..id_len]) as u32;
            let mask = (1_u64 << (7 * size_len)) - 1;
            let size = number(size) & mask;
            data = &data[id_len + size_len..];
            if size == mask {
                assert!([SEGMENT, CLUSTER].contains(&id));
                continue;
            }
            if [EBML, INFO, TRACKS, TRACK_ENTRY, VIDEO_SETTINGS, AUDIO_SETTINGS, BLOCK_GROUP].contains(&id) {
                continue; // children follow
            }
            let Some(body) = data.get(..size as usize) else { return parsed };
            data = &data[size as usize..];
            match id {
                CLUSTER_TIMESTAMP => parsed.clusters.push(number(body)),
                SIMPLE_BLOCK | BLOCK => parsed.blocks.push(Block {
                    track: body[0] & 0x7F,
                    ms: i128::from(*parsed.clusters.last().unwrap())
                        + i128::from(i16::from_be_bytes([body[1], body[2]])),
                    key: body[3] & 0x80 != 0,
                    data: body[4..].to_vec(),
                    duration: None,
                }),
                BLOCK_DURATION => parsed.blocks.last_mut().unwrap().duration = Some(number(body)),
                _ => parsed.leaves.push((id, body.to_vec())),
            }
        }
    }

    fn open() -> Mkv<Vec<u8>> {
        Mkv::new(Vec::new(), 1280, 720, SPS, PPS).unwrap()
    }

    fn times(parsed: &Parsed) -> Vec<(u8, i128)> {
        parsed.blocks.iter().map(|b| (b.track, b.ms)).collect()
    }

    #[test]
    fn header_describes_every_track() {
        let parsed = parse(&open().finish().unwrap());
        let all = |id| parsed.leaves.iter().filter(|l| l.0 == id).map(|l| l.1.as_slice()).collect::<Vec<_>>();
        assert_eq!(all(DOC_TYPE), [b"matroska"]);
        assert_eq!(all(TIMESTAMP_SCALE).into_iter().map(number).collect::<Vec<_>>(), [1_000_000]);
        assert_eq!(all(CODEC_ID), [&b"V_MPEG4/ISO/AVC"[..], b"A_OPUS", b"S_TEXT/ASS"]);
        assert_eq!((number(all(PIXEL_WIDTH)[0]), number(all(PIXEL_HEIGHT)[0])), (1280, 720));
        let avcc = [
            1, 100, 0, 31, 0xFF, 0xE1, 0, 5, 0x67, 100, 0, 31, 0xAC, // SPS
            1, 0, 4, 0x68, 0xEE, 0x3C, 0x81, // PPS
            0xFD, 0xF8, 0xF8, 0, // High profile
        ];
        let opus = [b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd', 1, 2, 0, 0, 0x80, 0xBB, 0, 0, 0, 0, 0];
        assert_eq!(all(CODEC_PRIVATE), [&avcc[..], &opus[..], ass_header(1280, 720).as_bytes()]);
        assert_eq!(all(TRACK_TYPE), [[1], [2], [17]]);
        assert_eq!(all(FLAG_DEFAULT), [[1]]);
        assert_eq!(f64::from_be_bytes(all(SAMPLING_FREQUENCY)[0].try_into().unwrap()), 48_000.0);
        assert!(parsed.blocks.is_empty());
    }

    #[test]
    fn baseline_has_no_high_profile_fields_and_long_sets_fit() {
        let mut sps = vec![0x67, 66, 0xC0, 31];
        sps.resize(300, 1);
        let avcc = avc_configuration(&sps, PPS).unwrap();
        assert_eq!(avcc.len(), 6 + 2 + 300 + 1 + 2 + PPS.len());
        let file = Mkv::new(Vec::new(), 640, 360, &sps, PPS).unwrap().finish().unwrap();
        assert!(parse(&file).leaves.contains(&(CODEC_PRIVATE, avcc)));
    }

    #[test]
    fn start_codes_become_lengths() {
        let mut mkv = open();
        // Leading zeros, 3- and 4-byte codes, padding, a 00 00 03 escape and
        // an empty NAL unit.
        let unit = [0, 0, 0, 0, 1, 0x67, 5, 0, 0, 0, 1, 0x68, 6, 0, 0, 1, 0, 0, 1, 0x65, 0, 0, 3, 1, 7, 0, 0];
        mkv.video(0, true, &unit).unwrap();
        let parsed = parse(&mkv.finish().unwrap());
        let expected = [0, 0, 0, 2, 0x67, 5, 0, 0, 0, 2, 0x68, 6, 0, 0, 0, 6, 0x65, 0, 0, 3, 1, 7];
        assert_eq!(parsed.blocks, [Block { track: VIDEO, ms: 0, key: true, data: expected.to_vec(), duration: None }]);
    }

    #[test]
    fn fast_start_code_search_matches_the_plain_one() {
        // Every string of 0, 1, 2 up to eight bytes long.
        for len in 0..=8_u32 {
            for mut n in 0..3_usize.pow(len) {
                let data: Vec<u8> = (0..len).map(|_| { let d = n % 3; n /= 3; d as u8 }).collect();
                assert_eq!(find_start_code(&data, 0), data.windows(3).position(|w| w == [0, 0, 1]), "{data:?}");
            }
        }
    }

    #[test]
    fn keyframes_and_long_gaps_open_clusters() {
        let mut mkv = open();
        mkv.video(100, true, IDR).unwrap();
        mkv.video(117, false, P).unwrap();
        mkv.video(5_100, false, P).unwrap(); // exactly 5 s: same cluster
        mkv.video(5_101, false, P).unwrap();
        mkv.video(5_200, true, IDR).unwrap();
        mkv.video(90_000, false, P).unwrap();
        let parsed = parse(&mkv.finish().unwrap());
        assert_eq!(parsed.clusters, [100, 5_101, 5_200, 90_000]);
        assert_eq!(times(&parsed), [100, 117, 5_100, 5_101, 5_200, 90_000].map(|ms| (VIDEO, ms)));
        assert_eq!(parsed.blocks.iter().map(|b| b.key).collect::<Vec<_>>(), [true, false, false, false, true, false]);
    }

    #[test]
    fn late_audio_keeps_its_own_time() {
        let mut mkv = open();
        mkv.audio(40_000, &[1]).unwrap();
        mkv.video(40_030, true, IDR).unwrap();
        mkv.audio(40_020, &[2]).unwrap(); // older than its cluster
        mkv.audio(40_030 - 32_768, &[3]).unwrap(); // the furthest that fits
        mkv.audio(40_030 - 32_769, &[4]).unwrap(); // needs its own cluster
        mkv.video(40_047, false, P).unwrap();
        let parsed = parse(&mkv.finish().unwrap());
        assert_eq!(parsed.clusters, [40_000, 40_030, 7_261, 40_047]);
        assert_eq!(
            times(&parsed),
            [(AUDIO, 40_000), (VIDEO, 40_030), (AUDIO, 40_020), (AUDIO, 7_262), (AUDIO, 7_261), (VIDEO, 40_047)]
        );
        assert!(parsed.blocks.iter().filter(|b| b.track == AUDIO).all(|b| b.key && b.data.len() == 1));
    }

    #[test]
    fn extreme_times_do_not_overflow() {
        let mut mkv = open();
        for ms in [0, u64::MAX, 0, u64::MAX / 2] {
            mkv.audio(ms, &[1]).unwrap();
        }
        let parsed = parse(&mkv.finish().unwrap());
        assert_eq!(parsed.clusters, [0, u64::MAX, 0, u64::MAX / 2]);
    }

    #[test]
    fn video_waits_for_a_keyframe_but_audio_does_not() {
        let mut mkv = open();
        mkv.video(0, false, P).unwrap();
        mkv.audio(5, &[1]).unwrap();
        mkv.video(16, false, P).unwrap();
        mkv.video(33, true, IDR).unwrap();
        mkv.video(50, false, P).unwrap();
        assert_eq!(times(&parse(&mkv.finish().unwrap())), [(AUDIO, 5), (VIDEO, 33), (VIDEO, 50)]);
    }

    #[test]
    fn bad_input_is_refused_without_writing() {
        let refused = |sps: &[u8], pps: &[u8], width| {
            Mkv::new(Vec::new(), width, 720, sps, pps).err().unwrap().kind() == ErrorKind::InvalidInput
        };
        assert!(refused(IDR, PPS, 1280)); // start code left in
        assert!(refused(&SPS[..3], PPS, 1280));
        assert!(refused(SPS, &[], 1280));
        assert!(refused(SPS, SPS, 1280));
        assert!(refused(SPS, PPS, 0));
        assert!(refused(&[0x67, 110, 0, 31], PPS, 1280)); // High 10
        assert!(refused(SPS, &[0x68; 65_536], 1280));

        let mut mkv = open();
        let before = mkv.writer.len();
        let large = vec![1; MAX_FRAME + 1];
        for unit in [&[][..], &[1, 2, 3], &[0, 0, 1], &[0, 0, 1, 0, 0], &[9, 0, 0, 1, 0x65], &[IDR, &large].concat()] {
            assert_eq!(mkv.video(0, true, unit).unwrap_err().kind(), ErrorKind::InvalidInput);
        }
        for packet in [&[][..], &large] {
            assert_eq!(mkv.audio(0, packet).unwrap_err().kind(), ErrorKind::InvalidInput);
        }
        assert_eq!(mkv.writer.len(), before);
        // A refused keyframe neither opens a cluster nor starts the video.
        mkv.video(5, false, P).unwrap();
        mkv.video(10, true, IDR).unwrap();
        let parsed = parse(&mkv.finish().unwrap());
        assert_eq!((parsed.clusters, parsed.blocks.len()), (vec![10], 1));
    }

    #[test]
    fn every_frame_is_written_at_once_with_one_bounded_buffer() {
        let mut mkv = open();
        let mut unit = IDR.to_vec();
        unit.resize(20_000, 1);
        mkv.video(0, true, &unit).unwrap();
        for i in 1..2_000_u64 {
            let before = mkv.writer.len();
            mkv.video(i * 17, i % 60 == 0, &unit).unwrap();
            assert!(mkv.writer.len() >= before + unit.len());
            mkv.writer.clear();
        }
        assert!(mkv.scratch.capacity() < 3 * unit.len());
    }

    #[test]
    fn a_file_cut_anywhere_keeps_every_complete_block() {
        let mut mkv = open();
        let mut ends = Vec::new();
        for i in 0..40_u64 {
            mkv.video(i * 17, i % 10 == 0, if i % 10 == 0 { IDR } else { P }).unwrap();
            ends.push(mkv.writer.len());
            mkv.audio((i * 17).saturating_sub(8), &[i as u8; 5]).unwrap();
            ends.push(mkv.writer.len());
        }
        mkv.indicators(0, 1_000, "REC").unwrap();
        // Its text comes first: only the duration is lost in the last bytes.
        ends.push(mkv.writer.len() - 4);
        let file = mkv.finish().unwrap();
        let mut whole = parse(&file).blocks;
        assert_eq!(whole.len(), 81);
        assert_eq!(whole[80].duration.take(), Some(1_000));
        for cut in 0..=file.len() {
            let complete = ends.iter().filter(|end| **end <= cut).count();
            let mut blocks = parse(&file[..cut]).blocks;
            if cut == file.len() {
                blocks[80].duration = None;
            }
            assert_eq!(blocks, whole[..complete], "cut at {cut}");
        }
    }

    #[test]
    fn ass_header_has_one_value_per_field() {
        let header = ass_header(1280, 720);
        assert!(header.contains("PlayResX: 1280\r\nPlayResY: 720\r\n"));
        let line = |start: &str| header.lines().find_map(|l| l.strip_prefix(start)).unwrap();
        let fields: Vec<_> = line("Format: Name").split(',').collect();
        let values: Vec<_> = line("Style: ").split(',').collect();
        assert_eq!(fields.len(), values.len());
        let value = |name: &str| values[fields.iter().position(|f| f.trim() == name).unwrap()];
        assert_eq!((value("Alignment"), value("BorderStyle"), value("Encoding")), ("8", "3", "1"));
        for (width, height) in [(1280, 720), (960, 544), (640, 360), (1, 1)] {
            let size = u64::from(width) * 17 / 1000;
            assert!(MAX_INDICATORS as u64 * size * 53 <= u64::from(width) * 97);
            assert!(ass_header(width, height).lines().all(|l| !l.starts_with(' ')));
        }
    }

    #[test]
    fn indicators_carry_their_time_and_duration() {
        const LINE: &str = "59.9 FPS  1280x720  UP 30 kbps  DOWN 5.05 Mbps  WIFI 87%  BAT 92%  REC";
        let mut mkv = open();
        mkv.video(0, true, IDR).unwrap();
        mkv.indicators(0, 1_000, LINE).unwrap();
        mkv.video(1_016, true, IDR).unwrap();
        mkv.indicators(1_000, 999, LINE).unwrap(); // older than its cluster
        mkv.audio(1_020, &[1]).unwrap();
        mkv.indicators(9_000, 70_000, "x").unwrap(); // opens a cluster
        let parsed = parse(&mkv.finish().unwrap());
        assert_eq!(parsed.clusters, [0, 1_016, 9_000]);
        let lines: Vec<_> = parsed
            .blocks
            .iter()
            .filter(|b| b.track == INDICATORS)
            .map(|b| (b.ms, b.duration.unwrap(), String::from_utf8(b.data.clone()).unwrap()))
            .collect();
        assert_eq!(
            lines,
            [
                (0, 1_000, format!("0,0,Default,,0,0,0,,{LINE}")),
                (1_000, 999, format!("1,0,Default,,0,0,0,,{LINE}")),
                (9_000, 70_000, "2,0,Default,,0,0,0,,x".to_owned()),
            ]
        );
        assert!(parsed.blocks.iter().filter(|b| b.track != INDICATORS).all(|b| b.duration.is_none() && b.key));
    }

    #[test]
    fn bad_indicators_are_refused_without_writing() {
        let mut mkv = open();
        let before = mkv.writer.len();
        let long = "x".repeat(MAX_INDICATORS + 1);
        for text in ["", "a\nb", "a\\Nb", "{\\b1}", "}", "\t", "señal", "\x7F", &long] {
            assert_eq!(mkv.indicators(0, 1_000, text).unwrap_err().kind(), ErrorKind::InvalidInput, "{text:?}");
        }
        assert_eq!(mkv.indicators(0, 0, "x").unwrap_err().kind(), ErrorKind::InvalidInput);
        assert_eq!(mkv.writer.len(), before);
        mkv.indicators(5, 1, &long[1..]).unwrap();
        let parsed = parse(&mkv.finish().unwrap());
        assert!(parsed.blocks[0].data.starts_with(b"0,0,Default")); // numbering unaffected
    }

    /// Accepts `room` bytes, then reports a full disk.
    struct Full {
        data: Vec<u8>,
        room: usize,
    }

    impl Write for Full {
        fn write(&mut self, buf: &[u8]) -> Result<usize> {
            let n = buf.len().min(self.room);
            if n == 0 {
                return Err(ErrorKind::StorageFull.into());
            }
            self.room -= n;
            self.data.extend_from_slice(&buf[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn nothing_follows_a_partial_block() {
        assert!(Mkv::new(Full { data: Vec::new(), room: 20 }, 1280, 720, SPS, PPS).is_err());

        let header = open().finish().unwrap().len();
        let mut mkv = Mkv::new(Full { data: Vec::new(), room: header + 60 }, 1280, 720, SPS, PPS).unwrap();
        mkv.video(0, true, IDR).unwrap();
        assert_eq!(mkv.audio(1, &[7; 100]).unwrap_err().kind(), ErrorKind::StorageFull);
        mkv.writer.room = 1_000; // space again: still refused
        assert!(mkv.audio(2, &[7]).is_err());
        let file = mkv.finish().unwrap().data;
        assert_eq!(file.len(), header + 60);
        assert_eq!(times(&parse(&file)), [(VIDEO, 0)]);
    }
}
