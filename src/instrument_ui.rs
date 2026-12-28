use crate::{
    audio,
    instrument::{self, DrumKit, LiveDrums, MidiPort},
    pipeline,
};
use eframe::egui::{self, Color32};
use midir::MidiInputConnection;
use std::{
    path::{Path, PathBuf},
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
    plugins: Vec<PathBuf>,
    restore: Option<PathBuf>,
    mapping_open: bool,
    source: u8,
    learn: Option<u32>,
    port: Option<(String, MidiInputConnection<()>)>,
    ports: Vec<MidiPort>,
    message: String,
    test: Option<NoteTest>,
}

impl DrumPanel {
    pub fn new(live: Arc<LiveDrums>) -> Self {
        let root = pipeline::root();
        let mut plugins = instrument::scan();
        let restore = std::fs::read(root.join("last-vst3.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PathBuf>(&bytes).ok());
        if let Some(path) = &restore
            && path.exists()
            && !plugins.contains(path)
        {
            plugins.push(path.clone());
        }
        if let Ok(bytes) = std::fs::read(root.join("pads.json"))
            && let Some(map) = instrument::load_map(&bytes)
        {
            live.mapping.store(Arc::new(map));
        }
        let mut panel = Self {
            plugins,
            restore,
            mapping_open: false,
            source: 36,
            learn: None,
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
            if ui.button("Pad mapping · MIDI Learn").clicked() {
                self.mapping_open = true;
                ui.close_menu();
            }
            ui.separator();
            self.kit_controls(ui);
            if self.live.render_failed.load(Relaxed) {
                ui.colored_label(
                    Color32::LIGHT_RED,
                    "Plug-in stopped processing. Unload and reload the kit.",
                );
            }
            if !self.message.is_empty() {
                ui.label(&self.message);
            }
        });
    }

    fn kit_controls(&mut self, ui: &mut egui::Ui) {
        let mut selected = None;
        let current = self
            .kit
            .as_ref()
            .map(|k| plugin_name(&k.path))
            .unwrap_or_else(|| "Studio kit · Built in".into());
        ui.strong("Sound engine");
        egui::ComboBox::from_id_salt("vst3-choice")
            .width(244.)
            .selected_text(current)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(self.kit.is_none(), "Studio kit · Built in")
                    .clicked()
                {
                    selected = Some(None);
                }
                for path in &self.plugins {
                    if ui
                        .selectable_label(
                            self.kit.as_ref().is_some_and(|k| k.path == *path),
                            plugin_name(path),
                        )
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        selected = Some(Some(path.clone()));
                    }
                }
            });
        ui.horizontal(|ui| {
            if ui.button("Rescan").clicked() {
                self.plugins = instrument::scan();
                if let Some(kit) = &self.kit
                    && !self.plugins.contains(&kit.path)
                {
                    self.plugins.push(kit.path.clone());
                }
                self.message = format!("Found {} VST3 modules", self.plugins.len());
            }
            if ui.button("Browse file").clicked()
                && let Some(p) = rfd::FileDialog::new()
                    .add_filter("VST3", &["vst3"])
                    .pick_file()
            {
                selected = Some(Some(p));
            }
            if ui
                .button("Bundle")
                .on_hover_text("Choose a .vst3 folder")
                .clicked()
                && let Some(p) = rfd::FileDialog::new().pick_folder()
            {
                selected = Some(Some(p));
            }
        });
        if let Some(path) = selected {
            self.switch(path, true);
        }
        if let Some(kit) = &mut self.kit {
            ui.horizontal(|ui| {
                if ui.button("Open kit editor").clicked()
                    && let Err(e) = kit.open_editor()
                {
                    self.message = format!("{e:#}");
                }
                if ui.button("Save kit").clicked() {
                    self.message = match kit.save() {
                        Ok(()) => "Kit saved".into(),
                        Err(e) => format!("{e:#}"),
                    };
                }
            });
        } else {
            ui.hyperlink_to("Install SSD 5.5 Free via Slate", SLATE_GUIDE);
        }
        ui.separator();
        let ready = self.live.main_rate.load(Relaxed) > 0;
        if !ready {
            ui.label("Choose a device in Output to test the kit.");
        }
        ui.horizontal(|ui| {
            for (label, note) in [("Kick", 36), ("Snare", 38), ("Hi-hat", 42)] {
                if ui
                    .add_enabled(ready && self.test.is_none(), egui::Button::new(label))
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
        });
        let mut db = audio::db(f32::from_bits(self.live.gain.load(Relaxed))).max(-60.0);
        if ui
            .add(
                egui::Slider::new(&mut db, -60.0..=30.0)
                    .text("Kit")
                    .suffix(" dB"),
            )
            .changed()
        {
            let gain = if db <= -60.0 {
                0.0
            } else {
                10.0_f32.powf(db / 20.0)
            };
            self.live.gain.store(gain.to_bits(), Relaxed);
        }
        if db > 6.0 {
            ui.colored_label(Color32::YELLOW, "High gain · lower your monitor volume");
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
                    if label == "Second" {
                        self.live.clear_second();
                    }
                }
            }
        });
    }
    pub fn tick(&mut self, ctx: &egui::Context) {
        if self.live.main_rate.load(Relaxed) > 0
            && let Some(path) = self.restore.take()
        {
            if pipeline::root().join("loading-vst3").exists() {
                self.message = "Last plug-in did not close cleanly. Select it to retry.".into();
            } else {
                self.switch(Some(path), false);
            }
        }
        self.mapping_window(ctx);
        if let Some(kit) = &mut self.kit {
            match kit.service_editor() {
                Ok(true) => ctx.request_repaint_after(Duration::from_millis(35)),
                Err(error) => self.message = format!("Plug-in editor: {error:#}"),
                Ok(false) => {}
            }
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
                        "{} was silent. Check output, kit, mute and solo.",
                        test.label
                    )
                };
                self.test = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(25));
            }
        }
    }

    pub fn close(&mut self) {
        if let Some(kit) = &self.kit {
            let _ = kit.save();
        }
        self.unload();
    }
    fn unload(&mut self) {
        if let Some(mut kit) = self.kit.take() {
            kit.close(&self.live);
            drop(kit);
            let _ = std::fs::remove_file(pipeline::root().join("loading-vst3"));
            self.test = None;
            self.message.clear();
        }
    }
}

