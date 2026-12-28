//! DIEM v2. The JSON is followed by independently decodable blocks, then a
//! checksummed index with exact waveform bins. No external media dependencies.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::Mutex,
};
pub type Frame = [f32; 2];
pub type Tracks = [Vec<Frame>; 7];
pub const V1: &[u8; 8] = b"DIEM\0\0\0\x01";
pub const V2: &[u8; 8] = b"DIEM\0\0\0\x02";
pub const BLOCK: usize = 65536;
pub const MAX_META: usize = 16 * 1024 * 1024;
pub fn header(f: &mut impl Read) -> Result<(bool, Vec<u8>)> {
    let mut h = [0; 12];
    f.read_exact(&mut h)?;
    ensure!(&h[..8] == V1 || &h[..8] == V2, "Unsupported session file");
    let len = u32::from_le_bytes(h[8..].try_into()?) as usize;
    ensure!(len <= MAX_META, "Session metadata is too large");
    let mut bytes = vec![0; len];
    f.read_exact(&mut bytes)?;
    Ok((&h[..8] == V2, bytes))
}
pub fn sum(bass: Frame, vocals: Frame, other: Frame) -> Frame {
    std::array::from_fn(|c| bass[c] + vocals[c] + other[c])
}
fn bounds(frames: usize) -> Result<()> {
    ensure!(
        frames > 0 && frames <= 48_000 * 60 * 60 * 24,
        "Invalid session length"
    );
    Ok(())
}
pub fn waves(samples: &[Frame]) -> Vec<Frame> {
    samples
        .chunks(samples.len().div_ceil(6144).max(1))
        .map(|s| {
            s.iter()
                .flatten()
                .fold([0f32; 2], |[a, b], &v| [a.min(v), b.max(v)])
        })
        .collect()
}
pub fn encode(f: &mut File, meta: &[u8], tracks: [&[Frame]; 7]) -> Result<()> {
    let frames = tracks[0].len();
    bounds(frames)?;
    ensure!(
        meta.len() <= MAX_META && tracks.iter().all(|t| t.len() == frames),
        "Inconsistent session"
    );
    f.write_all(V2)?;
    f.write_all(&(meta.len() as u32).to_le_bytes())?;
    f.write_all(meta)?;
    let mut index = vec![0u8];
    for audio in tracks {
        index.extend_from_slice(bytemuck::cast_slice(&waves(audio)));
    }
    let mut encoder = zstd::bulk::Compressor::new(1)?;
    let mut raw = Vec::with_capacity(BLOCK * 56);
    for start in (0..frames).step_by(BLOCK) {
        let end = (start + BLOCK).min(frames);
        let derived = (start..end).all(|i| {
            sum(tracks[4][i], tracks[5][i], tracks[6][i]).map(f32::to_bits)
                == tracks[0][i].map(f32::to_bits)
        });
        raw.clear();
        for audio in &tracks[usize::from(derived)..] {
            // Reversible byte-plane shuffle improves compression of float exponents.
            let words: &[u32] = bytemuck::cast_slice(&audio[start..end]);
            for shift in [0, 8, 16, 24] {
                raw.extend(words.iter().map(|v| (v >> shift) as u8));
            }
        }
        let block = encoder.compress(&raw)?;
        f.write_all(&block)?;
        index.push(derived.into());
        index.extend_from_slice(&(block.len() as u32).to_le_bytes());
        index.extend_from_slice(&Sha256::digest(&block));
    }
    footer(f, meta, &index)
}
pub fn footer(f: &mut File, meta: &[u8], index: &[u8]) -> Result<()> {
    f.write_all(index)?;
    f.write_all(
        &Sha256::new()
            .chain_update(meta)
            .chain_update(index)
            .finalize(),
    )?;
    f.write_all(&(index.len() as u64).to_le_bytes())?;
    Ok(())
}
pub fn index(f: &mut File, meta: &[u8]) -> Result<(Vec<u8>, u64)> {
    let size = f.metadata()?.len();
    ensure!(size >= 52 + meta.len() as u64, "Missing index");
    f.seek(SeekFrom::End(-40))?;
    let mut digest = [0; 32];
    let mut len = [0; 8];
    f.read_exact(&mut digest)?;
    f.read_exact(&mut len)?;
    let len = u64::from_le_bytes(len);
    ensure!(
        len > 0 && len < 8_000_000 && len <= size - 52 - meta.len() as u64,
        "Invalid index length"
    );
    let at = size - 40 - len;
    f.seek(SeekFrom::Start(at))?;
    let mut bytes = vec![0; len as usize];
    f.read_exact(&mut bytes)?;
    ensure!(
        Sha256::new()
            .chain_update(meta)
            .chain_update(&bytes)
            .finalize()[..]
            == digest,
        "Corrupt session index"
    );
    Ok((bytes, at))
}
struct Entry {
    pos: u64,
    len: usize,
    sum: [u8; 32],
    derived: bool,
}
pub struct Source {
    file: Mutex<File>,
    entries: Vec<Entry>,
    pub frames: usize,
}
impl Source {
    pub fn parse(
        f: File,
        frames: usize,
        meta: &[u8],
        idx: &[u8],
        end: u64,
    ) -> Result<(Self, Tracks)> {
        bounds(frames)?;
        let count = frames.div_ceil(BLOCK);
        let bins = frames.div_ceil(frames.div_ceil(6144));
        ensure!(
            idx.len() == 1 + bins * 56 + 37 * count && idx[0] == 0,
            "Invalid block table"
        );
        let peaks = std::array::from_fn(|i| {
            let mut v = vec![[0.; 2]; bins];
            bytemuck::cast_slice_mut(&mut v)
                .copy_from_slice(&idx[1 + i * bins * 8..1 + (i + 1) * bins * 8]);
            v
        });
        let mut entries = Vec::with_capacity(count);
        let mut pos = 12 + meta.len() as u64;
        for r in idx[1 + bins * 56..].as_chunks::<37>().0 {
            let len = u32::from_le_bytes(r[1..5].try_into()?) as usize;
            ensure!(
                r[0] <= 1 && len > 0 && len <= BLOCK * 64,
                "Invalid block size"
            );
            entries.push(Entry {
                pos,
                len,
                sum: r[5..].try_into()?,
                derived: r[0] != 0,
            });
            pos += len as u64;
        }
        ensure!(pos == end, "Incomplete audio payload");
        Ok((
            Self {
                file: Mutex::new(f),
                entries,
                frames,
            },
            peaks,
        ))
    }
    pub fn count(&self) -> usize {
        self.entries.len()
    }
    pub fn block(&self, i: usize) -> Result<Tracks> {
        let e = self.entries.get(i).context("Invalid block number")?;
        let mut bytes = vec![0; e.len];
        {
            let mut file = self
                .file
                .lock()
                .map_err(|_| anyhow::anyhow!("Session read interrupted"))?;
            file.seek(SeekFrom::Start(e.pos))?;
            file.read_exact(&mut bytes)?;
        }
        ensure!(
            Sha256::digest(&bytes)[..] == e.sum,
            "Corrupt audio block {i}"
        );
        let n = (self.frames - i * BLOCK).min(BLOCK);
        let first = usize::from(e.derived);
        let size = (7 - first) * 8 * n;
        let raw = zstd::bulk::decompress(&bytes, size)?;
        ensure!(raw.len() == size, "Truncated block {i}");
        let mut out: Tracks = std::array::from_fn(|_| vec![[0.; 2]; n]);
        for (track, block) in out[first..].iter_mut().zip(raw.chunks_exact(n * 8)) {
            let words: &mut [u32] = bytemuck::cast_slice_mut(track);
            for (plane, part) in block.chunks_exact(n * 2).enumerate() {
                for (word, &v) in words.iter_mut().zip(part) {
                    *word |= (v as u32) << (plane * 8);
                }
            }
        }
        if e.derived {
            for j in 0..n {
                out[0][j] = sum(out[4][j], out[5][j], out[6][j]);
            }
        }
        Ok(out)
    }
}
pub fn verified_v1(path: &Path, out: &mut File) -> Result<[u8; 32]> {
    let mut input = BufReader::new(File::open(path)?);
    let (packed, meta) = header(&mut input)?;
    ensure!(!packed, "Already optimized");
    let frames = serde_json::from_slice::<serde_json::Value>(&meta)?["frames"]
        .as_u64()
        .context("Missing frames")? as usize;
    bounds(frames)?;
    ensure!(
        input.get_ref().metadata()?.len() == 12 + meta.len() as u64 + frames as u64 * 56,
        "Incomplete source"
    );
    let mut original: Tracks = std::array::from_fn(|_| Vec::new());
    let mut sha = Sha256::new()
        .chain_update(V1)
        .chain_update((meta.len() as u32).to_le_bytes())
        .chain_update(&meta);
    for track in &mut original {
        track.try_reserve_exact(frames)?;
        track.resize(frames, [0.; 2]);
        let bytes = bytemuck::cast_slice_mut(track);
        input.read_exact(bytes)?;
        sha.update(bytes);
    }
    encode(out, &meta, original.each_ref().map(Vec::as_slice))?;
    out.sync_all()?;
    out.rewind()?;
    let (packed, check) = header(out)?;
    ensure!(packed && meta == check, "Metadata changed");
    let (idx, end) = index(out, &meta)?;
    let (src, _) = Source::parse(out.try_clone()?, frames, &meta, &idx, end)?;
    for i in 0..src.count() {
        let block = src.block(i)?;
        for (before, after) in original.iter().zip(&block) {
            let start = i * BLOCK;
            ensure!(
                bytemuck::cast_slice::<_, u8>(&before[start..start + after.len()])
                    == bytemuck::cast_slice::<_, u8>(after),
                "Track mismatch in block {i}"
            );
        }
    }
    Ok(sha.finalize().into())
}
