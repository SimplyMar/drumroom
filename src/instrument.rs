use crate::session::Frame;
use anyhow::{Context, Result, ensure};
use arc_swap::ArcSwapOption;
use crossbeam_queue::ArrayQueue;
use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering::Relaxed},
    },
};
use vst3_host::{Plugin, Vst3Host, audio::BusAudioBuffers, midi::MidiEvent, window::PluginWindow};

pub const BLOCK: usize = 512;
const MIDI_CAPACITY: usize = 256;
const SECOND_CAPACITY: usize = 2048;

struct Instrument {
    plugin: Arc<Mutex<Plugin>>,
    buffers: Mutex<BusAudioBuffers>,
    rate: u32,
}

pub struct LiveDrums {
    pub mapping: arc_swap::ArcSwap<[u8; 128]>,
    pub last_choke: AtomicU32,
    pub pad_hits: AtomicU32,
    pub last_pad: AtomicU32,
    builtin: Mutex<crate::kit::Kit>,
    loaded: ArcSwapOption<Instrument>,
    midi: ArrayQueue<MidiEvent>,
    second: ArrayQueue<Frame>,
    pub second_active: AtomicBool,
    pub main_rate: AtomicU32,
    pub gain: AtomicU32,
    pub muted: AtomicBool,
    pub route: [AtomicBool; 2],
    pub input_hits: AtomicU32,
    pub last_note: AtomicU32,
    pub peak: AtomicU32,
    pub render_failed: AtomicBool,
}

impl LiveDrums {
    pub fn new() -> Self {
        Self {
            mapping: arc_swap::ArcSwap::from_pointee(identity()),
            last_choke: 0.into(),
            pad_hits: 0.into(),
            last_pad: 0.into(),
            builtin: Mutex::default(),
            loaded: ArcSwapOption::empty(),
            midi: ArrayQueue::new(MIDI_CAPACITY),
            second: ArrayQueue::new(SECOND_CAPACITY),
            second_active: false.into(),
            main_rate: 0.into(),
            gain: 0.5_f32.to_bits().into(),
            muted: false.into(),
            route: [true.into(), true.into()],
            input_hits: 0.into(),
            last_note: 0.into(),
            peak: 0.into(),
            render_failed: false.into(),
        }
    }

    pub fn push_midi(&self, bytes: &[u8]) {
        let Some(event) = MidiEvent::from_midi_bytes(bytes) else {
            return;
        };
        if let MidiEvent::NoteOn { note, velocity, .. } = event
            && velocity > 0
        {
            self.last_note
                .store((u32::from(note) << 8) | u32::from(velocity), Relaxed);
            self.input_hits.fetch_add(1, Relaxed);
        }
        if let MidiEvent::PolyAftertouch { note, pressure, .. } = event
            && pressure > 0
            && matches!(note, 49 | 51 | 53 | 59)
        {
            self.last_choke.store(note.into(), Relaxed);
        }
        let _ = self.midi.force_push(event);
    }

