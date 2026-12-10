use crate::{
    audio::{self, OutputBus, OutputDevice, PlaybackProgress, Transport},
    export,
    grid::{self, GridEdit},
    instrument_ui::DrumPanel,
    library,
    pipeline::{self, Progress, Settings, Source},
    project::{self, SessionInfo},
    session::{self, Audio, COLORS, Marker, NAMES, Session},
    sound_check::Test,
};
use cpal::traits::StreamTrait;
use eframe::egui::{
    self, Align, Align2, Button, Color32, FontId, Id, Key, Layout, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering::Relaxed, mpsc},
    thread,
    time::{Duration, Instant},
};

const CHASSIS: Color32 = Color32::from_rgb(16, 23, 27);
const DECK: Color32 = Color32::from_rgb(25, 35, 40);
const PLOT: Color32 = Color32::from_rgb(13, 20, 24);
const BORDER: Color32 = Color32::from_rgb(58, 76, 83);
const GRID: Color32 = Color32::from_rgb(42, 56, 63);
const INK: Color32 = Color32::from_rgb(237, 246, 243);
const MUTED: Color32 = Color32::from_rgb(170, 188, 190);
const ACCENT: Color32 = Color32::from_rgb(132, 227, 192);
const RED: Color32 = Color32::from_rgb(255, 154, 135);
const HEAD: f32 = 184.0;
const AUTOSAVE_INTERVAL: Duration = Duration::from_secs(4);

enum Event {
    Outputs(anyhow::Result<Vec<OutputDevice>>),
    Progress(Progress),
    Loaded(anyhow::Result<SessionInfo>),
    Opened(anyhow::Result<(Box<Session>, PlaybackProgress, SessionInfo)>),
    Saved(anyhow::Result<SessionInfo>),
    Setlist(Vec<anyhow::Result<SessionInfo>>),
    Grid(anyhow::Result<Arc<Session>>),
    Cues(anyhow::Result<(Vec<Marker>, Audio)>),
    Export(anyhow::Result<PathBuf>),
}

struct Edit {
    index: Option<usize>,
    marker: Marker,
}

pub struct Studio {
    state: Arc<Transport>,
    drums: DrumPanel,
    stream: Option<cpal::Stream>,
    second_output: Option<(String, cpal::Stream)>,
    second_events: mpsc::Receiver<String>,
    device: String,
    channels: u16,
    audio_error: Option<String>,
    audio_events: mpsc::Receiver<String>,
    outputs: Option<anyhow::Result<Vec<OutputDevice>>>,
    output_scan_pending: bool,
    output_menu_open: bool,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    settings: Settings,
    project: Option<SessionInfo>,
    library: library::Store,
    next_autosave: Instant,
    library_error: Option<String>,
    show_setlist: bool,
    show_songs: bool,
    grid_edit: Option<GridEdit>,
    grid_selected: Option<usize>,
    url: String,
    source: Option<Source>,
    busy: bool,
    progress: Option<Progress>,
    log: Vec<String>,
    error: Option<String>,
    notice: String,
    export_path: Option<PathBuf>,
    track: usize,
    selected: Option<usize>,
    edit: Option<Edit>,
    drag: Option<(usize, f64)>,
    zoom: f64,
    offset: f64,
}

