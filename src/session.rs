use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc};

pub type Frame = [f32; 2];
pub type Audio = Arc<[Frame]>;
pub const TRACKS: usize = 7;
pub const NAMES: [&str; TRACKS] = [
    "Minus One",
    "Drum Reference",
    "Click",
    "Voice Cues",
    "Bass",
    "Vocals",
    "Other",
];
pub const FILES: [&str; TRACKS] = [
    "minus_one",
    "drums",
    "click",
    "cues",
    "bass",
    "vocals",
    "other",
];
pub const COLORS: [[u8; 3]; TRACKS] = [
    [131, 200, 170],
    [233, 152, 130],
    [245, 194, 114],
    [167, 184, 225],
    [112, 188, 157],
    [158, 207, 161],
    [184, 199, 148],
];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Marker {
    pub time: f64,
    pub label: String,
    pub cue: bool,
    pub drum_event: bool,
}

#[derive(Deserialize)]
pub struct Section {
    pub start: f64,
    pub end: f64,
    pub label: String,
}

#[derive(Deserialize)]
pub struct Analysis {
    pub beats: Vec<f64>,
    pub downbeats: Vec<f64>,
    pub sections: Vec<Section>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct Beat {
    pub time: f64,
    pub bar: i32,
    pub count: u32,
}

#[derive(Clone)]
pub struct Session {
    pub stream: Option<Arc<crate::buffered::Stream>>,
    pub title: String,
    pub rate: u32,
    pub bits: u16,
    pub lead: f64,
    pub frames: usize,
    pub beats: Vec<Beat>,
    pub edited_grid: bool,
    pub grid_correction: Option<std::sync::Arc<crate::grid::GridCorrection>>,
    pub markers: Vec<Marker>,
    pub tracks: [Audio; TRACKS],
    pub waves: [Vec<[f32; 2]>; TRACKS],
}

impl Session {
    pub fn duration(&self) -> f64 {
        self.frames as f64 / f64::from(self.rate)
    }

    pub fn beat_at(&self, time: f64) -> Option<Beat> {
        let index = self.beats.partition_point(|beat| beat.time <= time);
        index.checked_sub(1).map(|i| self.beats[i])
    }

    pub fn bpm_at(&self, time: f64) -> f64 {
        let index = self
            .beats
            .partition_point(|beat| beat.time <= time)
            .saturating_sub(1)
            .min(self.beats.len().saturating_sub(2));
        60.0 / (self.beats[index + 1].time - self.beats[index].time)
    }
}

pub fn read_wav(path: &Path, rate: u32) -> Result<Vec<Frame>> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    ensure!(
        spec.channels == 2 && spec.sample_rate == rate,
        "Unexpected audio format in {}",
        path.display()
    );
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            let peak = (1_u32 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|x| x as f32 / peak))
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    Ok(samples.as_chunks::<2>().0.to_vec())
}

pub fn write_wav(path: &Path, audio: &[Frame], rate: u32, bits: u16) -> Result<()> {
    let format = if bits == 32 {
        hound::SampleFormat::Float
    } else {
        hound::SampleFormat::Int
    };
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 2,
            sample_rate: rate,
            bits_per_sample: bits,
            sample_format: format,
        },
    )?;
    let scale = (1_i32 << (bits - 1)) as f32;
    for sample in audio.iter().flatten() {
        if bits == 32 {
            writer.write_sample(*sample)?;
        } else {
            writer
                .write_sample((sample.clamp(-1.0, 1.0) * scale).round().min(scale - 1.0) as i32)?;
        }
    }
    writer.finalize()?;
    Ok(())
}

pub fn wave(audio: &[Frame]) -> Vec<[f32; 2]> {
    let span = audio.len().div_ceil(6144).max(1);
    audio
        .chunks(span)
        .map(|chunk| {
            chunk
                .iter()
                .flatten()
                .fold([0.0_f32; 2], |[low, high], &v| [low.min(v), high.max(v)])
        })
        .collect()
}

pub(crate) fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    (values[(values.len() - 1) / 2] + values[values.len() / 2]) * 0.5
}