    pub fn render(&self, out: &mut [Frame], rate: u32, solo: bool) {
        out.fill([0.0; 2]);
        let loaded = self.loaded.load();
        let mut peak = 0.0_f32;
        if loaded.is_none() {
            if let Ok(mut kit) = self.builtin.try_lock() {
                for event in std::iter::from_fn(|| self.midi.pop()).take(MIDI_CAPACITY) {
                    match event {
                        MidiEvent::NoteOn { note, velocity, .. } => kit.hit(note, velocity, rate),
                        MidiEvent::PolyAftertouch { note, pressure, .. } if pressure > 0 => {
                            kit.choke(note, rate)
                        }
                        _ => {}
                    }
                }
                let gain = if solo || self.muted.load(Relaxed) {
                    0.
                } else {
                    f32::from_bits(self.gain.load(Relaxed))
                };
                kit.mix(out, gain);
                peak = out.iter().flatten().fold(0.0_f32, |p, v| p.max(v.abs()));
            }
        } else if let Some(instrument) = loaded.as_ref()
            && instrument.rate == rate
            && !self.render_failed.load(Relaxed)
            && let Ok(mut plugin) = instrument.plugin.try_lock()
            && let Ok(mut buffers) = instrument.buffers.try_lock()
        {
            for event in std::iter::from_fn(|| self.midi.pop()).take(MIDI_CAPACITY) {
                let _ = plugin.send_midi_event(event);
            }
            buffers.block_size = out.len();
            for bus in buffers.inputs.iter_mut() {
                for channel in &mut bus.channels {
                    channel.resize(out.len(), 0.0);
                    channel.fill(0.0);
                }
            }
            for bus in buffers.outputs.iter_mut() {
                for channel in &mut bus.channels {
                    channel.resize(out.len(), 0.0);
                    channel.fill(0.0);
                }
            }
            if plugin.process_bus_audio(&mut buffers).is_err() {
                self.render_failed.store(true, Relaxed);
            } else if !self.muted.load(Relaxed) && !solo {
                let gain = f32::from_bits(self.gain.load(Relaxed));
                for bus in buffers.outputs.iter().filter(|bus| bus.active) {
                    if let Some(left) = bus.channels.first() {
                        let right = bus.channels.get(1).unwrap_or(left);
                        for (frame, (&l, &r)) in out.iter_mut().zip(left.iter().zip(right)) {
                            frame[0] += l * gain;
                            frame[1] += r * gain;
                        }
                    }
                }
                peak = out
                    .iter()
                    .flatten()
                    .fold(0.0_f32, |peak, value| peak.max(value.abs()));
            }
        }
        let previous = f32::from_bits(self.peak.load(Relaxed));
        self.peak
            .store(peak.max(previous * 0.90).to_bits(), Relaxed);

        if self.second_active.load(Relaxed) && self.route[1].load(Relaxed) {
            for &frame in out.iter() {
                let _ = self.second.force_push(frame);
            }
        }
        if !self.route[0].load(Relaxed) {
            out.fill([0.0; 2]);
        }
    }

    pub fn clear_second(&self) {
        while self.second.pop().is_some() {}
    }

    pub fn second_frames_available(&self) -> usize {
        self.second.len()
    }

    pub fn second_frame(&self) -> Option<Frame> {
        if self.route[1].load(Relaxed) {
            self.second.pop()
        } else {
            None
        }
    }
}

pub struct MidiPort {
    port: MidiInputPort,
    pub name: String,
}

pub fn midi_ports() -> Result<Vec<MidiPort>> {
    let input = MidiInput::new("Drumroom")?;
    Ok(input
        .ports()
        .into_iter()
        .filter_map(|port| {
            let name = input.port_name(&port).ok()?;
            Some(MidiPort { port, name })
        })
        .collect())
}

pub fn connect_midi(port: &MidiPort, live: Arc<LiveDrums>) -> Result<MidiInputConnection<()>> {
    let mut input = MidiInput::new("Drumroom")?;
    input.ignore(Ignore::All);
    let mut router = PadRouter::default();
    input
        .connect(
            &port.port,
            "Drumroom drum input",
            move |_, message, _| router.receive(&live, message),
            (),
        )
        .map_err(|error| anyhow::anyhow!("Open {}: {}", port.name, error.kind()))
}

pub struct DrumKit {
    pub path: PathBuf,
    state_file: PathBuf,
    plugin: Arc<Mutex<Plugin>>,
    editor: PluginWindow,
}

