use crate::session::{self, Audio, Beat, Marker, Session, TRACKS};
use std::f32::consts::TAU;

pub fn session() -> Session {
    let rate = 48_000;
    let frames = rate as usize * 32;
    let beats: Vec<_> = (0..64)
        .map(|i| Beat {
            time: f64::from(i) * 0.5,
            bar: i / 4 + 1,
            count: (i % 4 + 1) as u32,
        })
        .collect();
    let mut backing = Vec::with_capacity(frames);
    let mut drums = Vec::with_capacity(frames);
    let mut bass = Vec::with_capacity(frames);
    let mut keys = Vec::with_capacity(frames);
    let mut noise = 27_u32;
    for i in 0..frames {
        let time = i as f32 / rate as f32;
        let beat = i / 24_000;
        let phase = time % 0.5;
        let chord = time % 2.0;
        let root = [55.0, 65.406, 49.0, 73.416][(beat / 4) % 4];
        let bass_envelope = (phase * 140.0).min(1.0) * (-phase * 6.0).exp();
        let low = (phase * TAU * root).sin() * bass_envelope * 0.16;
        let keys_envelope = (chord * 40.0).min(1.0) * (-chord * 0.9).exp();
        let third = if (beat / 4) % 4 == 0 { 1.189 } else { 1.26 };
        let left = ((chord * TAU * root * 4.0).sin() + (chord * TAU * root * 4.0 * third).sin())
            * keys_envelope
            * 0.048;
        let right = ((chord * TAU * root * 6.0).sin() + (chord * TAU * root * 8.0).sin())
            * keys_envelope
            * 0.041;

        noise ^= noise << 13;
        noise ^= noise >> 17;
        noise ^= noise << 5;
        let random = (noise as f32 / u32::MAX as f32) * 2.0 - 1.0;
        let kick = (TAU * (48.0 * phase + 2.5 * (1.0 - (-phase * 36.0).exp()))).sin()
            * (-phase * 31.0).exp()
            * 0.40;
        let snare = random * (-phase * 43.0).exp() * 0.28;
        let hat = random * (-(time % 0.25) * 120.0).exp() * 0.073;
        let attack = ((phase * 1_000.0) + 0.1).min(1.0);
        let drum = if beat % 2 == 0 { kick } else { snare } * attack + hat;
        backing.push([left + low, right + low]);
        drums.push([drum; 2]);
        bass.push([low; 2]);
        keys.push([left, right]);
    }
    let silence: Audio = vec![[0.0; 2]; frames].into();
    let tracks: [Audio; TRACKS] = [
        backing.into(),
        drums.into(),
        session::make_click(&beats, frames, rate),
        silence.clone(),
        bass.into(),
        silence,
        keys.into(),
    ];
    Session {
        stream: None,
        title: "Pocket Study · Practice Demo".into(),
        rate,
        bits: 24,
        lead: 0.0,
        frames,
        beats,
        edited_grid: false,
        grid_correction: None,
        markers: [
            (0.0, "In"),
            (8.0, "Pocket"),
            (16.0, "Variation"),
            (24.0, "Last pass"),
        ]
        .into_iter()
        .map(|(time, label)| Marker {
            time,
            label: label.into(),
            cue: false,
            drum_event: false,
        })
        .collect(),
        waves: tracks.each_ref().map(|track| session::wave(track)),
        tracks,
    }
}