impl Studio {
    pub fn new(cc: &eframe::CreationContext<'_>, open: Option<Source>, demo: bool) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.override_text_color = Some(INK);
        visuals.panel_fill = CHASSIS;
        visuals.window_fill = DECK;
        visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
        visuals.extreme_bg_color = PLOT;
        visuals.selection.bg_fill = Color32::from_rgb(42, 92, 79);
        visuals.widgets.inactive.weak_bg_fill = DECK;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
        visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(43, 62, 67);
        let mut fonts = egui::FontDefinitions::default();
        if let Some(root) = std::env::var_os("SystemRoot")
            && let Ok(font) = std::fs::read(PathBuf::from(root).join("Fonts/segoeui.ttf"))
        {
            fonts.font_data.insert(
                "Segoe UI".into(),
                Arc::new(egui::FontData::from_owned(font)),
            );
            if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                family.insert(0, "Segoe UI".into());
            }
        }
        cc.egui_ctx.set_fonts(fonts);
        cc.egui_ctx.set_visuals(visuals);
        cc.egui_ctx.style_mut(|style| {
            style.spacing.item_spacing = vec2(8.0, 8.0);
            style.spacing.button_padding = vec2(10.0, 5.0);
            style.spacing.interact_size.y = 27.0;
            style
                .text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(14.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(14.0));
        });
        let state = Arc::new(Transport::new());
        let (_, audio_events) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let settings = std::fs::read(pipeline::root().join("settings.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default();
        let mut app = Self {
            drums: DrumPanel::new(state.live.clone()),
            state,
            stream: None,
            second_output: None,
            second_events: mpsc::channel().1,
            device: "No output connected".into(),
            channels: 0,
            audio_error: None,
            audio_events,
            outputs: None,
            output_scan_pending: false,
            output_menu_open: false,
            tx,
            rx,
            settings,
            project: None,
            library: library::Store::open(
                pipeline::root().join("session-library.json"),
                cc.egui_ctx.clone(),
            ),
            next_autosave: Instant::now() + AUTOSAVE_INTERVAL,
            library_error: None,
            show_setlist: false,
            show_songs: false,
            grid_edit: None,
            grid_selected: None,
            url: String::new(),
            source: None,
            busy: false,
            progress: None,
            log: Vec::new(),
            error: None,
            notice: String::new(),
            export_path: None,
            track: 0,
            selected: None,
            edit: None,
            drag: None,
            zoom: 1.0,
            offset: 0.0,
        };
        let preferred: Option<String> = std::fs::read(pipeline::root().join("output-device.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .flatten();
        if let Err(error) = audio::requested_output(preferred.as_deref())
            .and_then(|output| app.switch_output(&cc.egui_ctx, output))
        {
            app.audio_error = Some(format!("{error:#}"));
        }
        app.scan_outputs(&cc.egui_ctx);
        if let Some(source) = open {
            app.load(&cc.egui_ctx, source);
        } else if demo {
            app.open_demo();
        }
        app
    }

    fn switch_output(&mut self, ctx: &egui::Context, output: OutputDevice) -> anyhow::Result<()> {
        self.state.stop_sound_check();
        let (tx, events) = mpsc::channel();
        let ctx = ctx.clone();
        let (stream, channels, rate) =
            output.open(self.state.clone(), OutputBus::Main, move |error| {
                let _ = tx.send(error.to_string());
                ctx.request_repaint();
            })?;
        let playing = self.state.playing.swap(false, Relaxed);
        if let Err(error) = stream.play() {
            self.state.playing.store(playing, Relaxed);
            return Err(error.into());
        }
        if let Err(error) = self.drums.set_rate(rate) {
            self.state.playing.store(playing, Relaxed);
            return Err(error);
        }
        self.state.live.main_rate.store(rate, Relaxed);
        // Join the old callback before restoring the playhead on the new stream.
        drop(self.stream.replace(stream));
        self.state.seek_to(self.state.cursor.load(Relaxed));
        if self
            .second_output
            .as_ref()
            .is_some_and(|(name, _)| *name == output.name)
        {
            self.disconnect_second_output();
        }
        self.device = output.name;
        self.channels = channels;
        self.audio_error = None;
        self.audio_events = events;
        self.state.playing.store(playing, Relaxed);
        Ok(())
    }

    fn switch_second_output(
        &mut self,
        ctx: &egui::Context,
        output: OutputDevice,
    ) -> anyhow::Result<()> {
        let (tx, events) = mpsc::channel();
        let ctx = ctx.clone();
        let (stream, _, _) = output.open(self.state.clone(), OutputBus::Second, move |error| {
            let _ = tx.send(error.to_string());
            ctx.request_repaint();
        })?;
        stream.play()?;
        self.second_output = Some((output.name, stream));
        self.state.live.clear_second();
        self.state.live.second_active.store(true, Relaxed);
        self.second_events = events;
        self.state.set_split(false);
        self.notice.clear();
        Ok(())
    }

    fn disconnect_second_output(&mut self) {
        self.state.live.second_active.store(false, Relaxed);
        self.second_output = None;
        self.state.live.clear_second();
    }

    fn scan_outputs(&mut self, ctx: &egui::Context) {
        if self.output_scan_pending {
            return;
        }
        self.output_scan_pending = true;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let _ = tx.send(Event::Outputs(audio::output_devices()));
            ctx.request_repaint();
        });
    }

    fn output_menu(&mut self, ui: &mut Ui) {
        let menu = ui.menu_button("Output", |ui| {
            ui.label(format!("Main: {}", self.device));
            let mut selected = None;
            let mut disconnect = false;
            ui.horizontal(|ui| {
                ui.label("Second output");
                egui::ComboBox::from_id_salt("second-audio-device")
                    .selected_text(self.second_output.as_ref().map_or("None", |(name, _)| name))
                    .width(210.0)
                    .show_ui(ui, |ui| {
                        if ui.button("None").clicked() {
                            disconnect = true;
                            ui.close_menu();
                        }
                        if let Some(Ok(devices)) = &self.outputs {
                            for device in devices.iter().filter(|device| device.name != self.device)
                            {
                                if ui.button(&device.name).clicked() {
                                    selected = Some(device.clone());
                                    ui.close_menu();
                                }
                            }
                        }
                    });
            });
            let realtek_pair = match self.device.as_str() {
                "Headphones (Realtek(R) Audio)" => Some("Speakers (Realtek(R) Audio)"),
                "Speakers (Realtek(R) Audio)" => Some("Headphones (Realtek(R) Audio)"),
                _ => None,
            };
            let companion = realtek_pair.and_then(|name| {
                self.outputs
                    .as_ref()?
                    .as_ref()
                    .ok()?
                    .iter()
                    .find(|device| device.name == name)
            });
            if let Some(device) = companion
                && self
                    .second_output
                    .as_ref()
                    .is_none_or(|(name, _)| name != &device.name)
                && ui.button("Use Realtek speakers + headphones").clicked()
            {
                selected = Some(device.clone());
                ui.close_menu();
            }
            if disconnect {
                self.disconnect_second_output();
            }
            if let Some(device) = selected {
                if let Err(error) = self.switch_second_output(ui.ctx(), device) {
                    self.notice = format!("Could not open second output: {error:#}");
                }
            }
            ui.separator();
            self.sound_check(ui);
            ui.separator();
            if ui.button("Windows default").clicked() {
                ui.close_menu();
                return Some((audio::requested_output(None), None));
            }
            match &self.outputs {
                Some(Ok(devices)) if devices.is_empty() => {
                    ui.label("No playback devices found");
                }
                Some(Ok(devices)) => {
                    for (index, device) in devices.iter().enumerate() {
                        let duplicates = devices.iter().filter(|d| d.name == device.name).count();
                        let label = if duplicates > 1 {
                            let first = devices.partition_point(|d| d.name < device.name);
                            format!("{} ({})", device.name, index - first + 1)
                        } else {
                            device.name.clone()
                        };
                        if ui.button(label).clicked() {
                            ui.close_menu();
                            return Some((Ok(device.clone()), Some(device.name.clone())));
                        }
                    }
                }
                Some(Err(error)) => {
                    ui.colored_label(RED, format!("Could not list outputs: {error}"));
                }
                None => {
                    ui.label("Finding playback devices…");
                }
            }
            None
        });
        let open = menu.inner.is_some();
        if open && !self.output_menu_open {
            self.scan_outputs(ui.ctx());
        }
        self.output_menu_open = open;
        if let Some(Some((output, preferred))) = menu.inner {
            match output.and_then(|device| self.switch_output(ui.ctx(), device)) {
                Ok(()) => {
                    let base = pipeline::root();
                    self.notice = std::fs::create_dir_all(&base)
                        .and_then(|_| {
                            std::fs::write(
                                base.join("output-device.json"),
                                serde_json::to_vec(&preferred)?,
                            )
                        })
                        .err()
                        .map_or_else(String::new, |error| {
                            format!("Could not save output preference: {error}")
                        });
                }
                Err(error) => self.notice = format!("Could not switch output: {error:#}"),
            }
        }
    }

    fn sound_check(&self, ui: &mut Ui) {
        ui.label(RichText::new("Sound Check IEM").strong());
        ui.label(RichText::new("Short test clips · max −30 dBFS").color(MUTED));
        let available = self.stream.is_some() && self.audio_error.is_none();
        let mut split = self.state.split.load(Relaxed) && self.channels >= 2;
        if ui
            .add_enabled(
                available && self.channels >= 2,
                egui::Checkbox::new(&mut split, "Live Split IEM"),
            )
            .changed()
        {
            self.state.set_split(split);
        }
        let check = self.state.sound_check.load_full();
        let active = check.as_ref().is_some_and(|preview| preview.active());
        let play = |ui: &mut Ui, test: Test| {
            let playing = active && check.as_ref().is_some_and(|preview| preview.test == test);
            if ui
                .add_enabled(
                    available && test.supported(self.channels, split),
                    Button::new(test.label()).selected(playing),
                )
                .clicked()
            {
                self.state.start_sound_check(test, self.channels);
            }
        };
        ui.horizontal(|ui| {
            for test in [Test::Backing, Test::Click, Test::Cue] {
                play(ui, test);
            }
        });
        if split {
            ui.horizontal(|ui| {
                play(ui, Test::Foh);
                play(ui, Test::Iem);
            });
        } else if available && self.channels == 1 {
            ui.label(RichText::new("FOH / IEM tests require a stereo output.").color(MUTED));
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(active, Button::new("Stop test")).clicked() {
                self.state.stop_sound_check();
            }
            if let Some(preview) = &check {
                let [left, right] = preview.peaks();
                let level = |peak: f32| {
                    if peak > 0.0 {
                        format!("{:.0} dBFS", audio::db(peak))
                    } else {
                        "—".into()
                    }
                };
                ui.label(mono(
                    format!("L {}  R {}", level(left), level(right)),
                    MUTED,
                ));
            }
        });
    }

