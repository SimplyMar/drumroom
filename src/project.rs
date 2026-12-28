use crate::{
    audio::PlaybackProgress,
    buffered::Stream,
    codec, encoded,
    grid::GridCorrection,
    session::{self, Audio, Beat, Frame, Marker, Session, TRACKS},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_METADATA: usize = 16 * 1024 * 1024;
const FRAME_BYTES: usize = size_of::<Frame>();
const BLOCK_FRAMES: usize = 4096;

#[derive(Serialize, Deserialize)]
struct Metadata {
    #[serde(default)]
    pattern: Vec<crate::sequence::Hit>,
    title: String,
    rate: u32,
    bits: u16,
    lead: f64,
    frames: usize,
    beats: Vec<Beat>,
    #[serde(default)]
    edited_grid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grid_correction: Option<GridCorrection>,
    markers: Vec<Marker>,
    progress: PlaybackProgress,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub path: PathBuf,
    pub revision: String,
    pub title: String,
    pub duration: f64,
    pub bpm: f64,
}

pub fn save(
    path: &Path,
    session: &Session,
    progress: PlaybackProgress,
    pattern: &[crate::sequence::Hit],
) -> Result<SessionInfo> {
    save_mode(path, session, progress, pattern, 0)
}

pub fn save_mode(
    path: &Path,
    session: &Session,
    progress: PlaybackProgress,
    pattern: &[crate::sequence::Hit],
    mode: u8,
) -> Result<SessionInfo> {
    let metadata = serde_json::to_vec(&Metadata {
        pattern: pattern.to_vec(),
        title: session.title.clone(),
        rate: session.rate,
        bits: session.bits,
        lead: session.lead,
        frames: session.frames,
        beats: session.beats.clone(),
        edited_grid: session.edited_grid,
        grid_correction: session.grid_correction.as_deref().cloned(),
        markers: session.markers.clone(),
        progress,
    })?;
    ensure!(
        metadata.len() <= MAX_METADATA,
        "Session metadata is too large"
    );
    let all = session.full_audio()?;
    ensure!(
        all.iter().all(|track| track.len() == session.frames),
        "Session tracks have different lengths"
    );
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    let tracks = all.each_ref().map(|v| v.as_ref());
    if mode == 0 {
        codec::encode(staged.as_file_mut(), &metadata, tracks)?;
    } else {
        encoded::write(staged.as_file_mut(), &metadata, tracks, session.rate, mode)?;
    }
    staged.as_file().sync_all()?;
    // Validate the temporary file before replacing any previous session.
    if mode == 0 {
        let mut file = File::open(staged.path())?;
        let (_, check) = codec::header(&mut file)?;
        ensure!(check == metadata, "Metadata changed");
        let (idx, end) = codec::index(&mut file, &check)?;
        let (src, _) = codec::Source::parse(file, session.frames, &check, &idx, end)?;
        for i in 0..src.count() {
            let decoded = src.block(i)?;
            let start = i * codec::BLOCK;
            for (a, b) in tracks.iter().zip(&decoded) {
                ensure!(
                    bytemuck::cast_slice::<_, u8>(&a[start..start + b.len()])
                        == bytemuck::cast_slice::<_, u8>(b),
                    "Lossless verification failed"
                );
            }
        }
    } else {
        load(staged.path())?;
    }
    staged
        .persist(path)
        .with_context(|| format!("Save {}", path.display()))?;
    inspect(path)
}

pub fn inspect(path: &Path) -> Result<SessionInfo> {
    read_header(path).map(|(_, _, info, _)| info)
}

fn valid_beats(beats: &[Beat], duration: f64) -> bool {
    beats.len() >= 2
        && beats.windows(2).all(|pair| pair[0].time < pair[1].time)
        && beats
            .iter()
            .all(|beat| (0.0..=duration).contains(&beat.time))
}

type Header = (BufReader<File>, Metadata, SessionInfo, Option<Vec<u8>>);
fn read_header(path: &Path) -> Result<Header> {
    let path = path
        .canonicalize()
        .with_context(|| format!("Open {}", path.display()))?;
    let file = File::open(&path).with_context(|| format!("Open {}", path.display()))?;
    let file_metadata = file.metadata()?;
    let file_size = file_metadata.len();
    let mut reader = BufReader::new(file);
    let (packed, bytes) = codec::header(&mut reader)?;
    let metadata: Metadata = serde_json::from_slice(&bytes).context("Read session metadata")?;
    ensure!(
        packed
            || (metadata.frames as u64).checked_mul((TRACKS * FRAME_BYTES) as u64)
                == Some(file_size - (bytes.len() + 12) as u64),
        "Session audio is incomplete or has an incorrect length"
    );
    let duration = metadata.frames as f64 / f64::from(metadata.rate);
    ensure!(
        metadata.frames > 0
            && [44_100, 48_000].contains(&metadata.rate)
            && [16, 24].contains(&metadata.bits)
            && (0.0..=duration).contains(&metadata.lead)
            && valid_beats(&metadata.beats, duration)
            && metadata
                .markers
                .iter()
                .all(|marker| (0.0..=duration).contains(&marker.time))
            && metadata
                .progress
                .gain
                .iter()
                .all(|gain| (0.0..=2.0).contains(gain)),
        "Invalid session timing or mixer settings"
    );
    ensure!(
        crate::sequence::valid(&metadata.pattern, metadata.frames as u64),
        "Invalid MIDI pattern"
    );
    if let Some(grid) = &metadata.grid_correction {
        ensure!(
            valid_beats(&grid.reference, duration),
            "Invalid grid reference"
        );
        grid.edit
            .apply(&grid.reference, duration)
            .context("Invalid saved grid correction")?;
    }

    let mut intervals: Vec<_> = metadata
        .beats
        .windows(2)
        .filter(|pair| pair[0].bar >= 0)
        .map(|pair| pair[1].time - pair[0].time)
        .collect();
    if intervals.is_empty() {
        intervals.push(metadata.beats[1].time - metadata.beats[0].time);
    }
    let mut revision = Sha256::new();
    revision.update(&bytes);
    // Preserve revision identity across bit-exact v1 -> v2 repacks.
    let logical = if packed {
        (metadata.frames as u64)
            .checked_mul(56)
            .and_then(|n| n.checked_add(12 + bytes.len() as u64))
            .context("Session length overflow")?
    } else {
        file_size
    };
    revision.update(logical.to_le_bytes());
    if let Ok(modified) = file_metadata.modified()
        && let Ok(since_epoch) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        revision.update(since_epoch.as_nanos().to_le_bytes());
    }
    let info = SessionInfo {
        path,
        revision: format!("{:x}", revision.finalize()),
        title: metadata.title.clone(),
        duration: (duration - metadata.lead).max(0.0),
        bpm: 60.0 / session::median(&mut intervals),
    };
    Ok((reader, metadata, info, packed.then_some(bytes)))
}

