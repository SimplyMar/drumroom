//! Library policy. Reduced precision only applies at initial import.
use crate::{
    audio::Transport,
    codec,
    pipeline::{self, Progress, Reporter, Settings, Source},
    project::{self, SessionInfo},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug, Default)]
pub enum Mode {
    #[default]
    Original,
    Flac24,
    Compact,
}
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Policy {
    pub mode: Mode,
    pub keep_source: bool,
    pub clean_analysis: bool,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            mode: Mode::Original,
            keep_source: true,
            clean_analysis: true,
        }
    }
}
impl Policy {
    pub fn read() -> Self {
        fs::read(pipeline::library_root().join("storage.json"))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or_default()
    }
    pub fn save(self) -> Result<()> {
        atomic(&pipeline::library_root().join("storage.json"), &self)
    }
}
fn atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent)?;
    let mut f = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut f, value)?;
    f.flush()?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}
pub(crate) fn cached(paths: &Path, key: &str) -> Option<SessionInfo> {
    let name =
        serde_json::from_slice::<String>(&fs::read(paths.join("imports").join(key)).ok()?).ok()?;
    if !name.starts_with("song-")
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return None;
    }
    let path = paths.join("songs").join(name).join("session.iem");
    project::load(&path).ok().map(|(_, _, info, _)| info)
}
pub fn import(source: &Source, settings: Settings, report: &Reporter) -> Result<SessionInfo> {
    let base = pipeline::library_root();
    let policy = Policy::read();
    let id = match source {
        Source::Youtube(url) => pipeline::video_id(url)?,
        Source::File(path) => pipeline::digest_file(path)?,
    };
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "Invalid source identifier"
    );
    let ext = if settings.flac { "flac" } else { "wav" };
    let key = format!("{id}-{}-{}-{ext}", settings.rate, settings.bits);
    let model = if settings.fine_tuned {
        "htdemucs_ft"
    } else {
        "htdemucs"
    };
    let tag = format!(
        "{key}-{model}-{}-{}-{:?}.json",
        settings.bars, settings.double_time, policy.mode
    );
    if let Some(info) = cached(&base, &tag) {
        return Ok(info);
    }
    let session = pipeline::process(source, settings, report)?;
    let songs = base.join("songs");
    fs::create_dir_all(&songs)?;
    let folder = tempfile::Builder::new()
        .prefix("song-")
        .tempdir_in(&songs)?;
    let mut progress = Transport::new().progress();
    progress.loop_b = session.frames as u64;
    report(Progress {
        stage: "Storage",
        line: "Writing and verifying session".into(),
        fraction: None,
    });
    let mode = match policy.mode {
        Mode::Original => 0,
        Mode::Flac24 => 1,
        Mode::Compact => 2,
    };
    let info = project::save_mode(
        &folder.path().join("session.iem"),
        &session,
        progress,
        &[],
        mode,
    )?;
    let dir = folder.keep();
    let _ = atomic(
        &base.join("imports").join(tag),
        &dir.file_name().unwrap().to_string_lossy(),
    );
    if policy.clean_analysis {
        clean_analysis(
            &base.join("analysis-v2").join(format!("{key}-{model}")),
            model,
        );
    }
    if !policy.keep_source {
        for file in [format!("{key}.{ext}"), format!("{key}.{ext}.flac")] {
            let cached = base.join("sources").join(file);
            if !matches!(source,Source::File(p) if p.canonicalize().ok()==cached.canonicalize().ok())
            {
                let _ = fs::remove_file(cached);
            }
        }
    }
    Ok(info)
}
pub(crate) fn clean_analysis(folder: &Path, model: &str) {
    let Ok(dir) = folder.canonicalize() else {
        return;
    };
    let Some(parent) = folder.parent().and_then(|p| p.canonicalize().ok()) else {
        return;
    };
    if dir.parent() != Some(&parent) {
        return;
    }
    let stems = dir.join("stems").join(model).join("song");
    if let Ok(real) = stems.canonicalize()
        && real == stems
    {
        for stem in ["bass", "vocals", "drums", "other"] {
            let _ = fs::remove_file(real.join(format!("{stem}.wav")));
        }
        let _ = fs::remove_file(dir.join("analysis.json"));
        for p in [stems, dir.join("stems").join(model), dir.join("stems"), dir] {
            let _ = fs::remove_dir(p);
        }
    }
}
pub fn optimize(paths: Vec<PathBuf>, report: &Reporter) -> Result<String> {
    let mut saved = 0u64;
    let mut count = 0;
    let mut identical = std::collections::HashMap::<[u8; 32], PathBuf>::new();
    for (i, path) in paths.iter().enumerate() {
        let mut file = File::open(path)?;
        let mut magic = [0u8; 8];
        file.read_exact(&mut magic)?;
        if &magic != codec::V1 {
            continue;
        }
        let old = project::inspect(path)?;
        report(Progress {
            stage: "Storage",
            line: format!("Checking {} · {}/{}", old.title, i + 1, paths.len()),
            fraction: Some(i as f32 / paths.len() as f32),
        });
        let before = file.metadata()?;
        let parent = path.parent().unwrap();
        let mut stage = tempfile::NamedTempFile::new_in(parent)?;
        let hash = codec::verified_v1(path, stage.as_file_mut())?;
        let bytes = stage.as_file().metadata()?.len();
        if bytes >= before.len() {
            continue;
        }
        stage.as_file().set_modified(before.modified()?)?;
        ensure!(
            project::inspect(path)?.revision == old.revision,
            "Session changed during optimization"
        );
        drop(file);
        if let Some(first) = identical.get(&hash)
            && first.metadata()?.modified()? == before.modified()?
        {
            let tmp = tempfile::tempdir_in(parent)?;
            let link = tmp.path().join("copy.iem");
            if fs::hard_link(first, &link).is_ok() {
                fs::rename(&link, path)?;
                saved += before.len();
                count += 1;
                continue;
            }
        }
        stage.persist(path)?;
        identical.insert(hash, path.clone());
        saved += before.len() - bytes;
        count += 1;
    }
    Ok(format!(
        "Optimized {count} sessions · {:.2} GB saved",
        saved as f64 / 1e9
    ))
}