impl DrumKit {
    pub fn open(live: &LiveDrums, vst: &Path, root: &Path) -> Result<Self> {
        ensure!(
            vst.extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("vst3"))
                && vst.exists(),
            "Select an installed .vst3 file or bundle."
        );
        let state_file = state_path(root, vst);
        if !state_file.exists()
            && vst
                .file_stem()
                .is_some_and(|s| s.eq_ignore_ascii_case("SSDSampler5"))
            && root.join("ssd-kit.vststate").is_file()
        {
            std::fs::create_dir_all(root.join("kits"))?;
            std::fs::copy(root.join("ssd-kit.vststate"), &state_file)?;
        }
        let rate = live.main_rate.load(Relaxed);
        ensure!(rate > 0, "Select a main audio output first.");
        let mut host = Vst3Host::builder()
            .sample_rate(f64::from(rate))
            .block_size(BLOCK)
            .input_channels(0)
            .output_channels(2)
            .build()?;
        let mut plugin = host.load_plugin(vst)?;
        match std::fs::read(&state_file) {
            Ok(state) => plugin
                .load_state(&state)
                .context("Restore the saved plug-in kit")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("Read the saved plug-in kit"),
        }
        plugin.start_processing()?;
        let buffers = Mutex::new(plugin.create_bus_audio_buffers(BLOCK)?);
        let plugin = Arc::new(Mutex::new(plugin));
        let editor = PluginWindow::new(plugin.clone());
        live.render_failed.store(false, Relaxed);
        live.loaded.store(Some(Arc::new(Instrument {
            plugin: plugin.clone(),
            buffers,
            rate,
        })));
        Ok(Self {
            plugin,
            editor,
            path: vst.to_owned(),
            state_file,
        })
    }

    pub fn close(&mut self, live: &LiveDrums) {
        live.loaded.store(None);
        live.render_failed.store(false, Relaxed);
        if let Ok(mut kit) = live.builtin.lock() {
            *kit = Default::default();
        }
        while live.midi.pop().is_some() {}
        live.clear_second();
        self.editor.close();
        if let Ok(mut plugin) = self.plugin.lock() {
            let _ = plugin.stop_processing();
        }
    }

    pub fn set_rate(&self, live: &LiveDrums, rate: u32) -> Result<()> {
        let mut plugin = self
            .plugin
            .lock()
            .map_err(|_| anyhow::anyhow!("Plug-in is unavailable"))?;
        let old_rate = plugin.sample_rate();
        if old_rate == f64::from(rate) {
            return Ok(());
        }
        plugin.stop_processing()?;
        if let Err(error) = plugin
            .reconfigure(f64::from(rate), BLOCK)
            .and_then(|()| plugin.start_processing())
        {
            let restored = plugin
                .reconfigure(old_rate, BLOCK)
                .and_then(|()| plugin.start_processing());
            live.render_failed.store(restored.is_err(), Relaxed);
            return Err(error).context("Change the plug-in sample rate");
        }
        let buffers = Mutex::new(plugin.create_bus_audio_buffers(BLOCK)?);
        live.clear_second();
        live.render_failed.store(false, Relaxed);
        live.loaded.store(Some(Arc::new(Instrument {
            plugin: self.plugin.clone(),
            buffers,
            rate,
        })));
        Ok(())
    }

    pub fn open_editor(&mut self) -> Result<()> {
        if !self.editor.is_open() {
            self.editor.open()?;
        }
        Ok(())
    }

    pub fn service_editor(&mut self) -> Result<bool> {
        if self.editor.closed_by_user() {
            self.editor.close();
        }
        let open = self.editor.is_open();
        if open {
            self.editor.service_platform_events()?;
        }
        Ok(open)
    }

    #[cfg(test)]
    pub fn latency_samples(&self) -> u32 {
        self.plugin.lock().unwrap().latency_samples()
    }

    pub fn save(&self) -> Result<()> {
        let state = self
            .plugin
            .lock()
            .map_err(|_| anyhow::anyhow!("Plug-in is unavailable"))?
            .save_state()?;
        let path = &self.state_file;
        let parent = path
            .parent()
            .context("No directory for drum kit settings")?;
        std::fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&state)?;
        file.persist(path)?;
        Ok(())
    }
}

fn state_path(root: &Path, path: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let id = Sha256::digest(path.to_string_lossy().to_lowercase().as_bytes());
    root.join("kits").join(format!("{id:x}.vststate"))
}