pub fn load(
    path: &Path,
) -> Result<(
    Session,
    PlaybackProgress,
    SessionInfo,
    Vec<crate::sequence::Hit>,
)> {
    let (mut reader, metadata, info, packed) = read_header(path)?;
    let (tracks, waves, stream) = if let Some(meta) = packed {
        let mut f = reader.into_inner();
        let (idx, end) = codec::index(&mut f, &meta)?;
        if idx[0] == 0 {
            let (source, peaks) = codec::Source::parse(f, metadata.frames, &meta, &idx, end)?;
            let stream = Stream::open(source)?;
            (
                std::array::from_fn(|_| Audio::from([])),
                peaks,
                Some(stream),
            )
        } else {
            let tracks = encoded::read(f, &meta, &idx, end, metadata.frames, metadata.rate)?
                .map(Audio::from);
            let peaks = tracks.each_ref().map(|v| session::wave(v));
            (tracks, peaks, None)
        }
    } else {
        let mut tracks = Vec::<Audio>::with_capacity(TRACKS);
        let mut bytes = [0; BLOCK_FRAMES * FRAME_BYTES];
        for _ in 0..TRACKS {
            let mut track = Vec::new();
            track.try_reserve_exact(metadata.frames)?;
            while track.len() < metadata.frames {
                let frames = BLOCK_FRAMES.min(metadata.frames - track.len());
                let block = &mut bytes[..frames * FRAME_BYTES];
                reader.read_exact(block)?;
                for frame in block.as_chunks::<FRAME_BYTES>().0 {
                    track.push([
                        f32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]),
                        f32::from_le_bytes([frame[4], frame[5], frame[6], frame[7]]),
                    ]);
                }
            }
            tracks.push(track.into());
        }
        let tracks: [Audio; TRACKS] = tracks.try_into().expect("one buffer per track");
        let waves = tracks.each_ref().map(|track| session::wave(track));
        (tracks, waves, None)
    };
    Ok((
        Session {
            stream,
            title: metadata.title,
            rate: metadata.rate,
            bits: metadata.bits,
            lead: metadata.lead,
            frames: metadata.frames,
            beats: metadata.beats,
            edited_grid: metadata.edited_grid,
            grid_correction: metadata.grid_correction.map(Arc::new),
            markers: metadata.markers,
            tracks,
            waves,
        },
        metadata.progress,
        info,
        metadata.pattern,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{audio::Transport, grid::GridEdit};
    use std::sync::atomic::Ordering::Relaxed;

    #[test]
    fn saved_session_restores_rendered_audio_and_practice_progress() {
        let frames = BLOCK_FRAMES + 37;
        let tracks = std::array::from_fn(|index| {
            let mut track = vec![[0.0, 0.0]; frames];
            track[0] = [index as f32 * 0.1, -0.02];
            track[frames - 1] = [-0.15, index as f32 * -0.1];
            Audio::from(track)
        });
        let reference: Vec<_> = (0..4)
            .map(|index| Beat {
                time: f64::from(index) * 0.02,
                bar: 1,
                count: index + 1,
            })
            .collect();
        let mut edit = GridEdit::default();
        edit.anchor(0, 0.005);
        edit.anchor(3, 0.07);
        let session = Session {
            stream: None,
            title: "Practice".into(),
            rate: 48_000,
            bits: 24,
            lead: 0.0,
            frames,
            edited_grid: true,
            beats: edit.apply(&reference, frames as f64 / 48_000.0).unwrap(),
            grid_correction: Some(Arc::new(GridCorrection { reference, edit })),
            markers: vec![Marker {
                time: 0.05,
                label: "Break".into(),
                cue: true,
                drum_event: true,
            }],
            waves: tracks.each_ref().map(|track| session::wave(track)),
            tracks,
        };
        let mut progress = Transport::new().progress();
        progress.cursor = 100;
        progress.loop_a = 25;
        progress.loop_b = 2000;
        progress.looping = true;
        progress.split = true;
        progress.expanded = true;
        progress.gain[2] = 0.35;
        progress.mute_mask = 3;
        progress.solo_mask = 4;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Practice.iem");
        save(
            &path,
            &session,
            progress,
            &[crate::sequence::Hit {
                at: 12,
                note: 38,
                velocity: 80,
            }],
        )
        .unwrap();
        progress.cursor = 600;
        save(
            &path,
            &session,
            progress,
            &[crate::sequence::Hit {
                at: 12,
                note: 38,
                velocity: 80,
            }],
        )
        .unwrap();

        let (opened, recalled, info, pattern) = load(&path).unwrap();
        assert_eq!(pattern[0].note, 38);
        assert_eq!(info.revision, inspect(&path).unwrap().revision);
        assert_eq!(opened.full_audio().unwrap(), session.tracks);
        assert_eq!(opened.waves, session.waves);
        assert!((opened.beats[1].time - session.beats[1].time).abs() < 1e-12);
        assert!(opened.edited_grid);
        let grid = opened.grid_correction.as_ref().unwrap();
        assert_eq!(grid.edit.anchors.len(), 2);
        assert_eq!(grid.edit.anchors.get(&0), Some(&0.005));
        assert_eq!(grid.edit.anchors.get(&3), Some(&0.07));
        let mut edit = grid.edit.clone();
        edit.anchor(3, 0.065);
        let moved = edit.apply(&grid.reference, opened.duration()).unwrap();
        assert!((moved[1].time - 0.025).abs() < 1e-12);
        assert!((moved[3].time - 0.065).abs() < 1e-12);
        assert!((moved[0].time - 0.005).abs() < 1e-12);
        assert_eq!(opened.markers[0].label, "Break");
        assert!(opened.markers[0].cue && opened.markers[0].drum_event);
        let transport = Transport::new();
        transport.install(Arc::new(opened));
        transport.restore_progress(recalled, frames as u64);
        assert_eq!(transport.progress(), progress);
        assert!(!transport.playing.load(Relaxed));

        let file = File::options().write(true).open(&path).unwrap();
        file.set_len(file.metadata().unwrap().len() - 1).unwrap();
        assert!(load(&path).is_err());
    }
}