const SLATE_GUIDE: &str = "https://support.stevenslatedrums.com/hc/en-us/articles/360043323793-How-to-install-SSD5-5-Free-on-Windows-using-the-Slate-Audio-Center";
fn plugin_name(path: &Path) -> String {
    match path.file_stem().and_then(|s| s.to_str()).unwrap_or("VST3") {
        "SSDSampler5" => "Steven Slate Drums 5".into(),
        name => name.to_owned(),
    }
}

pub(crate) fn write_settings(name: &str, value: &impl serde::Serialize) -> anyhow::Result<()> {
    let root = pipeline::root();
    std::fs::create_dir_all(&root)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&root)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.persist(root.join(name))?;
    Ok(())
}

impl DrumPanel {
    fn switch(&mut self, path: Option<PathBuf>, editor: bool) {
        self.restore = None;
        if self.kit.as_ref().map(|k| &k.path) == path.as_ref() && self.kit.is_some() {
            return;
        }
        if let Some(kit) = &self.kit
            && let Err(e) = kit.save()
        {
            self.message = format!("Could not save current kit: {e}");
            return;
        }
        self.unload();
        self.message.clear();
        let root = pipeline::root();
        if let Some(path) = &path {
            if let Err(e) = write_settings("loading-vst3", path) {
                self.message = e.to_string();
                return;
            }
            match DrumKit::open(&self.live, path, &root) {
                Ok(mut kit) => {
                    if !self.plugins.contains(path) {
                        self.plugins.push(path.clone());
                    }
                    if editor && let Err(e) = kit.open_editor() {
                        self.message = format!("Editor: {e:#}");
                    }
                    self.kit = Some(kit);
                }
                Err(e) => {
                    let _ = std::fs::remove_file(root.join("loading-vst3"));
                    self.message = format!("{}: {e:#}", plugin_name(path));
                    return;
                }
            }
        } else {
            let _ = std::fs::remove_file(root.join("loading-vst3"));
        }
        if let Err(e) = write_settings("last-vst3.json", &path) {
            self.message = format!("Could not remember kit: {e}");
        }
    }
}