pub fn scan() -> Vec<PathBuf> {
    let mut dirs = vst3_host::discovery::scan_standard_paths();
    if let Some(common) = std::env::var_os("CommonProgramFiles") {
        dirs.push(PathBuf::from(common).join("VST3"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Programs/Common/VST3"));
    }
    vst3_host::discovery::scan_directories(&dirs).unwrap_or_default()
}

#[cfg(test)]
pub fn find_plugin(stem: &str) -> Result<PathBuf> {
    scan()
        .into_iter()
        .find(|p| p.file_stem().is_some_and(|s| s.eq_ignore_ascii_case(stem)))
        .with_context(|| format!("{stem} VST3 is missing"))
}

pub fn identity() -> [u8; 128] {
    std::array::from_fn(|i| i as u8)
}

pub fn tdx18() -> [u8; 128] {
    let mut map = identity();
    for (input, output) in [(35, 36), (22, 42), (26, 46), (50, 48), (47, 45), (43, 41)] {
        map[input] = output;
    }
    map
}

pub fn map_note(
    live: &LiveDrums,
    held: &mut [[Option<u8>; 128]; 16],
    status: u8,
    note: u8,
    velocity: u8,
) -> u8 {
    let slot = &mut held[(status & 15) as usize][note as usize];
    let mapped = live.mapping.load()[note as usize];
    match status >> 4 {
        9 if velocity > 0 => {
            live.last_pad.store(note as u32, Relaxed);
            live.pad_hits
                .fetch_add(1, std::sync::atomic::Ordering::Release);
            *slot = Some(mapped);
            mapped
        }
        10 => slot.unwrap_or(mapped),
        _ => slot.take().unwrap_or(mapped),
    }
}

// These two destinations are actions, never MIDI note numbers on the wire.
pub const CHOKE_LEFT: u8 = 128;
pub const CHOKE_RIDE: u8 = 129;

pub struct PadRouter {
    held: [[Option<u8>; 128]; 16],
    last_cymbal: [Option<u8>; 16],
    pressure_target: [Option<u8>; 16],
}

impl Default for PadRouter {
    fn default() -> Self {
        Self {
            held: [[None; 128]; 16],
            last_cymbal: [None; 16],
            pressure_target: [None; 16],
        }
    }
}

impl PadRouter {
    pub fn receive(&mut self, live: &LiveDrums, message: &[u8]) {
        let Some(&status) = message.first() else {
            return;
        };
        let channel = status & 15;
        let ch = channel as usize;
        match *message {
            [_, note, value] if note < 128 && matches!(status >> 4, 8..=10) => {
                let dest = map_note(live, &mut self.held, status, note, value);
                if matches!(dest, CHOKE_LEFT | CHOKE_RIDE) {
                    let cymbal = if dest == CHOKE_LEFT { 49 } else { 51 };
                    let pressure = if status >> 4 == 8 || value == 0 {
                        0
                    } else {
                        127
                    };
                    live.push_midi(&[0xa0 | channel, cymbal, pressure]);
                    return;
                }
                if status >> 4 == 9 && value > 0 && matches!(dest, 49 | 51 | 53 | 59 | 57 | 52 | 55)
                {
                    self.last_cymbal[ch] = Some(dest);
                }
                live.push_midi(&[status, dest, value]);
            }
            [_, pressure] if status >> 4 == 13 => {
                // Channel pressure carries no note. Pair its release with the same cymbal.
                let target = if pressure == 0 {
                    self.pressure_target[ch].take()
                } else {
                    let target = self.pressure_target[ch].or(self.last_cymbal[ch]);
                    self.pressure_target[ch] = target;
                    target
                };
                if let Some(note) = target {
                    live.push_midi(&[0xa0 | channel, note, pressure]);
                } else {
                    live.push_midi(message);
                }
            }
            _ => live.push_midi(message),
        }
    }
}

pub fn load_map(bytes: &[u8]) -> Option<[u8; 128]> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Current { targets: Vec<u8> },
        Legacy(Vec<u8>),
    }
    let (values, old) = match serde_json::from_slice(bytes).ok()? {
        Saved::Current { targets } => (targets, false),
        Saved::Legacy(values) => (values, true),
    };
    let mut map: [u8; 128] = values.try_into().ok()?;
    if map.iter().any(|&n| n > CHOKE_RIDE) {
        return None;
    }
    let mut legacy = tdx18();
    legacy[40] = 38;
    if old && map == legacy {
        map = tdx18();
    }
    Some(map)
}
