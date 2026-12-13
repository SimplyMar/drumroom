use crate::{
    audio,
    instrument::{self, DrumKit, LiveDrums, MidiPort},
    pipeline,
};
use eframe::egui::{self, Color32};
use midir::MidiInputConnection;
use std::{
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};

struct NoteTest {
    note: u8,
    label: &'static str,
    release: Option<Instant>,
    until: Instant,
    peak: f32,
}

pub struct DrumPanel {
    live: Arc<LiveDrums>,
    kit: Option<DrumKit>,
    port: Option<(String, MidiInputConnection<()>)>,
    ports: Vec<MidiPort>,
    message: String,
    test: Option<NoteTest>,
}

impl DrumPanel {
    pub fn new(live: Arc<LiveDrums>) -> Self {
        let mut panel = Self {
            live,
            kit: None,
            port: None,
            ports: Vec::new(),
            message: String::new(),
            test: None,
        };
        panel.scan_ports();
        let preferred = std::fs::read_to_string(pipeline::root().join("midi-input.txt")).ok();
        let candidate = panel
            .ports
            .iter()
            .position(|port| Some(port.name.as_str()) == preferred.as_deref())
            .or_else(|| {
                panel.ports.iter().position(|port| {
                    let name = port.name.to_ascii_uppercase();
                    name.contains("DDRUM") || name.contains("TDX-18")
                })
            });
        if let Some(index) = candidate {
            panel.select_port(index);
        }
        panel
    }

    fn scan_ports(&mut self) {
        match instrument::midi_ports() {
            Ok(ports) => self.ports = ports,
            Err(error) => self.message = format!("MIDI input: {error:#}"),
        }
    }

    fn select_port(&mut self, index: usize) {
        let port = &self.ports[index];
        if self
            .port
            .as_ref()
            .is_some_and(|(name, _)| *name == port.name)
        {
            return;
        }
        match instrument::connect_midi(port, self.live.clone()) {
            Ok(connection) => {
                self.port = Some((port.name.clone(), connection));
                self.message.clear();
                let root = pipeline::root();
                if let Err(error) = std::fs::create_dir_all(&root)
                    .and_then(|()| std::fs::write(root.join("midi-input.txt"), &port.name))
                {
                    self.message = format!("Could not remember MIDI input: {error}");
                }
            }
            Err(error) => self.message = error.to_string(),
        }
    }

    pub fn set_rate(&self, rate: u32) -> anyhow::Result<()> {
        if let Some(kit) = &self.kit {
            kit.set_rate(&self.live, rate)?;
        }
        Ok(())
    }

