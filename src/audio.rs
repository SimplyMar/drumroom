use crate::instrument::{BLOCK, LiveDrums};
use crate::session::{Frame, Session, TRACKS};
use crate::sound_check::{Preview, Test};
use crate::tempo::PracticeAudio;
use anyhow::{Context, Result, bail};
use arc_swap::ArcSwapOption;
use cpal::{
    FromSample, SizedSample,
    traits::{DeviceTrait, HostTrait},
};
use serde::{Deserialize, Serialize};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed},
};

const NO_SEEK: u64 = u64::MAX;
const ALL_TRACKS: u32 = (1 << TRACKS) - 1;

fn all_routes() -> [u32; 2] {
    [ALL_TRACKS; 2]
}

#[derive(Clone, Copy, PartialEq)]
pub enum OutputBus {
    Main = 0,
    Second = 1,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
pub struct PlaybackProgress {
    pub cursor: u64,
    pub loop_a: u64,
    pub loop_b: u64,
    pub looping: bool,
    pub split: bool,
    pub expanded: bool,
    #[serde(default)]
    pub follow_tempo: bool,
    #[serde(default = "all_routes")]
    pub routes: [u32; 2],
    pub mute_mask: u32,
    pub solo_mask: u32,
    pub gain: [f32; TRACKS],
}

pub struct Transport {
    pub session: ArcSwapOption<Session>,
    pub practice_audio: ArcSwapOption<PracticeAudio>,
    pub live: Arc<LiveDrums>,
    pub sound_check: ArcSwapOption<Preview>,
    pub playing: AtomicBool,
    pub split: AtomicBool,
    pub expanded: AtomicBool,
    pub follow_tempo: AtomicBool,
    pub fixed_click: ArcSwapOption<FixedClick>,
    pub looping: AtomicBool,
    pub loop_a: AtomicU64,
    pub loop_b: AtomicU64,
    pub cursor: AtomicU64,
    pub seek: AtomicU64,
    second_seek: AtomicU64,
    pub routes: [AtomicU32; 2],
    pub mute_mask: AtomicU32,
    pub solo_mask: AtomicU32,
    pub gain: [AtomicU32; TRACKS],
    pub peaks: [AtomicU32; TRACKS],
    pub output_peaks: [AtomicU32; 2],
    pub second_peak: AtomicU32,
    pub second_gain: AtomicU32,
}

impl Transport {
    pub fn new() -> Self {
        Self {
            session: ArcSwapOption::empty(),
            practice_audio: ArcSwapOption::empty(),
            live: Arc::new(LiveDrums::new()),
            sound_check: ArcSwapOption::empty(),
            playing: false.into(),
            split: false.into(),
            expanded: false.into(),
            follow_tempo: false.into(),
            fixed_click: ArcSwapOption::empty(),
            looping: false.into(),
            loop_a: 0.into(),
            loop_b: 0.into(),
            cursor: 0.into(),
            seek: NO_SEEK.into(),
            second_seek: NO_SEEK.into(),
            routes: all_routes().map(AtomicU32::new),
            mute_mask: 2.into(),
            solo_mask: 0.into(),
            gain: [1.0_f32, 0.8, 0.4, 0.7, 1.0, 1.0, 1.0].map(|v| v.to_bits().into()),
            peaks: std::array::from_fn(|_| 0.into()),
            output_peaks: std::array::from_fn(|_| 0.into()),
            second_peak: 0.into(),
            second_gain: 1.0_f32.to_bits().into(),
        }
    }

    pub fn install(&self, session: Arc<Session>) {
        self.stop_sound_check();
        self.playing.store(false, Relaxed);
        self.looping.store(false, Relaxed);
        self.loop_a.store(0, Relaxed);
        self.loop_b.store(session.frames as u64, Relaxed);
        self.seek_to(0);
        self.follow_tempo.store(false, Relaxed);
        self.update_session(session);
    }

    pub fn update_session(&self, session: Arc<Session>) {
        self.practice_audio.store(None);
        self.fixed_click
            .store(FixedClick::from_session(&session).map(Arc::new));
        self.session.store(Some(session));
    }