fn repair_steady_grid(beats: &[f64], downbeats: &[f64]) -> Option<(Vec<f64>, Vec<f64>)> {
    const WINDOW: usize = 24;
    const TOLERANCE: f64 = 0.035;
    if beats.len() < 3 * WINDOW || downbeats.len() < 12 {
        return None;
    }
    let mut spans: Vec<_> = beats
        .iter()
        .zip(&beats[WINDOW..])
        .map(|(a, b)| (b - a) / WINDOW as f64)
        .collect();
    let mut step = median(&mut spans);
    let origin = beats[0];
    let offsets = |period: f64| {
        beats
            .iter()
            .map(|time| {
                let elapsed = time - origin;
                elapsed - (elapsed / period).round() * period
            })
            .collect::<Vec<_>>()
    };
    // Refine the period across the song to avoid accumulating the tracker's frame rounding.
    let mut residuals = offsets(step);
    let tail = beats.len() - WINDOW;
    let span = ((beats[tail] - origin) / step).round();
    let first = median(&mut residuals[..WINDOW]);
    let last = median(&mut residuals[tail..]);
    step += (last - first) / span;
    let anchor = origin + median(&mut offsets(step));
    let tick = |time: f64| ((time - anchor) / step).round() as i64;
    let at = |index: i64| anchor + index as f64 * step;
    let aligned = |time: f64| (time - at(tick(time))).abs() <= TOLERANCE;
    let matching = beats.iter().filter(|&&time| aligned(time)).count();
    let drifted = beats
        .windows(3)
        .any(|group| group.iter().all(|&t| !aligned(t)));
    let gap = beats.windows(2).any(|pair| pair[1] - pair[0] > 1.4 * step);
    if matching * 10 < beats.len() * 9 || !(drifted || gap) {
        return None;
    }
    let mut accents = [0_usize; 4];
    for &time in downbeats.iter().filter(|&&t| aligned(t)) {
        accents[tick(time).rem_euclid(4) as usize] += 1;
    }
    let (phase, votes) = accents.into_iter().enumerate().max_by_key(|&(_, n)| n)?;
    if votes * 20 < downbeats.len() * 17 {
        return None;
    }
    let range = tick(beats[0])..=tick(*beats.last()?);
    let repaired_beats = range.clone().map(|i| at(i).max(0.0)).collect();
    let repaired_downbeats = range
        .filter(|i| i.rem_euclid(4) as usize == phase)
        .map(|i| at(i).max(0.0))
        .collect();
    Some((repaired_beats, repaired_downbeats))
}

