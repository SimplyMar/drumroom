use crate::{
    pipeline::{self, Progress, Reporter},
    session::{self, Beat, Session},
};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Serialize, Deserialize)]
pub struct GridCorrection {
    pub reference: Vec<Beat>,
    pub edit: GridEdit,
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GridEdit {
    pub shift_ms: f64,
    pub first_beat: Option<usize>,
    pub anchors: BTreeMap<usize, f64>,
}

impl GridEdit {
    pub fn is_empty(&self) -> bool {
        self.shift_ms == 0.0 && self.first_beat.is_none() && self.anchors.is_empty()
    }

    pub fn time(&self, beats: &[Beat], index: usize) -> f64 {
        let original = beats[index].time;
        let correction = |(i, target): (&usize, &f64)| *target - beats[*i].time;
        let left = self.anchors.range(..=index).next_back();
        let right = self.anchors.range(index..).next();
        let adjust = match (left, right) {
            (Some(a), Some(b)) if a.0 != b.0 => {
                let fraction =
                    (original - beats[*a.0].time) / (beats[*b.0].time - beats[*a.0].time);
                correction(a) + (correction(b) - correction(a)) * fraction
            }
            (Some(anchor), _) | (_, Some(anchor)) => correction(anchor),
            _ => 0.0,
        };
        original + adjust + self.shift_ms / 1_000.0
    }

    pub fn anchor(&mut self, index: usize, at: f64) {
        self.anchors.insert(index, at - self.shift_ms / 1_000.0);
    }

    pub fn apply(&self, original: &[Beat], duration: f64) -> Result<Vec<Beat>> {
        if self.is_empty() {
            return Ok(original.to_vec());
        }
        let song_start = original.partition_point(|beat| beat.bar < 0);
        let song_index = |index| (song_start..original.len()).contains(&index);
        ensure!(
            self.shift_ms.is_finite()
                && self.first_beat.is_none_or(song_index)
                && self
                    .anchors
                    .iter()
                    .all(|(&index, &target)| song_index(index)
                        && (0.0..duration).contains(&(target + self.shift_ms / 1_000.0))),
            "Keep timing anchors on song beats inside the timeline."
        );
        let mut song: Vec<_> = original
            .iter()
            .enumerate()
            .skip(song_start)
            .map(|(index, beat)| Beat {
                time: self.time(original, index),
                ..*beat
            })
            .collect();
        ensure!(
            song.windows(2).all(|pair| pair[1].time > pair[0].time),
            "Timing anchors cross. Move or remove an anchor so beats stay in order."
        );
        if let Some(index) = self.first_beat {
            ensure!(
                (0.0..duration).contains(&song[index - song_start].time),
                "Place the first beat inside the timeline."
            );
            for (i, beat) in song.iter_mut().enumerate() {
                let relative = (song_start + i) as i32 - index as i32;
                beat.bar = (relative.div_euclid(4) + 1).max(0);
                beat.count = relative.rem_euclid(4) as u32 + 1;
            }
        }
        song.retain(|beat| (0.0..duration).contains(&beat.time));
        let [first, second, ..] = song.as_slice() else {
            bail!("Keep at least two song beats inside the timeline.");
        };
        // Count back from the corrected start without moving the song audio.
        let step = second.time - first.time;
        let mut beats: Vec<_> = original[..song_start]
            .iter()
            .enumerate()
            .filter_map(|(i, beat)| {
                let time = first.time - (song_start - i) as f64 * step;
                // Allow for rounding to the nearest sample when the count-in was rendered.
                (time >= -0.000_02 && time.max(0.0) < first.time).then_some(Beat {
                    time: time.max(0.0),
                    ..*beat
                })
            })
            .collect();
        beats.extend(song);
        Ok(beats)
    }
}

pub fn reference(session: &Session) -> &[Beat] {
    session
        .grid_correction
        .as_ref()
        .map_or(&session.beats, |grid| &grid.reference)
}

pub fn render(session: &Session, edit: GridEdit, report: &Reporter) -> Result<Arc<Session>> {
    let reference = reference(session);
    let mut updated = session.clone();
    updated.beats = edit.apply(reference, updated.duration())?;
    updated.edited_grid = true;
    updated.grid_correction = Some(Arc::new(GridCorrection {
        reference: reference.to_vec(),
        edit,
    }));
    report(Progress {
        stage: "Beat grid",
        line: "Rendering click and cues".into(),
        fraction: None,
    });
    updated.tracks[2] = session::make_click(&updated.beats, updated.frames, updated.rate);
    updated.tracks[3] = pipeline::render_cues(&updated, &updated.markers, report)?;
    for index in [2, 3] {
        updated.waves[index] = session::wave(&updated.tracks[index]);
    }
    Ok(Arc::new(updated))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beats() -> Vec<Beat> {
        (0..16)
            .map(|i| Beat {
                time: f64::from(i) * 0.5,
                bar: if i < 4 { -1 } else { i / 4 },
                count: (i % 4 + 1) as u32,
            })
            .collect()
    }

    #[test]
    fn corrects_drift_between_anchors_and_sets_the_first_downbeat() {
        let mut edit = GridEdit {
            first_beat: Some(5),
            ..GridEdit::default()
        };
        edit.anchor(5, 2.6);
        edit.anchor(9, 4.8);
        edit.shift_ms = 25.0;
        let corrected = edit.apply(&beats(), 9.0).unwrap();
        let first = corrected
            .iter()
            .position(|beat| beat.bar == 1 && beat.count == 1)
            .unwrap();
        assert!((corrected[first].time - 2.625).abs() < 1e-9);
        assert!((corrected[first + 2].time - 3.725).abs() < 1e-9);
        assert!((corrected[first + 4].time - 4.825).abs() < 1e-9);
        assert_eq!(corrected[first + 4].bar, 2);
        assert_eq!(corrected[first - 1].bar, 0);
        let session = Session {
            stream: None,
            title: "Timing check".into(),
            rate: 48_000,
            bits: 24,
            lead: 2.0,
            frames: 9 * 48_000,
            beats: corrected,
            edited_grid: true,
            grid_correction: None,
            markers: Vec::new(),
            tracks: std::array::from_fn(|_| Vec::new().into()),
            waves: Default::default(),
        };
        // A marker still at the source audio time gets its cue on the edited grid.
        assert_eq!(
            session::cue_time(&session, 4.6),
            Some(session.beats[first].time)
        );
    }

    #[test]
    fn rejects_crossing_anchors() {
        let mut edit = GridEdit::default();
        edit.anchor(5, 4.0);
        edit.anchor(8, 3.0);
        assert!(edit.apply(&beats(), 9.0).is_err());
    }
}