    pub fn menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Drums", |ui| {
            ui.set_min_width(260.0);
            ui.heading("Live drums");
            ui.separator();
            let mut new_port = None;
            let selected = self.port.as_ref().map_or("No MIDI input", |(name, _)| name);
            egui::ComboBox::from_id_salt("drum-midi-input")
                .selected_text(selected)
                .width(165.0)
                .show_ui(ui, |ui| {
                    for (index, port) in self.ports.iter().enumerate() {
                        if ui
                            .selectable_label(port.name == selected, &port.name)
                            .clicked()
                        {
                            new_port = Some(index);
                        }
                    }
                });
            if let Some(index) = new_port {
                self.select_port(index);
            }
            ui.horizontal(|ui| {
                if ui.button("Refresh MIDI").clicked() {
                    self.scan_ports();
                }
                if ui
                    .add_enabled(self.port.is_some(), egui::Button::new("Disconnect"))
                    .clicked()
                {
                    self.port = None;
                    let root = pipeline::root();
                    let _ = std::fs::remove_file(root.join("midi-input.txt"));
                }
            });
            if self.port.is_some() {
                ui.ctx().request_repaint_after(Duration::from_millis(33));
            }
            let hits = self.live.input_hits.load(Relaxed);
            if hits > 0 {
                let last = self.live.last_note.load(Relaxed);
                ui.label(format!(
                    "{hits} MIDI hits · note {} · velocity {}",
                    last >> 8,
                    last & 0xff
                ));
            } else {
                ui.label("Waiting for a MIDI hit");
            }
            ui.separator();
            if let Some(kit) = &mut self.kit {
                ui.label("Steven Slate Drums 5.5");
                ui.horizontal(|ui| {
                    if ui.button("Open kit editor").clicked()
                        && let Err(error) = kit.open_editor()
                    {
                        self.message = format!("{error:#}");
                    }
                    if ui.button("Save kit").clicked() {
                        self.message = match kit.save() {
                            Ok(()) => "SSD kit saved".into(),
                            Err(error) => format!("{error:#}"),
                        };
                    }
                });
                let unload = ui
                    .horizontal(|ui| {
                        for (label, note) in [("Kick", 36), ("Snare", 38), ("Hi-hat", 42)] {
                            if ui
                                .add_enabled(self.test.is_none(), egui::Button::new(label))
                                .on_hover_text(format!("Send a synthetic MIDI note for {label}"))
                                .clicked()
                            {
                                let now = Instant::now();
                                self.live.peak.store(0, Relaxed);
                                self.test = Some(NoteTest {
                                    note,
                                    label,
                                    release: Some(now + Duration::from_millis(140)),
                                    until: now + Duration::from_millis(900),
                                    peak: 0.0,
                                });
                                self.live.push_midi(&[0x99, note, 100]);
                                self.message = format!("Sending MIDI note {note}");
                            }
                        }
                        ui.button("Unload").clicked()
                    })
                    .inner;
                if unload {
                    self.close();
                    return;
                }
                let mut db = audio::db(f32::from_bits(self.live.gain.load(Relaxed))).max(-60.0);
                if ui
                    .add(egui::Slider::new(&mut db, -60.0..=6.0).suffix(" dB"))
                    .changed()
                {
                    let gain = if db <= -60.0 {
                        0.0
                    } else {
                        10.0_f32.powf(db / 20.0)
                    };
                    self.live.gain.store(gain.to_bits(), Relaxed);
                }
                ui.horizontal(|ui| {
                    for (label, value) in [
                        ("Mute", &self.live.muted),
                        ("Main", &self.live.route[0]),
                        ("Second", &self.live.route[1]),
                    ] {
                        let mut checked = value.load(Relaxed);
                        if ui.checkbox(&mut checked, label).changed() {
                            value.store(checked, Relaxed);
                        }
                    }
                });
            } else if ui.button("Load SSD 5.5 Free").clicked() {
                match DrumKit::open_ssd(&self.live) {
                    Ok(mut kit) => {
                        self.message = match kit.open_editor() {
                            Ok(()) => "Choose a kit in the SSD editor, then save it here.".into(),
                            Err(error) => format!("SSD loaded. Editor: {error:#}"),
                        };
                        self.kit = Some(kit);
                        ui.close_menu();
                    }
                    Err(error) => self.message = format!("{error:#}"),
                }
            }
            if self.live.render_failed.load(Relaxed) {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "SSD stopped processing. Unload and reload the kit.",
                );
            }
            if !self.message.is_empty() {
                ui.label(&self.message);
            }
        });
    }

    pub fn tick(&mut self, ctx: &egui::Context) {
        if let Some(kit) = &mut self.kit {
            match kit.service_editor() {
                Ok(true) => ctx.request_repaint_after(Duration::from_millis(35)),
                Err(error) => self.message = format!("SSD editor: {error:#}"),
                Ok(false) => {}
            }
            let now = Instant::now();
            if let Some(test) = &mut self.test {
                if test.release.is_some_and(|off| now >= off) {
                    self.live.push_midi(&[0x89, test.note, 0]);
                    test.release = None;
                }
                test.peak = test.peak.max(f32::from_bits(self.live.peak.load(Relaxed)));
                if now >= test.until {
                    self.message = if test.peak > 0.0001 {
                        format!("Test {} · {:.1} dBFS", test.label, audio::db(test.peak))
                    } else {
                        format!(
                            "{} was silent. Load a kit in SSD and check mute and solo.",
                            test.label
                        )
                    };
                    self.test = None;
                } else {
                    ctx.request_repaint_after(Duration::from_millis(25));
                }
            }
        }
    }

    pub fn close(&mut self) {
        if let Some(mut kit) = self.kit.take() {
            kit.close(&self.live);
            self.test = None;
            self.message.clear();
        }
    }
}