#[derive(Default)]
pub struct Manager {
    pub open: bool,
    policy: Policy,
    rows: Vec<(String, PathBuf, u64, bool)>,
}
impl Manager {
    pub fn refresh(&mut self, songs: &[SessionInfo]) {
        self.policy = Policy::read();
        self.rows = songs
            .iter()
            .map(|s| {
                let mut magic = [0u8; 8];
                let bytes = File::open(&s.path)
                    .and_then(|mut f| {
                        f.read_exact(&mut magic)?;
                        Ok(f.metadata()?.len())
                    })
                    .unwrap_or(0);
                (s.title.clone(), s.path.clone(), bytes, &magic == codec::V1)
            })
            .collect();
        self.rows.sort_by_key(|r| std::cmp::Reverse(r.2));
    }
    pub fn show(
        &mut self,
        ctx: &eframe::egui::Context,
        busy: bool,
    ) -> Result<Option<Vec<PathBuf>>> {
        use eframe::egui;
        let mut open = self.open;
        let mut work = None;
        let before = self.policy;
        egui::Window::new("Storage Manager").open(&mut open).default_width(540.).show(ctx,|ui|{
        let total:u64=self.rows.iter().map(|r|r.2).sum();
        let legacy=self.rows.iter().filter(|r|r.3).count();
        ui.heading(format!("{} sessions   ·   {:.2} GB logical",self.rows.len(),total as f64/1e9));
        ui.small("Identical linked sessions can share disk space. Sizes below are per file.");
        ui.separator();
        ui.strong("Storage for new imports");
        ui.radio_value(&mut self.policy.mode,Mode::Original,"Original   ·   exact float32, buffered playback");
        ui.radio_value(&mut self.policy.mode,Mode::Flac24,"Lossless 24-bit   ·   FLAC after conversion to 24-bit");
        ui.radio_value(&mut self.policy.mode,Mode::Compact,"Compact   ·   lossy Opus 192 kbps per stereo stem");
        ui.small("FLAC and Opus require FFmpeg and decode fully on open. Saving an edit uses Original to avoid another conversion.");
        ui.checkbox(&mut self.policy.clean_analysis,"Remove AI cache after verified import");
        ui.checkbox(&mut self.policy.keep_source,"Keep cached source audio after import");
        ui.separator();
        ui.horizontal(|ui|{
            if ui.add_enabled(!busy && legacy>0,egui::Button::new("Optimize Existing Library")).clicked(){
                work=Some(self.rows.iter().filter(|r|r.3).map(|r|r.1.clone()).collect());
            }
            ui.label(format!("{legacy} legacy files · bit-exact only"));
        });
        ui.small("Replaces each legacy file only after comparing every sample. Close other editions before optimizing.");
        egui::ScrollArea::vertical().max_height(225.).show(ui,|ui|{
          for (title,path,bytes,legacy) in &self.rows{ui.horizontal(|ui|{
            ui.monospace(format!("{:>6.1} MB",*bytes as f64/1e6));
            ui.label(if *bytes==0{"Missing"}else if *legacy{"v1"}else{"v2"});
            ui.label(title).on_hover_text(path.display().to_string());
          });}
        });
    });
        self.open = open;
        if before.mode != self.policy.mode
            || before.keep_source != self.policy.keep_source
            || before.clean_analysis != self.policy.clean_analysis
        {
            self.policy.save()?;
        }
        Ok(work)
    }
}