    pub fn seek_to(&self, frame: u64) {
        if let Some(session) = self.session.load().as_ref()
            && let Some(stream) = &session.stream
        {
            stream.seek(frame as usize);
        }
        self.cursor.store(frame, Relaxed);
        self.seek.store(frame, Relaxed);
        self.second_seek.store(frame, Relaxed);
    }

    pub fn stop(&self) {
        self.stop_sound_check();
        self.playing.store(false, Relaxed);
        self.seek_to(0);
    }

    pub fn start_sound_check(&self, test: Test, channels: u16) {
        let split = self.split.load(Relaxed) && channels >= 2;
        if test.supported(channels, split) {
            let preview = Arc::new(Preview::new(test, split));
            self.playing.store(false, Relaxed);
            self.sound_check.store(Some(preview));
        }
    }

    pub fn stop_sound_check(&self) {
        self.sound_check.store(None);
    }

    pub fn set_split(&self, split: bool) {
        if self.split.load(Relaxed) != split {
            self.stop_sound_check();
            self.split.store(split, Relaxed);
        }
    }

    pub fn progress(&self) -> PlaybackProgress {
        PlaybackProgress {
            cursor: self.cursor.load(Relaxed),
            loop_a: self.loop_a.load(Relaxed),
            loop_b: self.loop_b.load(Relaxed),
            looping: self.looping.load(Relaxed),
            split: self.split.load(Relaxed),
            expanded: self.expanded.load(Relaxed),
            follow_tempo: self.follow_tempo.load(Relaxed),
            routes: self.routes.each_ref().map(|route| route.load(Relaxed)),
            mute_mask: self.mute_mask.load(Relaxed),
            solo_mask: self.solo_mask.load(Relaxed),
            gain: self
                .gain
                .each_ref()
                .map(|gain| f32::from_bits(gain.load(Relaxed))),
        }
    }

    pub fn restore_progress(&self, progress: PlaybackProgress, frames: u64) {
        let a = progress.loop_a.min(frames);
        let b = progress.loop_b.min(frames);
        self.loop_a.store(a, Relaxed);
        self.loop_b.store(b, Relaxed);
        self.looping.store(progress.looping && a < b, Relaxed);
        self.set_split(progress.split);
        self.expanded.store(progress.expanded, Relaxed);
        self.follow_tempo.store(progress.follow_tempo, Relaxed);
        for (route, mask) in self.routes.iter().zip(progress.routes) {
            route.store(mask & ALL_TRACKS, Relaxed);
        }
        self.mute_mask.store(progress.mute_mask, Relaxed);
        self.solo_mask.store(progress.solo_mask, Relaxed);
        for (gain, stored) in self.gain.iter().zip(progress.gain) {
            gain.store(stored.to_bits(), Relaxed);
        }
        self.seek_to(progress.cursor.min(frames));
    }
}

#[derive(Clone)]
pub struct OutputDevice {
    pub name: String,
    device: cpal::Device,
}

impl OutputDevice {
    fn new(device: cpal::Device) -> Self {
        let name = device.name().unwrap_or_else(|_| "Unnamed output".into());
        Self { name, device }
    }