pub fn beat_grid(
    analysis: &Analysis,
    duration: f64,
    bars: u8,
    rate: u32,
    double_time: bool,
) -> Result<(Vec<Beat>, usize)> {
    let mut beat_times = analysis.beats.clone();
    let mut downbeats = analysis.downbeats.clone();
    beat_times.retain(|t| t.is_finite() && *t >= 0.0 && *t < duration);
    beat_times.sort_by(f64::total_cmp);
    beat_times.dedup_by(|a, b| (*a - *b).abs() < 0.08);
    ensure!(
        beat_times.len() >= 2,
        "Beat This! found fewer than two beats"
    );
    if let Some((repaired, accents)) = repair_steady_grid(&beat_times, &downbeats) {
        beat_times = repaired;
        beat_times.retain(|&time| time < duration);
        downbeats = accents;
    }
    if double_time {
        let original_downbeats: Vec<usize> = beat_times
            .iter()
            .enumerate()
            .filter_map(|(i, t)| downbeats.iter().any(|d| (d - t).abs() < 0.065).then_some(i))
            .collect();
        for pair in original_downbeats.windows(2) {
            // An even-length bar can split cleanly into two bars at twice the tempo.
            let length = pair[1] - pair[0];
            if length.is_multiple_of(2) {
                downbeats.push(beat_times[pair[0] + length / 2]);
            }
        }
        let mut doubled = Vec::with_capacity(beat_times.len() * 2 - 1);
        for pair in beat_times.windows(2) {
            doubled.extend([pair[0], (pair[0] + pair[1]) * 0.5]);
        }
        doubled.push(*beat_times.last().unwrap());
        beat_times = doubled;
    }
    let mut intervals: Vec<f64> = beat_times.windows(2).take(8).map(|w| w[1] - w[0]).collect();
    intervals.sort_by(f64::total_cmp);
    let step = intervals[intervals.len() / 2];
    // Leave source pickup audio in place while aligning the count to a nearby first beat.
    let first = beat_times[0];
    let pickup = if first < 2.0 * step { first } else { 0.0 };
    let lead_frames = ((step * f64::from(bars) * 4.0 - pickup) * f64::from(rate)).round() as usize;
    let lead = lead_frames as f64 / f64::from(rate);
    let mut beats = Vec::with_capacity(beat_times.len() + bars as usize * 4);
    for i in 0..u32::from(bars) * 4 {
        beats.push(Beat {
            time: f64::from(i) * step,
            bar: i as i32 / 4 - i32::from(bars),
            count: i % 4 + 1,
        });
    }
    let hits: Vec<bool> = beat_times
        .iter()
        .map(|time| {
            downbeats
                .iter()
                .any(|downbeat| (downbeat - time).abs() < 0.065)
        })
        .collect();
    let first_accent = hits.iter().position(|x| *x);
    let mut bar = 1;
    let mut count = first_accent.map_or(1, |i| ((4 - i % 4) % 4 + 1) as u32);
    if first_accent.is_some_and(|i| i > 0) {
        bar = 0;
    }
    for (i, &time) in beat_times.iter().enumerate() {
        if i > 0 {
            if hits[i] || (first_accent.is_none() && count == 4) {
                bar += 1;
                count = 1;
            } else {
                count += 1;
            }
        }
        beats.push(Beat {
            time: time + lead,
            bar,
            count,
        });
    }
    Ok((beats, lead_frames))
}

pub fn make_click(beats: &[Beat], frames: usize, rate: u32) -> Audio {
    let mut audio = vec![[0.0; 2]; frames];
    for beat in beats {
        let start = (beat.time * f64::from(rate)).round() as usize;
        let accent = beat.count == 1;
        let frequency = if accent { 1610.0 } else { 1030.0 };
        let length = (rate as f32 * 0.045) as usize;
        for (i, frame) in audio.iter_mut().skip(start).take(length).enumerate() {
            let t = i as f32 / rate as f32;
            let attack = ((i + 1) as f32 / (rate as f32 * 0.001)).min(1.0);
            let signal =
                (t * frequency * std::f32::consts::TAU).cos() * (-t * 145.0).exp() * attack;
            *frame = [signal * if accent { 0.78 } else { 0.53 }; 2];
        }
    }
    audio.into()
}

fn drum_beat_levels(frames: &[Frame], rate: u32) -> (f32, f32) {
    let mut power = 0.0_f32;
    let mut peak = 0.0_f32;
    for block in frames.chunks((rate as usize / 50).max(1)) {
        let energy = block.iter().flatten().map(|x| x * x).sum::<f32>();
        power += energy;
        peak = peak.max(energy / (block.len() * 2) as f32);
    }
    (
        (power / (frames.len() * 2).max(1) as f32).sqrt(),
        peak.sqrt(),
    )
}

struct DrumBar {
    time: f64,
    beat_levels: Vec<f32>,
    attack: f32,
    rms: f32,
}

fn mark_relative_breaks(bars: &[DrumBar], quiet: &mut [bool]) {
    // A separated stem can retain other instruments or light percussion during a break.
    // Require a drop in both attack and energy, sustained until both recover.
    const ATTACK_RATIO: f32 = 0.68;
    const RMS_RATIO: f32 = 0.80;
    for start in 2..bars.len().saturating_sub(3) {
        let before = &bars[start - 2..start];
        let attack_limit = before[0].attack.min(before[1].attack) * ATTACK_RATIO;
        if quiet[start] || bars[start].attack > attack_limit {
            continue;
        }
        let Some(length) = bars[start..]
            .iter()
            .position(|bar| bar.attack > attack_limit)
        else {
            continue;
        };
        let end = start + length;
        if length < 2 || end + 1 >= bars.len() || quiet[start..end].contains(&true) {
            continue;
        }
        let after = &bars[end..end + 2];
        let recovery = after[0].attack.min(after[1].attack) * ATTACK_RATIO;
        let rms_limit = before
            .iter()
            .chain(after)
            .map(|bar| bar.rms)
            .fold(f32::INFINITY, f32::min)
            * RMS_RATIO;
        if bars[start..end]
            .iter()
            .all(|bar| bar.attack <= recovery && bar.rms <= rms_limit)
        {
            quiet[start..end].fill(true);
        }
    }
}