    fn task(
        &mut self,
        ctx: &egui::Context,
        work: impl FnOnce(&pipeline::Reporter) -> Event + Send + 'static,
    ) {
        self.busy = true;
        self.progress = None;
        self.error = None;
        self.source = None;
        self.notice.clear();
        self.log.clear();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        thread::spawn(move || {
            let (progress_tx, progress_ctx) = (tx.clone(), ctx.clone());
            let result = work(&move |progress| {
                let _ = progress_tx.send(Event::Progress(progress));
                progress_ctx.request_repaint();
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn load(&mut self, ctx: &egui::Context, source: Source) {
        let retry = source.clone();
        let settings = self.settings;
        self.task(ctx, move |report| {
            Event::Loaded((|| {
                let session = pipeline::process(&source, settings, report)?;
                let songs = pipeline::root().join("songs");
                std::fs::create_dir_all(&songs)?;
                let folder = tempfile::Builder::new().prefix("song-").tempdir_in(songs)?;
                let mut progress = Transport::new().progress();
                progress.loop_b = session.frames as u64;
                let info = project::save(&folder.path().join("session.iem"), &session, progress)?;
                let _ = folder.keep();
                Ok(info)
            })())
        });
        self.source = Some(retry);
    }

    fn open_demo(&mut self) {
        self.save_progress();
        self.install_session(Box::new(crate::demo::session()));
        self.state.mute_mask.store(2, Relaxed);
        self.state.solo_mask.store(0, Relaxed);
        self.state.expanded.store(false, Relaxed);
        self.notice = "Demo ready".into();
    }

    fn open_project(&mut self, ctx: &egui::Context) {
        let Some(path) = rfd::FileDialog::new()
            .set_title("Open IEM session")
            .add_filter("IEM session", &["iem"])
            .pick_file()
        else {
            return;
        };
        self.open_path(ctx, path);
    }

    fn save_progress(&mut self) {
        if let Some(project) = &self.project
            && self.library.data.record(project, self.state.progress())
        {
            self.library.persist();
        }
    }

    fn pause_for_load(&mut self) {
        self.state.playing.store(false, Relaxed);
        self.state.stop_sound_check();
        self.save_progress();
    }

    fn open_path(&mut self, ctx: &egui::Context, path: PathBuf) {
        self.pause_for_load();
        self.task(ctx, move |report| {
            report(Progress {
                stage: "Opening session",
                line: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                fraction: None,
            });
            Event::Opened(
                project::load(&path)
                    .map(|(session, progress, info)| (Box::new(session), progress, info)),
            )
        });
    }

    fn add_to_setlist(&mut self, ctx: &egui::Context) {
        let Some(paths) = rfd::FileDialog::new()
            .set_title("Add saved sessions to setlist")
            .add_filter("IEM session", &["iem"])
            .pick_files()
        else {
            return;
        };
        self.task(ctx, move |_| {
            Event::Setlist(paths.iter().map(|path| project::inspect(path)).collect())
        });
    }

    fn setlist(&mut self, ui: &mut Ui) {
        ui.heading("Setlist");
        if ui
            .add_enabled(!self.busy, Button::new("Add saved sessions…"))
            .clicked()
        {
            self.add_to_setlist(ui.ctx());
        }
        if self.library.data.setlist.is_empty() {
            ui.label(
                RichText::new("Add .iem sessions in the order you want to play them.").color(MUTED),
            );
        }
        let len = self.library.data.setlist.len();
        let mut open = None;
        let mut reorder = None;
        let mut remove = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (index, item) in self.library.data.setlist.iter().enumerate() {
                let active = self.project.as_ref().is_some_and(|p| p.path == item.path);
                deck().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(!self.busy, Button::new("Remove").small())
                                .clicked()
                            {
                                remove = Some(index);
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                if ui
                                    .add_enabled(
                                        !self.busy,
                                        Button::new(&item.title).selected(active).truncate(),
                                    )
                                    .on_hover_text(item.path.display().to_string())
                                    .clicked()
                                {
                                    open = Some(item.path.clone());
                                }
                            });
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.label(mono(session_details(item), MUTED));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add_enabled(
                                    !self.busy && index + 1 < len,
                                    Button::new("Down").small(),
                                )
                                .clicked()
                            {
                                reorder = Some((index, index + 1));
                            }
                            if ui
                                .add_enabled(!self.busy && index > 0, Button::new("Up").small())
                                .clicked()
                            {
                                reorder = Some((index, index - 1));
                            }
                        });
                    });
                });
            }
        });
        if let Some(path) = open {
            self.open_path(ui.ctx(), path);
        }
        if let Some((from, to)) = reorder {
            self.library.data.setlist.swap(from, to);
            self.library.persist();
        }
        if let Some(index) = remove {
            self.library.data.setlist.remove(index);
            self.library.persist();
        }
    }

    fn save_project(&mut self, ctx: &egui::Context, session: Arc<Session>, save_as: bool) {
        let path = self
            .project
            .as_ref()
            .filter(|_| !save_as)
            .map(|p| p.path.clone())
            .or_else(|| {
                rfd::FileDialog::new()
                    .set_title("Save IEM session")
                    .set_file_name("Session.iem")
                    .add_filter("IEM session", &["iem"])
                    .save_file()
            });
        let Some(mut path) = path else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("iem");
        }
        self.save_progress();
        let progress = self.state.progress();
        self.task(ctx, move |report| {
            report(Progress {
                stage: "Saving session",
                line: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                fraction: None,
            });
            Event::Saved(project::save(&path, &session, progress))
        });
    }

    fn install_session(&mut self, session: Box<Session>) {
        self.state.install(Arc::from(session));
        self.source = None;
        self.project = None;
        self.grid_edit = None;
        self.grid_selected = None;
        self.selected = None;
        self.edit = None;
        self.drag = None;
        self.track = 0;
        self.zoom = 1.0;
        self.offset = 0.0;
        self.export_path = None;
    }

    fn export(&mut self, ctx: &egui::Context, session: Arc<Session>) {
        let Some(folder) = rfd::FileDialog::new()
            .set_title("Export to Reaper")
            .pick_folder()
        else {
            return;
        };
        self.task(ctx, move |report| {
            Event::Export(export::export(&session, &session.markers, &folder, report))
        });
    }

    fn update_markers(
        &mut self,
        ctx: &egui::Context,
        session: Arc<Session>,
        mut markers: Vec<Marker>,
    ) {
        self.selected = None;
        markers.sort_by(|a, b| a.time.total_cmp(&b.time));
        self.task(ctx, move |report| {
            Event::Cues(
                pipeline::render_cues(&session, &markers, report).map(|audio| (markers, audio)),
            )
        });
    }

    fn remember_project(&mut self, project: SessionInfo) {
        self.library.data.remember(&project);
        self.library.data.record(&project, self.state.progress());
        self.library.persist();
        self.project = Some(project);
        self.next_autosave = Instant::now() + AUTOSAVE_INTERVAL;
    }

    fn receive(&mut self) {
        if let Some(error) = self.library.errors.try_iter().last() {
            self.library_error = Some(error);
        }
        while let Ok(event) = self.rx.try_recv() {
            let result = match event {
                Event::Outputs(result) => {
                    self.outputs = Some(result);
                    self.output_scan_pending = false;
                    continue;
                }
                Event::Progress(progress) => {
                    if self.log.len() >= 300 {
                        self.log.remove(0);
                    }
                    self.log
                        .push(format!("{}  {}", progress.stage, progress.line));
                    self.progress = Some(progress);
                    continue;
                }
                Event::Loaded(result) => result.map(|song| {
                    self.library.data.songs.insert(0, song);
                    self.library.persist();
                    self.show_songs = true;
                    self.show_setlist = false;
                    self.notice = "Song ready in Songs".into();
                }),
                Event::Opened(result) => result.map(|(session, progress, project)| {
                    self.save_progress();
                    let progress = self.library.data.progress(&project).unwrap_or(progress);
                    let frames = session.frames as u64;
                    self.install_session(session);
                    self.state.restore_progress(progress, frames);
                    self.remember_project(project);
                    self.notice = "Saved session opened".into();
                }),
                Event::Saved(result) => result.map(|project| {
                    self.remember_project(project);
                    self.notice = "Session saved".into();
                }),
                Event::Setlist(results) => {
                    let mut error = None;
                    for result in results {
                        match result {
                            Ok(project) => self.library.data.add(project),
                            Err(failure) => {
                                error.get_or_insert(failure);
                            }
                        }
                    }
                    self.library.persist();
                    error.map_or(Ok(()), Err)
                }
                Event::Grid(result) => result.map(|session| {
                    self.state.update_session(session);
                    self.notice = "Click and cues updated · Save session to keep grid edits".into();
                }),
                Event::Cues(result) => result.map(|(markers, audio)| {
                    if let Some(s) = self.state.session.load_full() {
                        let mut updated = (*s).clone();
                        updated.markers = markers;
                        updated.waves[3] = session::wave(&audio);
                        updated.tracks[3] = audio;
                        self.state.session.store(Some(Arc::new(updated)));
                    }
                    self.notice = "Markers and cues updated".into();
                }),
                Event::Export(result) => result.map(|path| {
                    self.notice = "Reaper export ready".into();
                    self.export_path = Some(path);
                }),
            };
            self.busy = false;
            self.progress = None;
            self.error = result.err().map(|error| format!("{error:#}"));
        }
        if let Ok(error) = self.second_events.try_recv() {
            self.disconnect_second_output();
            self.notice = format!("Second output disconnected: {error}");
        }
        if let Ok(error) = self.audio_events.try_recv() {
            self.state.stop_sound_check();
            self.state.playing.store(false, Relaxed);
            self.stream = None;
            self.state.live.main_rate.store(0, Relaxed);
            self.device = "No output connected".into();
            self.channels = 0;
            self.audio_error = Some(error);
        }
    }

    fn time(&self, s: &Session) -> f64 {
        self.state.cursor.load(Relaxed) as f64 / f64::from(s.rate)
    }

    fn seek(&self, s: &Session, time: f64) {
        self.state
            .seek_to((time.clamp(0.0, s.duration()) * f64::from(s.rate)).round() as u64);
    }

    fn play(&self, s: &Session) {
        if self.stream.is_none() || self.audio_error.is_some() {
            return;
        }
        self.state.stop_sound_check();
        if self.state.cursor.load(Relaxed) >= s.frames as u64 {
            self.state.seek_to(0);
        }
        self.state.playing.fetch_xor(true, Relaxed);
    }

    fn keyboard(&self, ctx: &egui::Context, s: &Session) {
        if ctx.wants_keyboard_input() || self.edit.is_some() {
            return;
        }
        ctx.input(|input| {
            if input.key_pressed(Key::Space) {
                self.play(s);
            }
            if input.key_pressed(Key::ArrowLeft) {
                self.seek(s, self.time(s) - 2.0);
            }
            if input.key_pressed(Key::ArrowRight) {
                self.seek(s, self.time(s) + 2.0);
            }
            if input.key_pressed(Key::M) {
                self.state.mute_mask.fetch_xor(1 << self.track, Relaxed);
            }
            if input.key_pressed(Key::S) {
                self.state.solo_mask.fetch_xor(1 << self.track, Relaxed);
            }
        });
    }

    fn session_menu(&mut self, ui: &mut Ui, session: Option<&Arc<Session>>) {
        ui.menu_button("Project", |ui| {
            ui.set_min_width(190.0);
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.menu_button("Import song", |ui| {
                    ui.set_min_width(330.0);
                    self.import_form(ui);
                });
                if ui.button("Open saved session…").clicked() {
                    ui.close_menu();
                    self.open_project(ui.ctx());
                }
                if ui.button("Open practice demo").clicked() {
                    ui.close_menu();
                    self.open_demo();
                }
                ui.separator();
                ui.add_enabled_ui(session.is_some(), |ui| {
                    let label = if self.project.is_some() {
                        "Save session"
                    } else {
                        "Save session…"
                    };
                    if ui.button(label).clicked()
                        && let Some(session) = session
                    {
                        ui.close_menu();
                        self.save_project(ui.ctx(), session.clone(), false);
                    }
                    if self.project.is_some()
                        && ui.button("Save session as…").clicked()
                        && let Some(session) = session
                    {
                        ui.close_menu();
                        self.save_project(ui.ctx(), session.clone(), true);
                    }
                    if ui.button("Export to Reaper…").clicked()
                        && let Some(session) = session
                    {
                        ui.close_menu();
                        self.export(ui.ctx(), session.clone());
                    }
                });
            });
        });
    }

    fn settings_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("Settings", |ui| {
            egui::Grid::new("settings-grid")
                .spacing(vec2(14.0, 7.0))
                .show(ui, |ui| {
                    option(
                        ui,
                        "Source format",
                        &mut self.settings.flac,
                        [(false, "WAV"), (true, "FLAC")],
                    );
                    option(
                        ui,
                        "Sample rate",
                        &mut self.settings.rate,
                        [(44_100, "44.1 kHz"), (48_000, "48 kHz")],
                    );
                    option(
                        ui,
                        "Bit depth",
                        &mut self.settings.bits,
                        [(16, "16-bit"), (24, "24-bit")],
                    );
                    option(
                        ui,
                        "Count-in",
                        &mut self.settings.bars,
                        [(1, "1 bar"), (2, "2 bars")],
                    );
                    option(
                        ui,
                        "Beat grid",
                        &mut self.settings.double_time,
                        [(false, "Detected"), (true, "Double-time")],
                    );
                    option(
                        ui,
                        "Separation",
                        &mut self.settings.fine_tuned,
                        [(false, "HTDemucs"), (true, "Fine-tuned")],
                    );
                });
            ui.label(RichText::new("Applies to the next import.").color(MUTED));
            if ui.add(action("Save settings")).clicked() {
                let base = pipeline::root();
                if let Err(error) = std::fs::create_dir_all(&base).and_then(|_| {
                    std::fs::write(
                        base.join("settings.json"),
                        serde_json::to_vec(&self.settings)?,
                    )
                }) {
                    self.error = Some(format!("Save settings: {error}"));
                }
                ui.close_menu();
            }
        });
    }

    fn activity_menu(&self, ui: &mut Ui, label: &str) {
        ui.menu_button(label, |ui| {
            if let Some(error) = &self.error {
                ui.colored_label(RED, error);
            }
            if self.log.is_empty() && self.error.is_none() {
                ui.label("No activity yet");
            } else {
                ui.set_max_width(580.0);
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in &self.log {
                            ui.label(mono(line, MUTED));
                        }
                    });
            }
        });
    }

    fn header(&mut self, ui: &mut Ui, session: Option<&Arc<Session>>) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::hover());
            ui.painter().rect_filled(r, 4, ACCENT);
            for (i, height) in [6.0, 16.0, 11.0, 5.0].into_iter().enumerate() {
                let x = r.left() + 7.0 + i as f32 * 5.0;
                ui.painter().line_segment(
                    [
                        pos2(x, r.center().y - height / 2.0),
                        pos2(x, r.center().y + height / 2.0),
                    ],
                    Stroke::new(2.0_f32, CHASSIS),
                );
            }
            ui.label(RichText::new("Drumroom").size(22.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.activity_menu(ui, "Activity");
                self.settings_menu(ui);
                self.output_menu(ui);
                self.drums.menu(ui);
                self.session_menu(ui, session);
                if ui.toggle_value(&mut self.show_setlist, "Setlist").changed() && self.show_setlist
                {
                    self.show_songs = false;
                }
                if ui.toggle_value(&mut self.show_songs, "Songs").changed() && self.show_songs {
                    self.show_setlist = false;
                }
                ui.add_enabled_ui(!self.busy, |ui| {
                    ui.menu_button("Add song", |ui| {
                        ui.set_min_width(410.0);
                        self.import_form(ui);
                    });
                });
                if !self.library.data.setlist.is_empty() {
                    let next = self.library.data.next(self.project.as_ref());
                    let button = ui
                        .add_enabled(!self.busy && next.is_some(), Button::new("Next song"))
                        .on_hover_text(next.map_or("End of setlist", |item| &item.title));
                    if button.clicked()
                        && let Some(item) = next
                    {
                        self.open_path(ui.ctx(), item.path.clone());
                    }
                }
            });
        });
    }

    fn transport(&self, ui: &mut Ui, s: &Session) {
        let state = &self.state;
        let cursor = state.cursor.load(Relaxed);
        let time = self.time(s);
        deck().show(ui, |ui| {
            ui.horizontal(|ui| {
                let playing = state.playing.load(Relaxed);
                if ui
                    .add_enabled(
                        self.stream.is_some() && self.audio_error.is_none(),
                        action(if playing { "Pause" } else { "Play" }),
                    )
                    .clicked()
                {
                    self.play(s);
                }
                if ui.button("Stop").clicked() {
                    state.stop();
                }
                ui.separator();
                let a = state.loop_a.load(Relaxed);
                let b = state.loop_b.load(Relaxed);
                let active = state.looping.load(Relaxed);
                if ui
                    .add_enabled(a < b, Button::new("Loop").selected(active))
                    .clicked()
                {
                    state.looping.store(!active, Relaxed);
                    if !active && (cursor < a || cursor >= b) {
                        state.seek_to(a);
                    }
                }
                if ui
                    .button("Set A")
                    .on_hover_text(clock(a as f64 / f64::from(s.rate)))
                    .clicked()
                {
                    state.loop_a.store(cursor, Relaxed);
                    if cursor >= b {
                        state.looping.store(false, Relaxed);
                    }
                }
                if ui
                    .button("Set B")
                    .on_hover_text(clock(b as f64 / f64::from(s.rate)))
                    .clicked()
                {
                    state.loop_b.store(cursor, Relaxed);
                    if cursor <= a {
                        state.looping.store(false, Relaxed);
                    }
                }
                ui.separator();
                ui.label(
                    RichText::new(clock(time))
                        .font(FontId::monospace(27.0))
                        .color(ACCENT),
                );
                ui.vertical(|ui| {
                    ui.label(mono(
                        s.beat_at(time)
                            .map_or("—.—".into(), |b| format!("{:02}.{}", b.bar, b.count)),
                        INK,
                    ));
                    let follow = state.follow_tempo.load(Relaxed);
                    let fixed_bpm = state.fixed_click.load().as_ref().map(|click| click.bpm);
                    let bpm = fixed_bpm
                        .filter(|_| !follow)
                        .unwrap_or_else(|| s.bpm_at(time));
                    ui.label(mono(format!("{bpm:.1} BPM"), MUTED));
                });
                let mut follow = state.follow_tempo.load(Relaxed);
                egui::ComboBox::from_id_salt("click-tempo")
                    .selected_text(if follow { "Follow song" } else { "Fixed BPM" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut follow, false, "Fixed BPM");
                        ui.selectable_value(&mut follow, true, "Follow song");
                    });
                state.follow_tempo.store(follow, Relaxed);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let mut split = state.split.load(Relaxed);
                    egui::ComboBox::from_id_salt("routing")
                        .selected_text(if split {
                            "Live Split IEM"
                        } else {
                            "Stereo Practice"
                        })
                        .width(132.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut split, false, "Stereo Practice");
                            ui.add_enabled_ui(self.channels >= 2, |ui| {
                                ui.selectable_value(&mut split, true, "Live Split IEM");
                            });
                        });
                    state.set_split(split);
                    ui.vertical(|ui| {
                        for (index, channel) in ["L", "R"].into_iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.label(mono(channel, MUTED));
                                let (r, _) =
                                    ui.allocate_exact_size(vec2(62.0, 5.0), Sense::hover());
                                meter(
                                    ui,
                                    r,
                                    f32::from_bits(state.output_peaks[index].load(Relaxed)),
                                    color(0),
                                    false,
                                );
                            });
                        }
                    });
                });
            });
        });
    }

    fn grid_editor(&mut self, ui: &mut Ui, session: &Arc<Session>) {
        let cursor = self.time(session);
        let reference = grid::reference(session);
        let applied = session.grid_correction.as_ref().map(|grid| &grid.edit);
        let edit = self.grid_edit.as_mut().expect("open grid editor");
        let nearest = reference
            .iter()
            .enumerate()
            .filter(|(_, beat)| beat.bar >= 0)
            .map(|(index, _)| (index, (edit.time(reference, index) - cursor).abs()))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, _)| index);
        let mut jump = None;
        let mut apply = false;
        deck().show(ui, |ui| {
            ui.add_enabled_ui(!self.busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Beat grid").strong());
                    if ui
                        .add_enabled(nearest.is_some(), Button::new("First beat here"))
                        .on_hover_text("Move the nearest beat here and start bar 1 in 4/4")
                        .clicked()
                        && let Some(index) = nearest
                    {
                        edit.first_beat = Some(index);
                        edit.anchor(index, cursor);
                        self.grid_selected = Some(index);
                    }
                    ui.add(
                        egui::DragValue::new(&mut edit.shift_ms)
                            .speed(1.0)
                            .range(-5_000.0..=5_000.0)
                            .prefix("Shift ")
                            .suffix(" ms"),
                    )
                    .on_hover_text("Shift every beat and timing anchor together");
                    let changed =
                        applied.map_or_else(|| !edit.is_empty(), |applied| edit != applied);
                    if ui
                        .add_enabled(changed, action("Render click & cues"))
                        .clicked()
                    {
                        apply = true;
                    }
                    if ui
                        .add_enabled(
                            changed || self.grid_selected.is_some(),
                            Button::new("Reset draft"),
                        )
                        .clicked()
                    {
                        *edit = applied.cloned().unwrap_or_default();
                        self.grid_selected = None;
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(nearest.is_some(), Button::new("Select nearest beat"))
                        .clicked()
                    {
                        self.grid_selected = nearest;
                    }
                    if ui
                        .add_enabled(self.grid_selected.is_some(), Button::new("Set anchor here"))
                        .on_hover_text(
                            "Move the playhead to the correct time, then anchor the selected beat",
                        )
                        .clicked()
                        && let Some(index) = self.grid_selected
                    {
                        edit.anchor(index, cursor);
                    }
                    if let Some(index) = self.grid_selected {
                        ui.label(mono(
                            format!("Beat at {}", clock(edit.time(reference, index).max(0.0))),
                            ACCENT,
                        ));
                    }
                    ui.add_enabled_ui(!edit.anchors.is_empty(), |ui| {
                        ui.menu_button(format!("Anchors ({})", edit.anchors.len()), |ui| {
                            let mut remove = None;
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    for &index in edit.anchors.keys() {
                                        let at = edit.time(reference, index);
                                        let label = if edit.first_beat == Some(index) {
                                            format!("{} · First beat", clock(at.max(0.0)))
                                        } else {
                                            clock(at.max(0.0))
                                        };
                                        ui.horizontal(|ui| {
                                            if ui.button(label).clicked() {
                                                self.grid_selected = Some(index);
                                                jump = Some(at);
                                                ui.close_menu();
                                            }
                                            if ui.small_button("Remove").clicked() {
                                                remove = Some(index);
                                            }
                                        });
                                    }
                                });
                            if let Some(index) = remove {
                                edit.anchors.remove(&index);
                                if edit.first_beat == Some(index) {
                                    edit.first_beat = None;
                                }
                            }
                        });
                    });
                });
            });
        });
        let draft = apply.then(|| edit.clone());
        if let Some(at) = jump {
            self.seek(session, at);
        }
        if let Some(draft) = draft {
            let session = session.clone();
            self.state.playing.store(false, Relaxed);
            self.state.stop_sound_check();
            self.task(ui.ctx(), move |report| {
                Event::Grid(grid::render(&session, draft, report))
            });
        }
    }

    fn arrangement(&mut self, ui: &mut Ui, s: &Arc<Session>) {
        let duration = s.duration();
        let marker_popup = ui.make_persistent_id("marker-editor");
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(RichText::new(&s.title).size(17.0).strong()).truncate());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button("+")
                    .on_hover_text("Zoom in around playhead")
                    .clicked()
                {
                    self.zoom = (self.zoom * 2.0).min(32.0);
                    self.offset = self.time(s) - duration / self.zoom / 2.0;
                }
                if ui
                    .button("−")
                    .on_hover_text("Zoom out around playhead")
                    .clicked()
                {
                    self.zoom = (self.zoom * 0.5).max(1.0);
                    self.offset = self.time(s) - duration / self.zoom / 2.0;
                }
                ui.label(mono(format!("{:.0}×", self.zoom), MUTED));
                let edit_button = ui.add_enabled(
                    !self.busy && self.selected.is_some(),
                    Button::new("Edit marker"),
                );
                if edit_button.clicked() {
                    let index = self.selected.unwrap();
                    self.edit = Some(Edit {
                        index: Some(index),
                        marker: s.markers[index].clone(),
                    });
                    ui.memory_mut(|memory| memory.open_popup(marker_popup));
                }
                let add_button = ui.add_enabled(!self.busy, Button::new("Add marker"));
                if add_button.clicked() {
                    self.edit = Some(Edit {
                        index: None,
                        marker: Marker {
                            time: self.time(s),
                            label: String::new(),
                            cue: true,
                            drum_event: false,
                        },
                    });
                    ui.memory_mut(|memory| memory.open_popup(marker_popup));
                }
                if ui
                    .add_enabled(
                        !self.busy,
                        Button::new("Edit beat grid").selected(self.grid_edit.is_some()),
                    )
                    .clicked()
                {
                    self.grid_edit = self.grid_edit.is_none().then(|| {
                        s.grid_correction
                            .as_ref()
                            .map(|grid| grid.edit.clone())
                            .unwrap_or_default()
                    });
                    self.grid_selected = None;
                }
                if let Some(edit) = &self.edit {
                    let anchor = if edit.index.is_some() {
                        &edit_button
                    } else {
                        &add_button
                    };
                    self.marker_editor(ui, s, marker_popup, anchor);
                }
            });
        });
        let span = duration / self.zoom;
        self.offset = self.offset.clamp(0.0, duration - span);
        if self.zoom > 1.0 {
            ui.add(
                egui::Slider::new(&mut self.offset, 0.0..=duration - span)
                    .show_value(false)
                    .text("Timeline offset"),
            );
        }
        if self.grid_edit.is_some() {
            self.grid_editor(ui, s);
        }
        let start = self.offset;
        let end = start + span;
        let expanded = self.state.expanded.load(Relaxed);
        let tracks = visible_tracks(expanded);
        let row_height = ((ui.available_height() - 48.0) / tracks.len() as f32).max(30.0);
        let (all, _) = ui.allocate_exact_size(
            vec2(
                ui.available_width(),
                48.0 + row_height * tracks.len() as f32,
            ),
            Sense::hover(),
        );
        let timeline = Rect::from_min_max(all.min + vec2(HEAD, 0.0), all.max);
        let plot = ui.painter().with_clip_rect(timeline);
        ui.painter().rect_filled(all, 4, DECK);
        plot.rect_filled(timeline, 0, PLOT);
        let x = |time: f64| timeline.left() + ((time - start) / span) as f32 * timeline.width();
        let body = Rect::from_min_max(timeline.min + vec2(0.0, 26.0), timeline.max);
        let seek = ui.interact(body, Id::new("seek"), Sense::click_and_drag());
        if (seek.clicked() || seek.dragged())
            && let Some(point) = seek.interact_pointer_pos()
        {
            self.seek(
                s,
                start + f64::from((point.x - timeline.left()) / timeline.width()) * span,
            );
        }

        let rate = f64::from(s.rate);
        let a = self.state.loop_a.load(Relaxed) as f64 / rate;
        let b = self.state.loop_b.load(Relaxed) as f64 / rate;
        if self.state.looping.load(Relaxed) && a < b {
            plot.rect_filled(
                Rect::from_min_max(pos2(x(a), all.top()), pos2(x(b), all.bottom())),
                0,
                Color32::from_rgba_unmultiplied(245, 194, 114, 27),
            );
        }
        for (y, label) in [(13.0, "ARRANGEMENT"), (35.0, "Bars / time")] {
            ui.painter().text(
                all.min + vec2(12.0, y),
                Align2::LEFT_CENTER,
                label,
                FontId::monospace(11.0),
                MUTED,
            );
        }
        let mut last = timeline.left() - 75.0;
        let reference = grid::reference(s);
        let preview = self
            .grid_edit
            .as_ref()
            .filter(|edit| {
                s.grid_correction
                    .as_ref()
                    .map_or_else(|| !edit.is_empty(), |grid| *edit != &grid.edit)
            })
            .and_then(|edit| edit.apply(reference, duration).ok());
        let beats = preview.as_deref().unwrap_or(&s.beats);
        for beat in beats.iter().filter(|b| {
            (b.count == 1 || self.grid_edit.is_some()) && b.time >= start && b.time <= end
        }) {
            let at = x(beat.time);
            plot.line_segment(
                [pos2(at, all.top() + 26.0), pos2(at, all.bottom())],
                Stroke::new(
                    1.0_f32,
                    if beat.count == 1 {
                        GRID
                    } else {
                        Color32::from_rgb(32, 33, 36)
                    },
                ),
            );
            if beat.count == 1 && at - last >= 72.0 {
                plot.text(
                    pos2(at + 4.0, all.top() + 35.0),
                    Align2::LEFT_CENTER,
                    format!("{:02}  {}", beat.bar, &clock(beat.time)[..5]),
                    FontId::monospace(11.0),
                    MUTED,
                );
                last = at;
            }
        }
        if let Some(edit) = &self.grid_edit {
            for index in edit.anchors.keys().copied().chain(self.grid_selected) {
                let at = x(edit.time(reference, index));
                plot.line_segment(
                    [pos2(at, all.top() + 26.0), pos2(at, all.bottom())],
                    Stroke::new(1.0_f32, ACCENT),
                );
            }
        }

        let mut last_label = timeline.left();
        for (i, marker) in s.markers.iter().enumerate() {
            let time = self
                .drag
                .filter(|(j, _)| i == *j)
                .map_or(marker.time, |(_, t)| t);
            if time >= start && time <= end || self.drag.is_some_and(|(j, _)| i == j) {
                let at = x(time).clamp(timeline.left(), timeline.right() - 8.0);
                let tint = if self.selected == Some(i) {
                    ACCENT
                } else if marker.drum_event {
                    color(1)
                } else {
                    color(0)
                };
                let label = at >= last_label;
                let width = if label {
                    (marker.label.chars().count() as f32 * 6.6 + 15.0).min(104.0)
                } else {
                    7.0
                };
                let flag = Rect::from_min_size(pos2(at, all.top() + 3.0), vec2(width, 20.0))
                    .intersect(timeline);
                let response = ui.interact(flag, Id::new(("marker", i)), Sense::click_and_drag());
                plot.line_segment(
                    [pos2(at, all.top() + 3.0), pos2(at, all.bottom())],
                    Stroke::new(1.0_f32, tint.gamma_multiply(0.52)),
                );
                plot.rect_filled(
                    flag,
                    3,
                    tint.gamma_multiply(if response.hovered() { 0.37 } else { 0.24 }),
                );
                if label {
                    plot.with_clip_rect(flag.shrink(2.0)).text(
                        flag.left_center() + vec2(6.0, 0.0),
                        Align2::LEFT_CENTER,
                        &marker.label,
                        FontId::proportional(12.0),
                        tint,
                    );
                    last_label = flag.right() + 3.0;
                }
                if response.clicked() || response.drag_started() {
                    self.selected = Some(i);
                }
                if !self.busy && response.double_clicked() {
                    self.edit = Some(Edit {
                        index: Some(i),
                        marker: marker.clone(),
                    });
                    ui.memory_mut(|memory| memory.open_popup(marker_popup));
                }
                if !self.busy && response.dragged() {
                    let delta = f64::from(response.drag_delta().x / timeline.width()) * span;
                    self.drag = Some((i, (time + delta).clamp(0.0, duration)));
                }
                if !self.busy
                    && response.drag_stopped()
                    && let Some((j, time)) = self.drag.take()
                {
                    let mut markers = s.markers.clone();
                    markers[j].time = time;
                    self.update_markers(ui.ctx(), s.clone(), markers);
                }
                response.on_hover_text(format!("{} · {}", marker.label, clock(time)));
            }
            if marker.cue
                && let Some(at) = session::cue_time(s, time)
            {
                let at = x(at);
                let y = all.bottom() - 8.0;
                plot.add(egui::Shape::convex_polygon(
                    vec![
                        pos2(at, y - 4.0),
                        pos2(at + 4.0, y),
                        pos2(at, y + 4.0),
                        pos2(at - 4.0, y),
                    ],
                    color(3),
                    Stroke::NONE,
                ));
            }
        }

        let painter = ui.painter().clone();
        for (row, &track) in tracks.iter().enumerate() {
            let y = all.top() + 48.0 + row_height * row as f32;
            let middle = y + row_height / 2.0;
            let head = Rect::from_min_size(pos2(all.left(), y), vec2(HEAD, row_height));
            if ui
                .interact(head, Id::new(("lane", track)), Sense::click())
                .clicked()
            {
                self.track = track;
            }
            if self.track == track {
                painter.rect_filled(head, 0, Color32::from_rgb(49, 47, 42));
            }
            painter.line_segment(
                [pos2(all.left(), y), pos2(all.right(), y)],
                Stroke::new(1.0_f32, BORDER),
            );
            painter.rect_filled(
                Rect::from_min_size(pos2(all.left() + 12.0, middle - 4.0), vec2(7.0, 8.0)),
                2,
                color(track),
            );
            painter.text(
                pos2(all.left() + if track >= 4 { 41.0 } else { 27.0 }, middle),
                Align2::LEFT_CENTER,
                if track == 0 {
                    "Minus One"
                } else {
                    NAMES[track]
                },
                FontId::proportional(13.0),
                INK,
            );
            if track == 0
                && ui
                    .put(
                        Rect::from_center_size(pos2(head.right() - 20.0, middle), vec2(26.0, 24.0)),
                        Button::new(if expanded { "−" } else { "+" }),
                    )
                    .on_hover_text("Expand or collapse music stems")
                    .clicked()
            {
                self.state.expanded.store(!expanded, Relaxed);
                if expanded && self.track >= 4 {
                    self.track = 0;
                }
            }
            let bins = &s.waves[track];
            let pixels = timeline.width().ceil() as usize;
            let frames_per_bin = s.frames.div_ceil(6144).max(1) as f64;
            let strength = if self.state.mute_mask.load(Relaxed) & (1 << track) == 0 {
                0.83
            } else {
                0.4
            };
            for pixel in 0..pixels {
                let first = ((start + span * pixel as f64 / pixels as f64) * rate / frames_per_bin)
                    as usize;
                if first >= bins.len() {
                    break;
                }
                let stop = ((start + span * (pixel + 1) as f64 / pixels as f64) * rate
                    / frames_per_bin)
                    .ceil() as usize;
                let [lo, hi] = bins[first..stop.max(first + 1).min(bins.len())]
                    .iter()
                    .fold([0.0_f32; 2], |[lo, hi], &[a, b]| [lo.min(a), hi.max(b)]);
                let at = timeline.left() + pixel as f32 + 0.5;
                let scale = row_height * 0.44;
                plot.line_segment(
                    [
                        pos2(at, middle - hi.min(1.0) * scale),
                        pos2(at, middle - lo.max(-1.0) * scale),
                    ],
                    Stroke::new(1.0_f32, color(track).gamma_multiply(strength)),
                );
            }
        }
        let cursor = x(self.time(s));
        plot.line_segment(
            [pos2(cursor, all.top()), pos2(cursor, all.bottom())],
            Stroke::new(1.3_f32, ACCENT),
        );
        painter.rect_stroke(all, 4, Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
    }

    fn mixer(&mut self, ui: &mut Ui) {
        let tracks = visible_tracks(self.state.expanded.load(Relaxed));
        deck().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Mixer").size(16.0).strong());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button(format!("{} routing", NAMES[self.track]), |ui| {
                        for (bus, label) in [
                            (OutputBus::Main, "Main output"),
                            (OutputBus::Second, "Second output"),
                        ] {
                            let mask = &self.state.routes[bus as usize];
                            let bit = 1 << self.track;
                            let mut selected = mask.load(Relaxed) & bit != 0;
                            if ui.checkbox(&mut selected, label).changed() {
                                mask.fetch_xor(bit, Relaxed);
                            }
                        }
                    });
                    ui.label(mono(
                        if self.state.split.load(Relaxed) {
                            "L  Music / FOH     R  Music + monitor / IEM"
                        } else {
                            if self.second_output.is_some() {
                                "Two stereo outputs"
                            } else {
                                "Stereo monitor"
                            }
                        },
                        MUTED,
                    ));
                });
            });
            let width = ((ui.available_width() - (tracks.len() - 1) as f32 * 8.0)
                / tracks.len() as f32)
                .floor();
            ui.horizontal(|ui| {
                for &i in tracks {
                    self.strip(ui, i, width);
                }
            });
        });
    }

    fn strip(&mut self, ui: &mut Ui, i: usize, width: f32) {
        let (r, _) = ui.allocate_exact_size(vec2(width, 114.0), Sense::hover());
        let tint = color(i);
        ui.painter().rect_filled(
            r,
            4,
            if self.track == i {
                Color32::from_rgb(33, 54, 57)
            } else {
                PLOT
            },
        );
        ui.painter().rect_stroke(
            r,
            4,
            Stroke::new(
                1.0_f32,
                if self.track == i {
                    tint.gamma_multiply(0.62)
                } else {
                    BORDER
                },
            ),
            StrokeKind::Inside,
        );
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(i)
                .max_rect(r.shrink2(vec2(8.0, 5.0)))
                .layout(Layout::top_down(Align::Min)),
        );
        cell.spacing_mut().item_spacing = vec2(4.0, 4.0);
        cell.horizontal(|ui| {
            let (dot, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
            ui.painter().circle_filled(dot.center(), 3.5, tint);
            let name = RichText::new(NAMES[i]).size(14.0).strong();
            if ui.add(Button::new(name).frame(false)).clicked() {
                self.track = i;
            }
        });
        let mut db = audio::db(f32::from_bits(self.state.gain[i].load(Relaxed))).max(-60.0);
        let peak = f32::from_bits(self.state.peaks[i].load(Relaxed));
        cell.horizontal(|ui| {
            let control_width = (ui.available_width() - 61.0).max(30.0);
            ui.spacing_mut().slider_width = control_width;
            if ui
                .add(egui::Slider::new(&mut db, -60.0..=6.0).show_value(false))
                .on_hover_text(format!("{} volume", NAMES[i]))
                .changed()
            {
                self.track = i;
                let gain = if db <= -60.0 {
                    0.0
                } else {
                    10.0_f32.powf(db / 20.0)
                };
                self.state.gain[i].store(gain.to_bits(), Relaxed);
            }
            ui.label(mono(
                if db <= -60.0 {
                    "−∞ dB".into()
                } else {
                    format!("{db:+.1} dB")
                },
                INK,
            ));
        });
        let (rect, _) = cell.allocate_exact_size(vec2(cell.available_width(), 5.0), Sense::hover());
        meter(&cell, rect, peak, tint, false);
        cell.horizontal(|ui| {
            for (key, hint, mask) in [
                ("M", "Mute", &self.state.mute_mask),
                ("S", "Solo", &self.state.solo_mask),
            ] {
                if ui
                    .add_sized(
                        vec2(24.0, 21.0),
                        Button::new(key).selected(mask.load(Relaxed) & (1 << i) != 0),
                    )
                    .on_hover_text(hint)
                    .clicked()
                {
                    self.track = i;
                    mask.fetch_xor(1 << i, Relaxed);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(mono(
                    if peak <= 0.0001 {
                        "−∞ dBFS".into()
                    } else {
                        format!("{:.1} dBFS", audio::db(peak))
                    },
                    if peak >= 1.0 { RED } else { MUTED },
                ))
                .on_hover_text("Post-fader peak");
            });
        });
    }

    fn import_form(&mut self, ui: &mut Ui) {
        ui.add_enabled_ui(!self.busy, |ui| {
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 118.0).max(180.0);
                let edit = ui.add_sized(
                    vec2(width, 35.0),
                    egui::TextEdit::singleline(&mut self.url)
                        .hint_text("Paste a YouTube or YouTube Music link"),
                );
                let load = ui.add_sized(vec2(105.0, 35.0), action("Process")).clicked();
                if load || (edit.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))) {
                    match pipeline::parse_source(self.url.trim()) {
                        Ok(source @ Source::Youtube(_)) => {
                            ui.close_menu();
                            self.url.clear();
                            self.load(ui.ctx(), source);
                        }
                        Ok(Source::File(_)) => {
                            self.error =
                                Some("Enter a YouTube link or choose an audio file.".into())
                        }
                        Err(error) => self.error = Some(error.to_string()),
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Choose audio file").clicked()
                    && let Some(path) = rfd::FileDialog::new()
                        .add_filter("Audio", &["wav", "flac", "mp3"])
                        .pick_file()
                {
                    ui.close_menu();
                    self.load(ui.ctx(), Source::File(path));
                }
                ui.label(mono("WAV / FLAC / MP3", MUTED));
            });
        });
    }

    fn songs(&mut self, ui: &mut Ui) {
        ui.heading("Songs");
        ui.add_space(8.0);
        if self.library.data.songs.is_empty() {
            ui.label(RichText::new("Processed songs will appear here.").color(MUTED));
            return;
        }
        let mut path = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for song in &self.library.data.songs {
                ui.horizontal(|ui| {
                    if ui.add_enabled(!self.busy, Button::new("Open")).clicked() {
                        path = Some(song.path.clone());
                    }
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(RichText::new(&song.title).strong()).truncate());
                        ui.label(mono(session_details(song), MUTED));
                    });
                });
                ui.separator();
            }
        });
        if let Some(path) = path {
            self.open_path(ui.ctx(), path);
        }
    }

    fn recent_sessions(&mut self, ui: &mut Ui) {
        ui.heading("Recent Sessions");
        let mut open = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for item in &self.library.data.recent {
                deck().show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button("Resume")
                                .on_hover_text(item.path.display().to_string())
                                .clicked()
                            {
                                open = Some(item.path.clone());
                            }
                            ui.label(mono(session_details(item), MUTED));
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(&item.title).strong())
                                        .truncate(),
                                );
                            });
                        });
                    });
                });
            }
        });
        if let Some(path) = open {
            self.open_path(ui.ctx(), path);
        }
    }

    fn empty(&mut self, ui: &mut Ui) {
        let width = ui.available_width().min(600.0);
        ui.add_space(if self.busy || self.library.data.recent.is_empty() {
            (ui.available_height() * 0.27).min(176.0)
        } else {
            35.0
        });
        ui.vertical_centered(|ui| {
            if self.busy {
                ui.label(
                    RichText::new(
                        self.progress
                            .as_ref()
                            .map_or("Preparing session", |p| p.stage),
                    )
                    .size(30.0)
                    .strong(),
                );
                if let Some(p) = &self.progress {
                    ui.label(RichText::new(&p.line).color(MUTED));
                    if let Some(fraction) = p.fraction {
                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .desired_width(275.0)
                                .show_percentage(),
                        );
                    }
                }
                self.activity_menu(ui, "View activity");
            } else {
                ui.label(RichText::new("Load your first song").size(36.0).strong());
                ui.label(
                    RichText::new("Separate the drums, set the click, and build your monitor mix.")
                        .size(15.0)
                        .color(MUTED),
                );
                ui.add_space(14.0);
                ui.allocate_ui(vec2(width, 80.0), |ui| self.import_form(ui));
                if ui.button("Open practice demo").clicked() {
                    self.open_demo();
                }
                ui.add_space(12.0);
                if !self.library.data.recent.is_empty() {
                    ui.allocate_ui_with_layout(
                        vec2(width, ui.available_height()),
                        Layout::top_down(Align::Min),
                        |ui| self.recent_sessions(ui),
                    );
                }
            }
        });
    }

    fn status(&mut self, ui: &mut Ui, session: Option<&Session>) {
        if let Some(error) = self.library_error.as_deref() {
            ui.colored_label(RED, error);
        }
        if let Some(error) = self.error.clone() {
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(error.lines().next().unwrap_or(&error))
                            .color(RED)
                            .strong(),
                    )
                    .truncate(),
                );
                if self.source.is_some() && !self.busy && ui.button("Retry source").clicked() {
                    self.load(ui.ctx(), self.source.clone().unwrap());
                }
            });
        }
        if session.is_some()
            && let Some(p) = &self.progress
        {
            ui.horizontal(|ui| {
                ui.label(RichText::new(p.stage).color(ACCENT).strong());
                if let Some(value) = p.fraction {
                    ui.add(
                        egui::ProgressBar::new(value)
                            .desired_width(90.0)
                            .show_percentage(),
                    );
                }
                ui.add(egui::Label::new(&p.line).truncate());
            });
        }
        ui.horizontal(|ui| {
            if let Some(error) = &self.audio_error {
                ui.label(mono(format!("Audio output · {error}"), RED));
            } else if let Some(s) = session {
                ui.label(mono(
                    format!("{} Hz · {} bit · {}", s.rate, s.bits, self.device),
                    MUTED,
                ));
            } else {
                ui.label(mono(&self.device, MUTED));
            }
            if !self.notice.is_empty() {
                ui.separator();
                ui.label(mono(&self.notice, INK));
            }
            if let Some(preview) = self
                .state
                .sound_check
                .load()
                .as_ref()
                .filter(|preview| preview.active())
            {
                ui.separator();
                ui.label(mono(
                    format!("Sound Check · {}", preview.test.label()),
                    ACCENT,
                ));
            }
            if let Some(path) = &self.export_path
                && ui.small_button("Show files").clicked()
                && let Some(folder) = path.parent()
                && let Err(error) = pipeline::command("explorer.exe").arg(folder).spawn()
            {
                self.error = Some(error.to_string());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if session.is_some() {
                    ui.label(mono("Space  Play    ← →  Seek    M / S  Mix", MUTED));
                }
            });
        });
    }

    fn marker_editor(&mut self, ui: &Ui, session: &Arc<Session>, id: Id, anchor: &egui::Response) {
        let Some(mut edit) = self.edit.take() else {
            return;
        };
        let response = egui::popup::popup_below_widget(
            ui,
            id,
            anchor,
            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
            |ui| {
                ui.set_min_width(230.0);
                ui.label("Marker name");
                ui.add(egui::TextEdit::singleline(&mut edit.marker.label).char_limit(52));
                ui.horizontal(|ui| {
                    ui.label("Position");
                    ui.add(
                        egui::DragValue::new(&mut edit.marker.time)
                            .range(0.0..=session.duration())
                            .speed(0.05)
                            .suffix(" s"),
                    );
                });
                ui.checkbox(&mut edit.marker.cue, "Speak one bar early");
                let mut apply = false;
                let mut delete = false;
                let mut cancel = false;
                ui.horizontal(|ui| {
                    apply = ui
                        .add_enabled(
                            !self.busy && !edit.marker.label.trim().is_empty(),
                            action("Save marker"),
                        )
                        .clicked();
                    if edit.index.is_some() {
                        delete = ui.add_enabled(!self.busy, Button::new("Delete")).clicked();
                    }
                    cancel = ui.button("Cancel").clicked();
                });
                (apply, delete, cancel)
            },
        );
        if let Some((apply, delete, cancel)) = response {
            if apply || delete {
                let mut markers = session.markers.clone();
                edit.marker.label = edit.marker.label.trim().into();
                match (edit.index, delete) {
                    (Some(i), true) => {
                        markers.remove(i);
                    }
                    (Some(i), false) => markers[i] = edit.marker,
                    (None, _) => markers.push(edit.marker),
                }
                self.update_markers(ui.ctx(), session.clone(), markers);
                ui.memory_mut(|memory| memory.close_popup());
                return;
            }
            if cancel {
                ui.memory_mut(|memory| memory.close_popup());
            } else if ui.memory(|memory| memory.is_popup_open(id)) {
                self.edit = Some(edit);
            }
        }
    }
}