    pub fn open(
        &self,
        transport: Arc<Transport>,
        bus: OutputBus,
        errors: impl FnMut(cpal::StreamError) + Send + 'static,
    ) -> Result<(cpal::Stream, u16, u32)> {
        let settings = self.device.default_output_config()?;
        let config = settings.config();
        let stream = match settings.sample_format() {
            cpal::SampleFormat::F32 => {
                stream::<f32>(&self.device, &config, transport, bus, errors)?
            }
            cpal::SampleFormat::F64 => {
                stream::<f64>(&self.device, &config, transport, bus, errors)?
            }
            cpal::SampleFormat::I16 => {
                stream::<i16>(&self.device, &config, transport, bus, errors)?
            }
            cpal::SampleFormat::I32 => {
                stream::<i32>(&self.device, &config, transport, bus, errors)?
            }
            cpal::SampleFormat::U16 => {
                stream::<u16>(&self.device, &config, transport, bus, errors)?
            }
            other => bail!("Unsupported output sample format {other}"),
        };
        Ok((stream, config.channels, config.sample_rate.0))
    }
}

pub fn output_devices() -> Result<Vec<OutputDevice>> {
    let mut devices: Vec<_> = cpal::default_host()
        .output_devices()?
        .map(OutputDevice::new)
        .collect();
    devices.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(devices)
}

pub fn requested_output(name: Option<&str>) -> Result<OutputDevice> {
    if let Some(name) = name {
        let mut matches = output_devices()?.into_iter().filter(|d| d.name == name);
        let device = matches
            .next()
            .with_context(|| format!("{name} is unavailable. Choose an output."))?;
        if matches.next().is_some() {
            bail!("Multiple outputs are named {name}. Choose an output.");
        }
        Ok(device)
    } else {
        cpal::default_host()
            .default_output_device()
            .map(OutputDevice::new)
            .context("No Windows default output. Choose an output.")
    }
}

fn stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    transport: Arc<Transport>,
    bus: OutputBus,
    errors: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream>
where
    T: SizedSample + FromSample<f32>,
{
    let mut render = output_renderer::<T>(
        config.channels as usize,
        config.sample_rate.0,
        transport,
        bus,
    );
    Ok(device.build_output_stream(config, move |data, _| render(data), errors, None)?)
}

pub(crate) fn output_renderer<T: SizedSample + FromSample<f32>>(
    channels: usize,
    rate: u32,
    transport: Arc<Transport>,
    bus: OutputBus,
) -> impl FnMut(&mut [T]) + Send + 'static {
    let output_rate = f64::from(rate);
    let mut live_block = [[0.0; 2]; BLOCK];
    let mut second_phase = 0.0_f64;
    let mut second_previous = [0.0; 2];
    let mut second_current = [0.0; 2];
    let mut second_buffered = false;
    let mut second_fade = 0.0_f32;
    let mut position = transport.cursor.load(Relaxed) as f64;
    let main = bus == OutputBus::Main;
    move |data: &mut [T]| {
        let session = transport.session.load();
        let seek = if main {
            &transport.seek
        } else {
            &transport.second_seek
        };
        let request = seek.swap(NO_SEEK, Relaxed);
        if request != NO_SEEK {
            position = request as f64;
        }
        let mut peaks = [0.0_f32; TRACKS];
        let mut outputs = [0.0_f32; 2];
        let check = transport.sound_check.load();
        if let Some(preview) = check.as_ref().filter(|preview| preview.active()) {
            if !main {
                data.fill(T::EQUILIBRIUM);
                return;
            }
            outputs = preview.render(data, channels, output_rate);
        } else {
            let playing = session
                .as_deref()
                .filter(|_| transport.playing.load(Relaxed));
            let mut mix = Mix::snapshot(&transport);
            mix.route(transport.routes[bus as usize].load(Relaxed));
            mix.split &= main;
            let click_grid = transport.fixed_click.load();
            let fixed = click_grid
                .as_deref()
                .filter(|_| !transport.follow_tempo.load(Relaxed));
            let practice = transport.practice_audio.load();
            let practice = practice.as_deref().filter(|practice| {
                playing.is_some_and(|song| std::ptr::eq(practice.source.as_ref(), song))
            });
            let speed = practice.map_or(1.0, PracticeAudio::speed);
            let mut step = playing.map_or(0.0, |song| f64::from(song.rate) * speed / output_rate);
            let a = transport.loop_a.load(Relaxed) as f64;
            let b = playing.map_or(0.0, |song| {
                transport.loop_b.load(Relaxed).min(song.frames as u64) as f64
            });
            let looping = transport.looping.load(Relaxed) && a < b;
            if let Some(song) = playing
                && !main
                && !looping
                && request == NO_SEEK
            {
                let primary = transport.cursor.load(Relaxed) as f64;
                let drift = (primary - position) / f64::from(song.rate);
                if drift.abs() > 0.025 {
                    step *= 1.0 + (drift * 0.08).clamp(-0.003, 0.003);
                }
            }
            let stems_solo = transport.solo_mask.load(Relaxed)
                & if transport.expanded.load(Relaxed) {
                    0x7f
                } else {
                    0x0f
                }
                != 0;
            let playing = playing.filter(|song| {
                if practice.is_some() {
                    return true;
                }
                if let Some(stream) = &song.stream {
                    if stream.error.get().is_some() {
                        transport.playing.store(false, Relaxed);
                        return false;
                    }
                    let end = (position + step * (data.len() / channels) as f64 + 1.) as usize;
                    if !stream.ready(position as usize, end, looping.then_some(a as usize), main) {
                        return false;
                    }
                    if looping
                        && end >= b as usize
                        && !stream.ready(
                            a as usize,
                            (a + step * (data.len() / channels) as f64 + 1.) as usize,
                            None,
                            false,
                        )
                    {
                        return false;
                    }
                }
                true
            });
            let input_ratio = f64::from(transport.live.main_rate.load(Relaxed)) / output_rate;
            let second_gain = f32::from_bits(transport.second_gain.load(Relaxed));
            for chunk in data.chunks_mut(channels * BLOCK) {
                let drum = &mut live_block[..chunk.len() / channels];
                if main {
                    transport.live.render(drum, rate, stems_solo);
                } else if input_ratio > 0.0 && transport.live.route[1].load(Relaxed) {
                    let needed = (drum.len() as f64 * input_ratio).ceil() as usize;
                    let available = transport.live.second_frames_available();
                    let target = needed + 256;
                    if available >= target {
                        second_buffered = true;
                    }
                    // Keep the speaker queue near one callback plus one IEM block.
                    let adjustment =
                        ((available as f64 - target as f64) * 0.000_01).clamp(-0.006, 0.006);
                    let ratio = input_ratio * (1.0 + adjustment);
                    for frame in drum.iter_mut() {
                        if second_buffered {
                            second_phase += ratio;
                            while second_phase >= 1.0 {
                                let Some(next) = transport.live.second_frame() else {
                                    second_buffered = false;
                                    second_phase = 0.0;
                                    break;
                                };
                                second_previous = second_current;
                                second_current = next;
                                second_phase -= 1.0;
                            }
                        }
                        let fade_step = if second_buffered { 0.03125 } else { -0.03125 };
                        second_fade = (second_fade + fade_step).clamp(0.0, 1.0);
                        if second_buffered {
                            let fraction = second_phase as f32;
                            *frame = std::array::from_fn(|channel| {
                                (second_previous[channel]
                                    + (second_current[channel] - second_previous[channel])
                                        * fraction)
                                    * second_fade
                            });
                        } else {
                            *frame = second_current.map(|sample| sample * second_fade);
                        }
                    }
                } else {
                    drum.fill([0.0; 2]);
                    second_phase = 0.0;
                    second_previous = [0.0; 2];
                    second_current = [0.0; 2];
                    second_buffered = false;
                    second_fade = 0.0;
                }
                for (output, &drum_frame) in chunk.chunks_exact_mut(channels).zip(drum.iter()) {
                    let mut signal = [0.0; 2];
                    if let Some(song) = playing {
                        if looping && position >= b {
                            position = a + (position - b) % (b - a);
                        }
                        if position < song.frames as f64 {
                            signal =
                                mix.frame_with_click(song, position, &mut peaks, fixed, practice);
                            position += step;
                        } else if main {
                            transport.playing.store(false, Relaxed);
                        }
                    }
                    if mix.split {
                        signal[1] += (drum_frame[0] + drum_frame[1]) * 0.5;
                    } else {
                        for (channel, live) in signal.iter_mut().zip(drum_frame) {
                            *channel += live;
                        }
                    }
                    if !main {
                        signal = speaker_level(signal, second_gain);
                    }
                    for (peak, value) in outputs.iter_mut().zip(signal) {
                        *peak = peak.max(value.abs());
                    }
                    write_frame(output, signal, mix.split);
                }
            }
            if let Some(song) = playing
                && main
                && seek.load(Relaxed) == NO_SEEK
            {
                transport
                    .cursor
                    .store((position as u64).min(song.frames as u64), Relaxed);
            }
        }
        if !main {
            let previous = f32::from_bits(transport.second_peak.load(Relaxed));
            let peak = outputs[0].max(outputs[1]).max(previous * 0.91);
            transport.second_peak.store(peak.to_bits(), Relaxed);
            return;
        }
        for (target, value) in transport
            .peaks
            .iter()
            .zip(peaks)
            .chain(transport.output_peaks.iter().zip(outputs))
        {
            let previous = f32::from_bits(target.load(Relaxed));
            target.store(value.max(previous * 0.91).to_bits(), Relaxed);
        }
    }
}