impl DrumPanel {
    fn mapping_window(&mut self, ctx: &egui::Context) {
        if !self.mapping_open {
            return;
        }
        let hits = self
            .live
            .pad_hits
            .load(std::sync::atomic::Ordering::Acquire);
        if let Some(start) = self.learn {
            if hits != start {
                self.source = self.live.last_pad.load(Relaxed) as u8;
                self.learn = None;
            }
            ctx.request_repaint_after(Duration::from_millis(25));
        }
        let mut map = **self.live.mapping.load();
        let before = map;
        let mut open = true;
        egui::Window::new("Pad mapping")
            .open(&mut open)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label("Pick an input or use Learn, then strike one physical pad.");
                ui.horizontal(|ui| {
                    ui.label("Input note");
                    ui.add(egui::DragValue::new(&mut self.source).range(0..=127));
                    if ui
                        .button(if self.learn.is_some() {
                            "Waiting · Cancel"
                        } else {
                            "Learn"
                        })
                        .clicked()
                    {
                        self.learn = if self.learn.is_some() {
                            None
                        } else {
                            Some(hits)
                        };
                    }
                });
                let target = &mut map[self.source as usize];
                ui.horizontal(|ui| {
                    if *target <= 127 {
                        ui.label("Send note");
                        ui.add(egui::DragValue::new(target).range(0..=127));
                    } else {
                        ui.label(if *target == instrument::CHOKE_LEFT {
                            "Choke left crash"
                        } else {
                            "Choke ride"
                        });
                    }
                    if ui.button("Reset pad").clicked() {
                        *target = self.source;
                    }
                });
                egui::Grid::new("pad-map").num_columns(3).show(ui, |ui| {
                    for (i, (label, n)) in [
                        ("Kick", 36),
                        ("Snare head", 38),
                        ("Rimshot", 40),
                        ("Closed hat", 42),
                        ("Open hat", 46),
                        ("Pedal", 44),
                        ("Tom 1", 48),
                        ("Tom 2", 45),
                        ("Floor", 41),
                        ("Left crash", 49),
                        ("Crash 2", 57),
                        ("Ride", 51),
                        ("Sidestick", 37),
                        ("Ride bell", 53),
                        ("Ride edge", 59),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if ui
                            .selectable_label(*target == n, format!("{label} · {n}"))
                            .clicked()
                        {
                            *target = n;
                        }
                        if i % 3 == 2 {
                            ui.end_row();
                        }
                    }
                });
                ui.separator();
                ui.strong("Cymbal choke");
                ui.label("Aftertouch works automatically. For a separate choke note,");
                ui.label("learn that input and choose its action below.");
                ui.horizontal(|ui| {
                    for (label, action) in [
                        ("Choke left crash", instrument::CHOKE_LEFT),
                        ("Choke ride", instrument::CHOKE_RIDE),
                    ] {
                        if ui.selectable_label(*target == action, label).clicked() {
                            *target = action;
                        }
                    }
                });
                let last = self.live.last_choke.load(Relaxed);
                if last != 0 {
                    ui.small(format!(
                        "Last choke · {} ({last})",
                        if last == 49 { "Left crash" } else { "Ride" }
                    ));
                }
                if self.port.is_some() {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .button("DDRUM / TDX-18")
                        .on_hover_text("GM starting layout. Use Learn to match your module.")
                        .clicked()
                    {
                        map = instrument::tdx18();
                    }
                    if ui.button("Reset all").clicked() {
                        map = instrument::identity();
                    }
                });
                let changes = map
                    .iter()
                    .enumerate()
                    .filter(|(i, n)| *i != **n as usize)
                    .map(|(i, n)| match *n {
                        instrument::CHOKE_LEFT => format!("{i} → choke left"),
                        instrument::CHOKE_RIDE => format!("{i} → choke ride"),
                        _ => format!("{i} → {n}"),
                    })
                    .collect::<Vec<_>>();
                ui.label(if changes.is_empty() {
                    "All notes pass through".into()
                } else {
                    changes.join("   ")
                });
            });
        self.mapping_open = open;
        if !open {
            self.learn = None;
        }
        if map != before {
            self.live.mapping.store(Arc::new(map));
            if let Err(e) =
                write_settings("pads.json", &serde_json::json!({"targets":map.as_slice()}))
            {
                self.message = e.to_string();
            }
        }
    }
}
