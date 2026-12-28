use crate::session::Frame;
use anyhow::{Context, Result, ensure};
use arc_swap::ArcSwapOption;
use crossbeam_queue::ArrayQueue;
use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort};
use std::{
    io::Write,
    path::PathBuf,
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
        let _ = self.midi.force_push(event);
    }

    pub fn render(&self, out: &mut [Frame], rate: u32, solo: bool) {
        out.fill([0.0; 2]);
        let loaded = self.loaded.load();
        let mut peak = 0.0_f32;
        if loaded.is_none() {
            if let Ok(mut kit) = self.builtin.try_lock() {
                for event in std::iter::from_fn(|| self.midi.pop()).take(MIDI_CAPACITY) {
                    if let MidiEvent::NoteOn { note, velocity, .. } = event {
                        kit.hit(note, velocity, rate);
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
    input
        .connect(
            &port.port,
            "Drumroom drum input",
            move |_, message, _| live.push_midi(message),
            (),
        )
        .map_err(|error| anyhow::anyhow!("Open {}: {}", port.name, error.kind()))
}

pub struct DrumKit {
    plugin: Arc<Mutex<Plugin>>,
    editor: PluginWindow,
}

impl DrumKit {
    pub fn open_ssd(live: &LiveDrums) -> Result<Self> {
        let common = std::env::var_os("CommonProgramFiles")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("ProgramFiles")
                    .map(|path| PathBuf::from(path).join("Common Files"))
            });
        let vst = common
            .into_iter()
            .map(|path| path.join("VST3"))
            .chain(vst3_host::discovery::scan_standard_paths())
            .map(|path| path.join("SSDSampler5.vst3"))
            .find(|path| path.exists())
            .context("Install Steven Slate Drums 5.5 Free to open this instrument.")?;
        let rate = live.main_rate.load(Relaxed);
        ensure!(rate > 0, "Select a main audio output first.");
        let mut host = Vst3Host::builder()
            .sample_rate(f64::from(rate))
            .block_size(BLOCK)
            .input_channels(0)
            .output_channels(2)
            .build()?;
        let mut plugin = host.load_plugin(vst)?;
        match std::fs::read(kit_path()) {
            Ok(state) => plugin
                .load_state(&state)
                .context("Restore the saved SSD kit")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("Read the saved SSD kit"),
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
        Ok(Self { plugin, editor })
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
            .map_err(|_| anyhow::anyhow!("SSD kit is unavailable"))?;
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
            return Err(error).context("Change the SSD sample rate");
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

    pub fn save(&self) -> Result<()> {
        let state = self
            .plugin
            .lock()
            .map_err(|_| anyhow::anyhow!("SSD kit is unavailable"))?
            .save_state()?;
        let path = kit_path();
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

fn kit_path() -> PathBuf {
    crate::pipeline::root().join("ssd-kit.vststate")
}