fn speaker_level(frame: Frame, gain: f32) -> Frame {
    let peak = frame[0].abs().max(frame[1].abs()) * gain;
    let excess = (peak - 0.55).max(0.0);
    let reduced = if excess > 0.0 {
        (0.55 + 0.4 * excess / (0.4 + excess)) / peak
    } else {
        1.0
    };
    frame.map(|sample| sample * gain * reduced)
}

pub(crate) fn write_frame<T: SizedSample + FromSample<f32>>(
    output: &mut [T],
    [left, right]: Frame,
    split: bool,
) -> Frame {
    let (left, right) = if output.len() == 1 {
        // Preserve the music-only feed if the default device is mono in Live Split.
        (if split { left } else { (left + right) * 0.5 }, 0.0)
    } else {
        (left, right)
    };
    let left = left.clamp(-1.0, 1.0);
    let right = right.clamp(-1.0, 1.0);
    output[0] = T::from_sample(left);
    if output.len() >= 2 {
        output[1] = T::from_sample(right);
        output[2..].fill(T::EQUILIBRIUM);
    }
    [left, right]
}

pub(crate) fn route_mix(music: Frame, monitor: Frame, split: bool) -> Frame {
    if split {
        let backing = (music[0] + music[1]) * 0.5;
        [backing, backing + (monitor[0] + monitor[1]) * 0.5]
    } else {
        [music[0] + monitor[0], music[1] + monitor[1]]
    }
}

