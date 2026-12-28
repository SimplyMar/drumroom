//! Original electronic percussion. Fixed polyphony, no allocation on the audio thread.
use crate::session::Frame;
use std::f32::consts::TAU;

#[derive(Clone, Copy, Default)]
struct Voice {
    phase: f32,
    pitch: f32,
    sweep: f32,
    bend: f32,
    level: f32,
    decay: f32,
    noise: f32,
    pan: f32,
    open_hat: bool,
    note: u8,
}

#[derive(Default)]
pub struct Kit {
    voices: [Voice; 24],
    seed: u32,
    last_noise: f32,
}

impl Kit {
    pub fn hit(&mut self, note: u8, velocity: u8, rate: u32) {
        if velocity == 0 || rate == 0 {
            return;
        }
        // Body frequency, initial pitch drop, decay time, noise mix, stereo position.
        let (hz, drop, seconds, noise, pan) = match note {
            35 | 36 => (51., 135., 0.085, 0.015, 0.),
            37 => (820., 60., 0.023, 0.18, -0.1),
            40 => (326., 163., 0.046, 0.39, -0.1),
            38 | 39 => (184., 95., 0.065, 0.60, -0.08),
            41 | 43 => (94., 53., 0.14, 0.06, 0.36),
            45 | 47 => (128., 62., 0.115, 0.07, 0.1),
            48 | 50 => (166., 74., 0.105, 0.07, -0.24),
            42 | 44 => (6230., 0., 0.023, 0.88, -0.32),
            46 => (6230., 0., 0.15, 0.9, -0.32),
            49 | 52 | 55 | 57 => (3881., 160., 0.32, 0.95, if note == 49 { -0.5 } else { 0.5 }),
            51 | 53 | 59 => (2617., 34., 0.25, 0.72, 0.4),
            _ => return,
        };
        let step = TAU / rate as f32;
        if matches!(note, 42 | 44) {
            for v in &mut self.voices {
                if v.open_hat {
                    v.decay = (-500. / rate as f32).exp();
                }
            }
        }
        let slot = self
            .voices
            .iter_mut()
            .min_by(|a, b| a.level.total_cmp(&b.level))
            .unwrap();
        *slot = Voice {
            phase: 0.,
            pitch: hz * step,
            sweep: drop * step,
            bend: (-85. / rate as f32).exp(),
            level: 0.78 * velocity as f32 / 127.,
            decay: (-1. / (seconds * rate as f32)).exp(),
            noise,
            pan,
            open_hat: note == 46,
            note,
        };
    }

    pub fn choke(&mut self, note: u8, rate: u32) {
        for voice in &mut self.voices {
            if matches!((note, voice.note), (49, 49) | (51 | 53 | 59, 51 | 53 | 59)) {
                voice.decay = (-600. / rate.max(1) as f32).exp();
            }
        }
    }

    pub fn mix(&mut self, out: &mut [Frame], gain: f32) {
        for v in &mut self.voices {
            if v.level < 0.0001 {
                continue;
            }
            for frame in out.iter_mut() {
                self.seed = self.seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let n = self.seed as i32 as f32 / i32::MAX as f32;
                let hiss = (n - self.last_noise) * 0.6;
                self.last_noise = n;
                v.phase += v.pitch + v.sweep;
                if v.phase > TAU {
                    v.phase -= TAU;
                }
                v.sweep *= v.bend;
                let value = (v.phase.sin() * (1. - v.noise) + hiss * v.noise) * v.level * gain;
                frame[0] += value * (1. - v.pan);
                frame[1] += value * (1. + v.pan);
                v.level *= v.decay;
                if v.level < 0.0001 {
                    break;
                }
            }
        }
    }
}