pub fn markers(
    analysis: &Analysis,
    beats: &[Beat],
    drum_beats: &[Beat],
    drums: &[Frame],
    rate: u32,
    lead: f64,
) -> Vec<Marker> {
    let duration = drums.len() as f64 / f64::from(rate);
    let downbeats: Vec<f64> = beats
        .iter()
        .filter(|b| b.count == 1 && b.bar > 0)
        .map(|b| b.time)
        .collect();
    let snap = |time: f64| {
        downbeats
            .iter()
            .copied()
            .filter(|t| (t - time).abs() <= 0.12)
            .min_by(|a, b| (a - time).abs().total_cmp(&(b - time).abs()))
            .unwrap_or(time)
    };
    let mut previous = String::new();
    let mut markers: Vec<Marker> = analysis
        .sections
        .iter()
        .filter(|s| s.end - s.start >= 0.25 && s.start < duration)
        .filter_map(|s| {
            let label = match s.label.to_ascii_lowercase().as_str() {
                "start" | "end" | "silence" => return None,
                "inst" | "instrumental" => "Instrumental".to_owned(),
                "empty" => "Break".to_owned(),
                "section change" => "Section change".to_owned(),
                _ => {
                    let mut chars = s.label.chars();
                    format!("{}{}", chars.next()?.to_uppercase(), chars.as_str())
                }
            };
            let cue = label != "Section change"
                && label != previous
                && (label != "Intro" || !previous.is_empty());
            previous.clone_from(&label);
            Some(Marker {
                time: snap(s.start.max(0.0) + lead),
                label,
                cue,
                drum_event: false,
            })
        })
        .collect();

    let audio_beats: Vec<&Beat> = drum_beats
        .iter()
        .filter(|b| b.bar >= 0 && b.time >= lead)
        .collect();
    let mut bar_starts: Vec<usize> = audio_beats
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (b.count == 1).then_some(i))
        .collect();
    bar_starts.push(audio_beats.len());
    let to_frame = |t: f64| (((t - lead) * f64::from(rate)).round() as usize).min(drums.len());
    let bars: Vec<DrumBar> = bar_starts
        .windows(2)
        .map(|pair| {
            let [first, end] = [pair[0], pair[1]];
            let (beat_levels, mut peaks): (Vec<_>, Vec<_>) = (first..end)
                .map(|i| {
                    let end = audio_beats.get(i + 1).map_or(lead + duration, |b| b.time);
                    drum_beat_levels(&drums[to_frame(audio_beats[i].time)..to_frame(end)], rate)
                })
                .unzip();
            peaks.sort_by(|a, b| b.total_cmp(a));
            let rms =
                (beat_levels.iter().map(|v| v * v).sum::<f32>() / beat_levels.len() as f32).sqrt();
            DrumBar {
                time: audio_beats[first].time,
                beat_levels,
                // A single pickup or fill can overlap the end of a break.
                attack: peaks.get(1).copied().unwrap_or(0.0),
                rms,
            }
        })
        .collect();
    let threshold = (bars
        .iter()
        .flat_map(|bar| &bar.beat_levels)
        .copied()
        .fold(0.0_f32, f32::max)
        * 0.075)
        .max(0.001);
    let mut quiet: Vec<_> = bars
        .iter()
        .map(|bar| {
            let active = bar
                .beat_levels
                .iter()
                .filter(|&&level| level > threshold)
                .count();
            active == 0 || (active == 1 && bar.beat_levels.len() >= 3)
        })
        .collect();
    mark_relative_breaks(&bars, &mut quiet);
    let mut quiet_bars = 0;
    let mut quiet_start = 0.0;
    let mut heard_drums = false;

    for (bar, quiet) in bars.iter().zip(quiet) {
        let time = bar.time;
        if quiet {
            if quiet_bars == 0 {
                quiet_start = time;
            }
            quiet_bars += 1;
            continue;
        }
        if quiet_bars >= 2 {
            if heard_drums {
                if let Some(section) = markers.iter_mut().find(|m| {
                    (m.time - quiet_start).abs() <= 0.12
                        && (m.label == "Section change" || m.label == "Break")
                }) {
                    section.label = "Break".into();
                    section.time = quiet_start;
                    section.cue = true;
                } else {
                    markers.push(Marker {
                        time: quiet_start,
                        label: "Break".into(),
                        cue: true,
                        drum_event: true,
                    });
                }
            }
            markers.push(Marker {
                time,
                label: "Drums in".into(),
                cue: true,
                drum_event: true,
            });
        }
        quiet_bars = 0;
        heard_drums = true;
    }
    markers.sort_by(|a, b| a.time.total_cmp(&b.time));
    markers
}