pub struct FixedClick {
    pub bpm: f64,
    period: f64,
    origin: f64,
    accents: [crate::session::Audio; 2],
}

impl FixedClick {
    fn from_session(session: &Session) -> Option<Self> {
        let first = session
            .beats
            .iter()
            .find(|beat| beat.bar >= 0 && beat.count == 1)?;
        let mut intervals: Vec<_> = session
            .beats
            .windows(2)
            .filter(|pair| pair[0].bar >= 0)
            .map(|pair| pair[1].time - pair[0].time)
            .filter(|seconds| (0.12..=3.0).contains(seconds))
            .collect();
        if intervals.is_empty() {
            return None;
        }
        let seconds = crate::session::median(&mut intervals);
        let pulses = [1, 2].map(|count| {
            let beat = crate::session::Beat {
                time: 0.0,
                bar: 1,
                count,
            };
            crate::session::make_click(&[beat], (session.rate / 20) as usize, session.rate)
        });
        Some(Self {
            bpm: 60.0 / seconds,
            period: seconds * f64::from(session.rate),
            origin: first.time * f64::from(session.rate),
            accents: pulses,
        })
    }

    #[cfg(test)]
    fn sample(&self, position: f64) -> Frame {
        self.sample_at_speed(position, 1.0)
    }

    fn sample_at_speed(&self, position: f64, speed: f64) -> Frame {
        let from_origin = position - self.origin;
        let beat = (from_origin / self.period).floor() as i64;
        let within = ((from_origin - beat as f64 * self.period) / speed).round() as usize;
        self.accents[usize::from(beat.rem_euclid(4) != 0)]
            .get(within)
            .copied()
            .unwrap_or([0.0; 2])
    }
}

struct Mix {
    gain: [f32; TRACKS],
    split: bool,
}