impl eframe::App for Studio {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
        self.drums.tick(ctx);
        if ctx.input(|input| input.key_pressed(Key::Escape)) {
            self.state.stop_sound_check();
        }
        let session = self.state.session.load_full();
        if let Some(s) = &session {
            self.keyboard(ctx, s);
        }
        egui::TopBottomPanel::top("header")
            .frame(base(15.0))
            .show(ctx, |ui| self.header(ui, session.as_ref()));
        egui::TopBottomPanel::bottom("status")
            .frame(base(8.0))
            .show(ctx, |ui| self.status(ui, session.as_deref()));
        if session.is_some() {
            egui::TopBottomPanel::bottom("mixer")
                .frame(base(8.0))
                .show(ctx, |ui| self.mixer(ui));
        }
        if self.show_songs {
            egui::SidePanel::right("songs")
                .resizable(false)
                .exact_width(246.0)
                .frame(base(14.0))
                .show(ctx, |ui| self.songs(ui));
        }
        if self.show_setlist {
            egui::SidePanel::right("setlist")
                .resizable(false)
                .exact_width(276.0)
                .frame(base(12.0))
                .show(ctx, |ui| self.setlist(ui));
        }
        egui::CentralPanel::default()
            .frame(base(12.0))
            .show(ctx, |ui| {
                if let Some(s) = &session {
                    self.transport(ui, s);
                    self.arrangement(ui, s);
                } else {
                    self.empty(ui);
                }
            });
        if self.project.is_some() {
            let now = Instant::now();
            if now >= self.next_autosave {
                self.save_progress();
                self.next_autosave = now + AUTOSAVE_INTERVAL;
            }
            ctx.request_repaint_after(self.next_autosave.saturating_duration_since(now));
        }
        if self.state.playing.load(Relaxed)
            || self
                .state
                .sound_check
                .load()
                .as_ref()
                .is_some_and(|preview| preview.active())
            || self
                .state
                .output_peaks
                .iter()
                .any(|p| f32::from_bits(p.load(Relaxed)) > 0.001)
        {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        self.pause_for_load();
        self.drums.close();
    }
}