pub fn cue_time(session: &Session, transition: f64) -> Option<f64> {
    let song = &session.beats[session.beats.partition_point(|beat| beat.bar < 0)..];
    let first_song_beat = song.first().map_or(session.lead, |beat| beat.time);
    if session.edited_grid {
        // Keep markers at their audio times and announce on the matching beat of the previous bar.
        let beat = song.iter().min_by(|a, b| {
            (a.time - transition)
                .abs()
                .total_cmp(&(b.time - transition).abs())
        })?;
        let prior = song.partition_point(|candidate| candidate.bar < beat.bar);
        let time = song[..prior]
            .iter()
            .rev()
            .take_while(|candidate| candidate.bar == beat.bar - 1)
            .find(|candidate| candidate.count <= beat.count)
            .map_or(first_song_beat, |candidate| candidate.time);
        return (transition - time >= 0.20).then_some(time);
    }
    let downbeats: Vec<f64> = session
        .beats
        .iter()
        .filter(|beat| beat.count == 1)
        .map(|beat| beat.time)
        .collect();
    let current = downbeats.partition_point(|t| *t <= transition + 0.003);
    let previous_bar = if current >= 2 {
        downbeats[current - 1] - downbeats[current - 2]
    } else {
        240.0 / session.bpm_at(transition)
    };
    // Section cues must leave room for the spoken count-in.
    let time = (transition - previous_bar).max(first_song_beat);
    (transition - time >= 0.20).then_some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_time_splits_even_bars_while_preserving_detected_beats() {
        let analysis = Analysis {
            beats: vec![0.7, 1.56, 2.42, 3.28, 4.14],
            downbeats: vec![0.7, 4.14],
            sections: vec![],
        };
        let (beats, lead) = beat_grid(&analysis, 5.0, 1, 48_000, true).unwrap();
        assert_eq!(lead, 48_960);
        assert_eq!(beats[4].bar, 1);
        assert_eq!(beats[8].bar, 2);
        assert_eq!(beats[12].bar, 3);
        assert!((beats[8].time - (2.42 + 1.02)).abs() < 1e-9);
    }

    #[test]
    fn count_in_matches_the_first_beat_after_a_pickup() {
        let analysis = Analysis {
            beats: vec![0.3, 0.8, 1.3, 1.8, 2.3],
            downbeats: vec![0.3, 2.3],
            sections: vec![],
        };
        let (beats, lead) = beat_grid(&analysis, 3.0, 1, 48_000, false).unwrap();
        assert_eq!(lead, 81_600);
        assert_eq!(beats[3].time, 1.5);
        assert_eq!(beats[4].time, 2.0);
    }

    #[test]
    fn steady_pulse_recovers_missing_beats_and_wrong_accents() {
        let position = |i| f64::from(i) * 0.5;
        let analysis = Analysis {
            beats: (0..160)
                .filter(|&i| i != 72)
                .map(|i| position(i) - if (73..81).contains(&i) { 0.12 } else { 0.0 })
                .collect(),
            downbeats: (0..160)
                .step_by(4)
                .map(|i| position(i) - if (72..81).contains(&i) { 0.62 } else { 0.0 })
                .collect(),
            sections: vec![],
        };
        let (beats, lead) = beat_grid(&analysis, 80.0, 1, 48_000, false).unwrap();
        assert_eq!(lead, 96_000);
        assert_eq!(beats.len(), 164);
        for (i, beat) in (0..).zip(&beats[4..]) {
            assert!((beat.time - 2.0 - position(i)).abs() < 1e-9);
            assert_eq!(beat.count, (i % 4 + 1) as u32);
        }
    }

    #[test]
    fn one_pickup_beat_does_not_end_a_drum_break() {
        let rate = 1_000;
        let mut drums = vec![[0.0; 2]; 16_000];
        drums[..4_000].fill([0.30; 2]);
        drums[11_900..12_000].fill([0.30; 2]);
        drums[12_000..].fill([0.30; 2]);
        let beats: Vec<Beat> = (0..16)
            .map(|i| Beat {
                time: f64::from(i),
                bar: i / 4 + 1,
                count: (i % 4 + 1) as u32,
            })
            .collect();
        let analysis = Analysis {
            beats: vec![],
            downbeats: vec![],
            sections: vec![],
        };
        let result = markers(&analysis, &beats, &beats, &drums, rate, 0.0);
        assert_eq!(
            result
                .iter()
                .map(|m| (m.time, m.label.as_str()))
                .collect::<Vec<_>>(),
            vec![(4.0, "Break"), (12.0, "Drums in")]
        );
    }

    #[test]
    fn detects_a_sustained_drop_even_with_residual_audio() {
        let rate = 1_000;
        let mut drums = vec![[0.30; 2]; 14_000];
        drums[4_000..10_000].fill([0.14; 2]);
        drums[9_900..10_000].fill([0.30; 2]);
        let beats: Vec<_> = (0..28)
            .map(|i| Beat {
                time: f64::from(i) * 0.5,
                bar: i / 4 + 1,
                count: (i % 4 + 1) as u32,
            })
            .collect();
        let analysis = Analysis {
            beats: vec![],
            downbeats: vec![],
            sections: vec![],
        };
        let result = markers(&analysis, &beats, &beats, &drums, rate, 0.0);
        assert_eq!(
            result
                .iter()
                .map(|m| (m.time, m.label.as_str()))
                .collect::<Vec<_>>(),
            vec![(4.0, "Break"), (10.0, "Drums in")]
        );
    }

    #[test]
    fn variable_beat_times_and_drum_reentry_stay_aligned() {
        let analysis = Analysis {
            beats: vec![
                0.0, 0.50, 1.05, 1.61, 2.12, 2.60, 3.08, 3.60, 4.10, 4.64, 5.15, 5.70,
            ],
            downbeats: vec![0.0, 2.12, 4.10],
            sections: vec![],
        };
        let rate = 48_000;
        let (beats, lead) = beat_grid(&analysis, 6.0, 2, rate, false).unwrap();
        let lead_time = lead as f64 / f64::from(rate);
        assert_eq!(beats[0].bar, -2);
        assert_eq!(beats[4].bar, -1);
        assert!((beats[13].time - lead_time - 2.60).abs() < 1e-8);
        let mut drums = vec![[0.0; 2]; 6 * rate as usize];
        drums[(4.10 * f64::from(rate)) as usize..].fill([0.25; 2]);
        let inferred = markers(&analysis, &beats, &beats, &drums, rate, lead_time);
        assert_eq!(inferred.len(), 1);
        assert!((inferred[0].time - lead_time - 4.10).abs() < 1e-8);
        let click = make_click(&beats, drums.len() + lead, rate);
        let onset = ((lead_time + 4.10) * f64::from(rate)).round() as usize;
        assert_eq!(click[onset - 1], [0.0; 2]);
        assert!(click[onset][0] > 0.0);
    }
}