impl Mix {
    fn snapshot(state: &Transport) -> Self {
        let expanded = state.expanded.load(Relaxed);
        let mute = state.mute_mask.load(Relaxed);
        let solo = state.solo_mask.load(Relaxed) & if expanded { 0x7e } else { 0x0f };
        let music_solo = expanded && state.solo_mask.load(Relaxed) & 1 != 0;
        let gain = |index: usize| f32::from_bits(state.gain[index].load(Relaxed));
        Self {
            split: state.split.load(Relaxed),
            gain: std::array::from_fn(|i| {
                let music_child = i >= 4;
                let visible = if expanded { i != 0 } else { !music_child };
                let audible = mute & (1 << i) == 0 && (!music_child || mute & 1 == 0);
                let selected = if music_solo {
                    (music_child && (solo & 0x70 == 0 || solo & (1 << i) != 0))
                        || (!music_child && solo & (1 << i) != 0)
                } else {
                    solo == 0 || solo & (1 << i) != 0
                };
                if visible && audible && selected {
                    gain(i) * if music_child { gain(0) } else { 1.0 }
                } else {
                    0.0
                }
            }),
        }
    }

    fn route(&mut self, routes: u32) {
        for (i, gain) in self.gain.iter_mut().enumerate() {
            if routes & (1 << i) == 0 || i >= 4 && routes & 1 == 0 {
                *gain = 0.0;
            }
        }
    }

    #[cfg(test)]
    fn frame(&self, session: &Session, position: f64, peaks: &mut [f32; TRACKS]) -> Frame {
        self.frame_with_click(session, position, peaks, None, None)
    }

    fn frame_with_click(
        &self,
        session: &Session,
        position: f64,
        peaks: &mut [f32; TRACKS],
        fixed: Option<&FixedClick>,
        practice: Option<&PracticeAudio>,
    ) -> Frame {
        let speed = practice.map_or(1.0, PracticeAudio::speed);
        let sample_position = position / speed;
        let index = sample_position as usize;
        let fraction = (sample_position - index as f64) as f32;
        let mut music = [0.0; 2];
        let mut monitor = [0.0; 2];
        for (i, (peak, &gain)) in peaks.iter_mut().zip(&self.gain).enumerate() {
            if gain == 0.0 {
                continue;
            }
            let frame = if let Some(click) = fixed.filter(|_| i == 2) {
                click
                    .sample_at_speed(position, speed)
                    .map(|value| value * gain)
            } else {
                let samples = practice.map_or(&*session.tracks[i], |audio| audio.track(i));
                let (x, y) = if samples.is_empty()
                    && let Some(stream) = session.stream.as_ref()
                {
                    stream.pair(i, index)
                } else {
                    let x = samples.get(index).copied().unwrap_or([0.; 2]);
                    (x, samples.get(index + 1).copied().unwrap_or(x))
                };
                std::array::from_fn(|c| (x[c] + (y[c] - x[c]) * fraction) * gain)
            };
            *peak = peak.max(frame[0].abs()).max(frame[1].abs());
            let bus = if i == 0 || i >= 4 {
                &mut music
            } else {
                &mut monitor
            };
            for c in 0..2 {
                bus[c] += frame[c];
            }
        }
        peaks[0] = peaks[0].max(music[0].abs()).max(music[1].abs());
        route_mix(music, monitor, self.split)
    }
}

