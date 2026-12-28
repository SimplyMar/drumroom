//! Bounded read-ahead for bit-exact sessions. The audio thread only reads published blocks.
use crate::{
    codec::{BLOCK, Source, Tracks},
    session::{Audio, Frame, Session, TRACKS},
};
use anyhow::Result;
use arc_swap::ArcSwapOption;
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

pub struct Stream {
    source: Source,
    slots: Vec<ArcSwapOption<Tracks>>,
    cursor: AtomicUsize,
    anchor: AtomicUsize,
    pub error: OnceLock<String>,
}
impl Stream {
    pub fn open(source: Source) -> Result<Arc<Self>> {
        let slots: Vec<_> = (0..source.count())
            .map(|_| ArcSwapOption::empty())
            .collect();
        slots[0].store(Some(Arc::new(source.block(0)?)));
        let stream = Arc::new(Self {
            source,
            slots,
            cursor: 0.into(),
            anchor: usize::MAX.into(),
            error: OnceLock::new(),
        });
        let weak = Arc::downgrade(&stream);
        std::thread::Builder::new()
            .name("Drumroom read-ahead".into())
            .spawn(move || {
                let mut resident = vec![0];
                loop {
                    let Some(cache) = weak.upgrade() else {
                        break;
                    };
                    let at = cache.cursor.load(Relaxed);
                    let anchor = cache.anchor.load(Relaxed);
                    let wanted = |i: usize| i.abs_diff(at) <= 3 || i.abs_diff(anchor) <= 1;
                    resident.retain(|&i| {
                        if wanted(i) {
                            true
                        } else {
                            cache.slots[i].store(None);
                            false
                        }
                    });
                    for i in [
                        at,
                        at + 1,
                        anchor,
                        anchor.saturating_add(1),
                        at + 2,
                        at + 3,
                        at.saturating_sub(1),
                    ] {
                        if cache.cursor.load(Relaxed) != at {
                            break;
                        }
                        if let Some(slot) = cache.slots.get(i)
                            && slot.load().is_none()
                        {
                            match cache.source.block(i) {
                                Ok(v) => {
                                    slot.store(Some(Arc::new(v)));
                                    resident.push(i);
                                }
                                Err(e) => {
                                    let _ = cache.error.set(format!("Read session audio: {e:#}"));
                                    return;
                                }
                            }
                        }
                    }
                    drop(cache);
                    std::thread::sleep(Duration::from_millis(6));
                }
            })?;
        Ok(stream)
    }
    pub fn seek(&self, frame: usize) {
        self.cursor
            .store((frame / BLOCK).min(self.slots.len() - 1), Relaxed);
    }
    pub fn ready(&self, at: usize, last: usize, anchor: Option<usize>, main: bool) -> bool {
        let pos = at.min(self.source.frames - 1) / BLOCK;
        if main {
            self.seek(at);
            self.anchor
                .store(anchor.map_or(usize::MAX, |v| v / BLOCK), Relaxed);
        }
        self.slots[pos].load().is_some()
            && self.slots[last.min(self.source.frames - 1) / BLOCK]
                .load()
                .is_some()
    }
    pub fn pair(&self, track: usize, frame: usize) -> (Frame, Frame) {
        let block = frame / BLOCK;
        let i = frame % BLOCK;
        let Some(slot) = self.slots.get(block) else {
            return ([0.; 2], [0.; 2]);
        };
        let guard = slot.load();
        let Some(chunk) = guard.as_ref() else {
            return ([0.; 2], [0.; 2]);
        };
        let x = chunk[track][i];
        let y = chunk[track]
            .get(i + 1)
            .copied()
            .or_else(|| {
                self.slots
                    .get(block + 1)?
                    .load()
                    .as_ref()
                    .map(|v| v[track][0])
            })
            .unwrap_or(x);
        (x, y)
    }
}
impl Session {
    /// Non-realtime operations that require contiguous buffers preserve edited tracks.
    pub fn full_audio(&self) -> Result<[Audio; TRACKS]> {
        let Some(stream) = &self.stream else {
            return Ok(self.tracks.clone());
        };
        let mut all: Tracks = std::array::from_fn(|_| Vec::new());
        for track in &mut all {
            track.try_reserve_exact(self.frames)?;
        }
        for i in 0..stream.source.count() {
            let block = stream.source.block(i)?;
            for (dst, src) in all.iter_mut().zip(block) {
                dst.extend_from_slice(&src);
            }
        }
        let mut tracks = all.map(Audio::from);
        for (dst, override_audio) in tracks.iter_mut().zip(&self.tracks) {
            if !override_audio.is_empty() {
                *dst = override_audio.clone();
            }
        }
        Ok(tracks)
    }
}
