//! Bounded reader for the exact layout emitted by pipeline::mkv, not a general Matroska player.
use std::io::{self, BufReader, Cursor, Read};
type Result<T> = io::Result<T>;
const MAX: usize = (4 << 20) + 256;
const SEG: u64 = 0x18538067;
const CLUSTER: u64 = 0x1f43b675;
fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}
fn require(cond: bool) -> Result<()> {
    if cond { Ok(()) } else { Err(invalid()) }
}
fn vint(r: &mut impl Read, id: bool) -> Result<Option<u64>> {
    let mut b = [0];
    if r.read(&mut b)? == 0 {
        return Ok(None);
    }
    let n = b[0].leading_zeros();
    require(n < if id { 4 } else { 8 })?;
    let mut v = if id { b[0] } else { b[0] ^ (0x80 >> n) } as u64;
    for _ in 0..n {
        r.read_exact(&mut b)?;
        v = (v << 8) | b[0] as u64
    }
    Ok(Some(v))
}
fn field<'a>(buf: &'a [u8], key: u64) -> Result<&'a [u8]> {
    let mut r = Cursor::new(buf);
    while let Some(k) = vint(&mut r, true)? {
        let size =
            usize::try_from(vint(&mut r, false)?.ok_or_else(invalid)?).map_err(|_| invalid())?;
        let start = r.position() as usize;
        let end = start.checked_add(size).ok_or_else(invalid)?;
        require(end <= buf.len())?;
        if k == key {
            return Ok(&buf[start..end]);
        }
        r.set_position(end as u64);
    }
    Err(invalid())
}
fn uint(b: &[u8]) -> Result<u64> {
    require(!b.is_empty() && b.len() <= 8)?;
    Ok(b.iter().fold(0, |v, &x| (v << 8) | x as u64))
}
fn header(tracks: &[u8]) -> Result<Vec<u8>> {
    let video = field(tracks, 0xae)?;
    require(field(video, 0x86)? == b"V_MPEG4/ISO/AVC" && uint(field(video, 0xd7)?)? == 1)?;
    let dim = field(video, 0xe0)?;
    require(
        (1..=1280).contains(&uint(field(dim, 0xb0)?)?)
            && (1..=720).contains(&uint(field(dim, 0xba)?)?),
    )?;
    let mut avcc = field(video, 0x63a2)?;
    require(avcc.len() >= 7 && avcc[0] == 1 && avcc[4] & 3 == 3 && avcc[5] & 31 == 1)?;
    avcc = &avcc[6..];
    let mut data = Vec::new();
    for kind in [7, 8] {
        if kind == 8 {
            require(avcc.first() == Some(&1))?;
            avcc = &avcc[1..]
        }
        require(avcc.len() >= 3)?;
        let n = u16::from_be_bytes([avcc[0], avcc[1]]) as usize;
        require(n > 0 && avcc.len() >= n + 2 && avcc[2] & 31 == kind)?;
        data.extend_from_slice(&[0, 0, 0, 1]);
        data.extend_from_slice(&avcc[2..2 + n]);
        avcc = &avcc[2 + n..];
    }
    Ok(data)
}
pub enum Packet {
    Video(u64, Vec<u8>),
    Audio(u64, Vec<u8>),
}
impl Packet {
    pub fn ms(&self) -> u64 {
        match self {
            Self::Audio(ms, _) | Self::Video(ms, _) => *ms,
        }
    }
}
pub struct Reader<R: Read> {
    r: BufReader<R>,
    base: u64,
    params: Vec<u8>,
    started: bool,
}
impl<R: Read> Reader<R> {
    pub fn new(r: R) -> Self {
        Self {
            r: BufReader::with_capacity(65536, r),
            base: 0,
            params: Vec::new(),
            started: false,
        }
    }
    pub fn packet(&mut self) -> Result<Option<Packet>> {
        let mut skipped = 0;
        for _ in 0..128 {
            let Some(id) = vint(&mut self.r, true)? else {
                return Ok(None);
            };
            let n = vint(&mut self.r, false)?.ok_or_else(invalid)?;
            if matches!(id, SEG | CLUSTER) {
                require(n == 0x00ff_ffff_ffff_ffff)?;
                continue;
            }
            require(n <= MAX as u64)?;
            skipped += n;
            require(skipped <= 2 * MAX as u64)?;
            let mut data = vec![0; n as usize];
            self.r.read_exact(&mut data)?;
            match id {
                0x1654ae6b => self.params = header(&data)?,
                0xe7 => self.base = uint(&data)?,
                0xa3 => {
                    require(
                        data.len() > 4
                            && (self.started || !self.params.is_empty())
                            && data[3] & 6 == 0,
                    )?;
                    let time = self
                        .base
                        .checked_add_signed(i16::from_be_bytes([data[1], data[2]]) as i64)
                        .ok_or_else(invalid)?;
                    require(time < 7 * 86400000)?;
                    if data[0] == 0x82 {
                        require(data.len() <= 8196)?;
                        return Ok(Some(Packet::Audio(time, data.split_off(4))));
                    }
                    require(data[0] == 0x81)?;
                    let key = data[3] & 128 != 0;
                    require(key || self.started)?;
                    let mut pos = 4;
                    while pos < data.len() {
                        let n = uint(data.get(pos..pos + 4).ok_or_else(invalid)?)?;
                        require(n > 0 && n <= (data.len() - pos - 4) as u64)?;
                        data[pos..pos + 4].copy_from_slice(&[0, 0, 0, 1]);
                        pos += n as usize + 4;
                    }
                    let out = if !self.started {
                        self.started = true;
                        let mut out = std::mem::take(&mut self.params);
                        out.extend_from_slice(&data[4..]);
                        out
                    } else {
                        data.drain(..4);
                        data
                    };
                    return Ok(Some(Packet::Video(time, out)));
                }
                0x1a45dfa3 | 0x1549a966 | 0xa0 => {}
                _ => return Err(invalid()),
            }
        }
        Err(invalid())
    }
}

/// Last complete cluster within a bounded tail. Missing hints stay unknown.
pub fn duration_hint(f: &mut (impl Read + std::io::Seek), len: u64) -> Option<u64> {
    use std::io::SeekFrom;
    let mut tail = vec![0; len.min(1024 * 1024) as usize];
    f.seek(SeekFrom::End(-(tail.len() as i64))).ok()?;
    let ok = f.read_exact(&mut tail);
    f.rewind().ok()?;
    ok.ok()?;
    let signature = [
        0x1f, 0x43, 0xb6, 0x75, 1, 255, 255, 255, 255, 255, 255, 255, 0xe7,
    ];
    let at = tail
        .windows(signature.len())
        .rposition(|w| w == signature)?;
    let mut reader = Reader::new(&tail[at..]);
    reader.started = true;
    let mut end = 0;
    while let Ok(Some(pkt)) = reader.packet() {
        end = end.max(pkt.ms())
    }
    (end > 0).then_some(end)
}