pub fn db(value: f32) -> f32 {
    if value <= 0.0 {
        -80.0
    } else {
        (20.0 * value.log10()).max(-80.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Beat;

    fn session() -> Session {
        let tracks = [
            [0.20, 0.40],
            [0.10, 0.10],
            [0.50, 0.50],
            [0.14, 0.14],
            [0.06, 0.14],
            [0.05, 0.05],
            [0.09, 0.21],
        ]
        .map(|frame| Arc::from([frame; 2]));
        Session {
            stream: None,
            edited_grid: false,
            grid_correction: None,
            title: "Routing fixture".into(),
            rate: 48_000,
            bits: 24,
            lead: 0.0,
            frames: 2,
            beats: vec![Beat {
                time: 0.0,
                bar: 1,
                count: 1,
            }],
            markers: vec![],
            tracks,
            waves: std::array::from_fn(|_| vec![]),
        }
    }

    #[test]
    fn fixed_click_keeps_the_median_period_on_an_uneven_grid() {
        let mut s = session();
        s.beats = [0.2, 0.7, 1.21, 1.71, 2.20]
            .into_iter()
            .enumerate()
            .map(|(i, time)| Beat {
                time,
                bar: (i / 4 + 1) as i32,
                count: (i % 4 + 1) as u32,
            })
            .collect();
        let click = FixedClick::from_session(&s).unwrap();
        let at = |second| click.sample(second * f64::from(s.rate))[0].abs();
        assert!((click.bpm - 120.0).abs() < 0.001);
        assert!(at(1.202) > 0.05);
        assert_eq!(at(1.26), 0.0);
    }

    #[test]
    fn two_output_routes_can_send_backing_and_click_independently() {
        let s = session();
        let state = Transport::new();
        let mut main = Mix::snapshot(&state);
        let mut second = Mix::snapshot(&state);
        main.route(1);
        second.route(1 << 2);
        let mut peaks = [0.0; TRACKS];
        assert_eq!(main.frame(&s, 0.0, &mut peaks), [0.20, 0.40]);
        assert_eq!(second.frame(&s, 0.0, &mut peaks), [0.20, 0.20]);
    }

    #[test]
    fn live_split_keeps_monitor_signals_out_of_foh() {
        let s = session();
        let state = Transport::new();
        let mut peaks = [0.0; TRACKS];
        state.split.store(true, Relaxed);
        state.mute_mask.store(0, Relaxed);
        let [left, right] = Mix::snapshot(&state).frame(&s, 0.5, &mut peaks);
        assert!((left - 0.30).abs() < 1e-6);
        assert!((right - (0.30 + 0.10 * 0.8 + 0.50 * 0.4 + 0.14 * 0.7)).abs() < 1e-6);

        state.solo_mask.store(1 << 2, Relaxed);
        let [left, right] = Mix::snapshot(&state).frame(&s, 0.5, &mut peaks);
        assert_eq!(left, 0.0);
        assert!((right - 0.20).abs() < 1e-6);
    }

    #[test]
    fn expanding_music_replaces_the_backing_bus_and_respects_group_mute() {
        let s = session();
        let state = Transport::new();
        let mut peaks = [0.0; TRACKS];
        state.mute_mask.store(0x0e, Relaxed);
        let collapsed = Mix::snapshot(&state).frame(&s, 0.0, &mut peaks);
        state.expanded.store(true, Relaxed);
        let expanded = Mix::snapshot(&state).frame(&s, 0.0, &mut peaks);
        for channel in 0..2 {
            assert!((collapsed[channel] - expanded[channel]).abs() < 1e-6);
        }
        state.mute_mask.fetch_or(1, Relaxed);
        assert_eq!(Mix::snapshot(&state).frame(&s, 0.0, &mut peaks), [0.0; 2]);
    }

    #[test]
    fn sound_check_pauses_at_the_playhead_and_respects_device_and_routing_changes() {
        let state = Transport::new();
        state.install(Arc::new(session()));
        state.seek_to(1);
        state.playing.store(true, Relaxed);
        let progress = state.progress();

        state.start_sound_check(Test::Foh, 2);
        assert!(state.sound_check.load().is_none());
        assert!(state.playing.load(Relaxed));
        state.start_sound_check(Test::Cue, 2);
        assert!(state.sound_check.load().as_ref().unwrap().active());
        assert!(!state.playing.load(Relaxed));
        assert_eq!(state.progress(), progress);

        state.set_split(true);
        assert!(state.sound_check.load().is_none());
        state.start_sound_check(Test::Iem, 1);
        assert!(state.sound_check.load().is_none());
        state.start_sound_check(Test::Iem, 2);
        assert_eq!(state.sound_check.load().as_ref().unwrap().test, Test::Iem);
        state.stop_sound_check();
        assert_eq!(state.progress().cursor, progress.cursor);
        assert!(!state.playing.load(Relaxed));
    }
}