fn visible_tracks(expanded: bool) -> &'static [usize] {
    if expanded {
        &[0, 4, 5, 6, 1, 2, 3]
    } else {
        &[0, 1, 2, 3]
    }
}

fn session_details(session: &SessionInfo) -> String {
    let seconds = session.duration.round() as u64;
    format!(
        "{}:{:02} · {:.0} BPM",
        seconds / 60,
        seconds % 60,
        session.bpm
    )
}

fn option<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, choices: [(T, &str); 2]) {
    ui.label(label);
    ui.horizontal(|ui| {
        for (key, label) in choices {
            ui.selectable_value(value, key, label);
        }
    });
    ui.end_row();
}

fn action(label: &str) -> Button<'_> {
    Button::new(RichText::new(label).strong().color(CHASSIS)).fill(ACCENT)
}

fn base(margin: f32) -> egui::Frame {
    egui::Frame::new().fill(CHASSIS).inner_margin(margin)
}

fn deck() -> egui::Frame {
    egui::Frame::new()
        .fill(DECK)
        .inner_margin(10.0)
        .corner_radius(4)
        .stroke(Stroke::new(1.0_f32, BORDER))
}

fn mono(value: impl Into<String>, color: Color32) -> RichText {
    RichText::new(value)
        .font(FontId::monospace(11.5))
        .color(color)
}

fn color(i: usize) -> Color32 {
    let [r, g, b] = COLORS[i];
    Color32::from_rgb(r, g, b)
}

fn clock(time: f64) -> String {
    let ms = (time * 1000.0).floor() as u64;
    format!(
        "{:02}:{:02}.{:03}",
        ms / 60_000,
        ms / 1_000 % 60,
        ms % 1_000
    )
}

fn meter(ui: &Ui, rect: Rect, peak: f32, tint: Color32, vertical: bool) {
    ui.painter().rect_filled(rect, 1, GRID);
    let fill = ((audio::db(peak) + 60.0) / 60.0).clamp(0.0, 1.0);
    let color = if peak >= 1.0 { RED } else { tint };
    if vertical {
        for segment in 0..16 {
            if fill * 16.0 <= segment as f32 {
                break;
            }
            let y = rect.bottom() - (segment + 1) as f32 * rect.height() / 16.0;
            ui.painter().rect_filled(
                Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 3.0)),
                1,
                color,
            );
        }
    } else {
        ui.painter().rect_filled(
            Rect::from_min_size(rect.min, vec2(rect.width() * fill, rect.height())),
            1,
            color,
        );
    }
}
