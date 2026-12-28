use crate::{
    pipeline::{self, Progress, Reporter},
    session::{self, Audio, Frame, Session, TRACKS},
};
use anyhow::{Result, ensure};
use std::{
    fs::File,
    io::{BufReader, BufWriter, Read, Write},
    sync::Arc,
};

const CLICK: usize = 2;
const STEMS: [usize; TRACKS - 1] = [0, 1, 3, 4, 5, 6];
const CHANNELS: usize = STEMS.len() * 2;
const FRAME_BYTES: usize = CHANNELS * size_of::<f32>();

pub struct PracticeAudio {
    pub source: Arc<Session>,
    pub percent: u8,
    stems: [Vec<Frame>; TRACKS],
    click: Audio,
}

impl PracticeAudio {
    pub fn speed(&self) -> f64 {
        f64::from(self.percent) / 100.0
    }

    pub fn track(&self, index: usize) -> &[Frame] {
        if index == CLICK {
            &self.click
        } else {
            &self.stems[index]
        }
    }
}

pub fn render(source: Arc<Session>, percent: u8, report: &Reporter) -> Result<PracticeAudio> {
    ensure!(
        (50..100).contains(&percent),
        "Choose a speed from 50% to 99%"
    );
    let speed = f64::from(percent) / 100.0;
    let frames = (source.frames as f64 / speed).ceil() as usize;
    let work = tempfile::tempdir()?;
    let input = work.path().join("stems.f32");
    let output = work.path().join("practice.f32");
    report(Progress {
        stage: "Practice tempo",
        line: format!("Preparing {percent}% speed"),
        fraction: None,
    });

    // Stretch all stems in one pass so the same timing correction is applied to every channel.
    let mut writer = BufWriter::with_capacity(256 * 1024, File::create(&input)?);
    let mut packed = [0u8; FRAME_BYTES];
    let audio = source.full_audio()?;
    for frame in 0..source.frames {
        for (&stem, bytes) in STEMS.iter().zip(packed.as_chunks_mut::<8>().0) {
            let [left, right] = audio[stem].get(frame).copied().unwrap_or([0.0; 2]);
            bytes[..4].copy_from_slice(&left.to_le_bytes());
            bytes[4..].copy_from_slice(&right.to_le_bytes());
        }
        writer.write_all(&packed)?;
    }
    drop(audio);
    writer.flush()?;
    drop(writer);

    let mut command = pipeline::ffmpeg();
    command
        .args(["-f", "f32le", "-ar"])
        .arg(source.rate.to_string())
        .args(["-ac", &CHANNELS.to_string(), "-channel_layout", "12C", "-i"])
        .arg(input)
        .args(["-af", &format!("atempo={speed:.2}"), "-f", "f32le"])
        .arg(&output);
    pipeline::run(command, "Practice tempo", report)?;

    let file = File::open(output)?;
    let output_bytes = file.metadata()?.len() as usize;
    ensure!(
        output_bytes > 0 && output_bytes.is_multiple_of(FRAME_BYTES),
        "Invalid temporary practice audio"
    );
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut stems = std::array::from_fn(|index| {
        if index == CLICK {
            Vec::new()
        } else {
            Vec::with_capacity(frames)
        }
    });
    for _ in 0..frames.min(output_bytes / FRAME_BYTES) {
        reader.read_exact(&mut packed)?;
        for (&stem, bytes) in STEMS.iter().zip(packed.as_chunks::<8>().0) {
            stems[stem].push([
                f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                f32::from_le_bytes(bytes[4..].try_into().unwrap()),
            ]);
        }
    }
    for stem in STEMS {
        stems[stem].resize(frames, [0.0; 2]);
    }
    let beats: Vec<_> = source
        .beats
        .iter()
        .map(|beat| session::Beat {
            time: beat.time / speed,
            ..*beat
        })
        .collect();
    let click = session::make_click(&beats, frames, source.rate);
    Ok(PracticeAudio {
        source,
        percent,
        stems,
        click,
    })
}
