//! Explicit reduced-precision import modes. Existing sessions are never transcoded here.
use crate::{
    codec::{self, Frame, Tracks},
    pipeline,
};
use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
};

pub fn write(f: &mut File, meta: &[u8], tracks: [&[Frame]; 7], rate: u32, mode: u8) -> Result<()> {
    ensure!(matches!(mode, 1 | 2), "Invalid storage mode");
    f.write_all(codec::V2)?;
    f.write_all(&(meta.len() as u32).to_le_bytes())?;
    f.write_all(meta)?;
    let scratch = tempfile::tempdir()?;
    let input = scratch.path().join("input.raw");
    let output = scratch.path().join(if mode == 1 {
        "audio.flac"
    } else {
        "audio.opus"
    });
    let mut index = vec![mode];
    for (i, track) in tracks.iter().enumerate().skip(1) {
        let mut gain = 1f32;
        let bytes = if matches!(i, 2 | 3) {
            zstd::bulk::compress(bytemuck::cast_slice(track), 1)?
        } else {
            for v in track.iter().flatten() {
                gain = gain.max(v.abs());
            }
            let mut writer = std::io::BufWriter::new(File::create(&input)?);
            for samples in track.chunks(8192) {
                let scaled: Vec<Frame> = samples
                    .iter()
                    .map(|frame| frame.map(|x| x / gain))
                    .collect();
                writer.write_all(bytemuck::cast_slice(&scaled))?;
            }
            writer.flush()?;
            drop(writer);
            let mut cmd = pipeline::ffmpeg();
            cmd.args(["-f", "f32le", "-ar", &rate.to_string(), "-ac", "2", "-i"])
                .arg(&input);
            if mode == 1 {
                cmd.args([
                    "-c:a",
                    "flac",
                    "-sample_fmt",
                    "s32",
                    "-bits_per_raw_sample",
                    "24",
                ]);
            } else {
                cmd.args(["-c:a", "libopus", "-b:a", "192k", "-ar", "48000"]);
            }
            cmd.arg(&output);
            pipeline::run(cmd, "Compress stems", &|_| {})?;
            fs::read(&output)?
        };
        f.write_all(&bytes)?;
        index.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        index.extend_from_slice(&gain.to_le_bytes());
        index.extend_from_slice(&Sha256::digest(&bytes));
    }
    codec::footer(f, meta, &index)
}
pub fn read(
    mut f: File,
    meta: &[u8],
    idx: &[u8],
    end: u64,
    frames: usize,
    rate: u32,
) -> Result<Tracks> {
    ensure!(
        idx.len() == 265 && matches!(idx[0], 1 | 2) && frames <= rate as usize * 3600 * 3,
        "Invalid encoded session"
    );
    f.seek(SeekFrom::Start(12 + meta.len() as u64))?;
    let scratch = tempfile::tempdir()?;
    let input = scratch.path().join("stem.bin");
    let output = scratch.path().join("audio.raw");
    let mut tracks: Tracks = std::array::from_fn(|_| Vec::new());
    for (i, entry) in (1..7).zip(idx[1..].as_chunks::<44>().0) {
        let n = u64::from_le_bytes(entry[..8].try_into()?);
        let gain = f32::from_le_bytes(entry[8..12].try_into()?);
        ensure!(
            gain.is_finite()
                && gain >= 1.
                && n <= frames as u64 * 10 + 1_000_000
                && f.stream_position()? + n <= end,
            "Invalid stem"
        );
        let mut bytes = vec![0; n as usize];
        f.read_exact(&mut bytes)?;
        ensure!(Sha256::digest(&bytes)[..] == entry[12..], "Damaged stem");
        let raw = if matches!(i, 2 | 3) {
            zstd::bulk::decompress(&bytes, frames * 8)?
        } else {
            fs::write(&input, bytes)?;
            let mut cmd = pipeline::ffmpeg();
            cmd.args([
                "-protocol_whitelist",
                "file",
                "-f",
                if idx[0] == 1 { "flac" } else { "ogg" },
                "-i",
            ])
            .arg(&input)
            .args([
                "-map",
                "0:a:0",
                "-f",
                "f32le",
                "-ar",
                &rate.to_string(),
                "-ac",
                "2",
                "-fs",
                &(frames * 8 + 65536).to_string(),
            ])
            .arg(&output);
            pipeline::run(cmd, "Decode audio", &|_| {})?;
            fs::read(&output)?
        };
        ensure!(
            raw.len().abs_diff(frames * 8)
                <= if idx[0] == 2 && !matches!(i, 2 | 3) {
                    128
                } else {
                    0
                },
            "Unexpected decoded duration"
        );
        tracks[i] = raw
            .as_chunks::<8>()
            .0
            .iter()
            .take(frames)
            .map(|pair| {
                std::array::from_fn(|c| {
                    f32::from_le_bytes(pair[c * 4..c * 4 + 4].try_into().unwrap()) * gain
                })
            })
            .collect();
        tracks[i].resize(frames, [0.; 2]);
    }
    ensure!(f.stream_position()? == end, "Extra data after stems");
    tracks[0] = (0..frames)
        .map(|i| codec::sum(tracks[4][i], tracks[5][i], tracks[6][i]))
        .collect();
    Ok(tracks)
}
