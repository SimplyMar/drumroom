use crate::session::{self, Analysis, Audio, Marker, Session};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs,
    io::{BufReader, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
};

#[derive(Clone, Copy, Deserialize, Serialize)]
pub struct Settings {
    pub rate: u32,
    pub bits: u16,
    pub flac: bool,
    pub bars: u8,
    #[serde(default)]
    pub double_time: bool,
    pub fine_tuned: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            rate: 48_000,
            bits: 24,
            flac: false,
            bars: 1,
            double_time: false,
            fine_tuned: false,
        }
    }
}

#[derive(Clone)]
pub enum Source {
    File(PathBuf),
    Youtube(String),
}

pub struct Progress {
    pub stage: &'static str,
    pub line: String,
    pub fraction: Option<f32>,
}

pub type Reporter = dyn Fn(Progress);

fn status(report: &Reporter, stage: &'static str, line: impl Into<String>) {
    report(Progress {
        stage,
        line: line.into(),
        fraction: None,
    });
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command
}

pub fn run(mut command: Command, stage: &'static str, report: &Reporter) -> Result<()> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| {
            format!(
                "{stage}: could not start {}",
                command.get_program().to_string_lossy()
            )
        })?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (send, receive) = mpsc::channel();
    let out = send.clone();
    let stdout = thread::spawn(move || stream_lines(stdout, out));
    let stderr = thread::spawn(move || stream_lines(stderr, send));
    let percent = Regex::new(r"([0-9]+(?:\.[0-9]+)?)\s*%").unwrap();
    let mut tail = Vec::new();
    for line in receive {
        let fraction = percent
            .captures(&line)
            .and_then(|m| m[1].parse::<f32>().ok())
            .map(|p| (p / 100.0).clamp(0.0, 1.0));
        report(Progress {
            stage,
            line: line.clone(),
            fraction,
        });
        if tail.len() >= 10 {
            tail.remove(0);
        }
        tail.push(line);
    }
    let _ = stdout.join();
    let _ = stderr.join();
    let exit = child.wait()?;
    ensure!(
        exit.success(),
        "{stage} failed ({exit})\n{}",
        tail.join("\n")
    );
    Ok(())
}

fn stream_lines(stream: impl Read, send: mpsc::Sender<String>) {
    let mut line = Vec::new();
    for byte in BufReader::new(stream).bytes().map_while(Result::ok) {
        if byte == b'\n' || byte == b'\r' {
            if !line.is_empty()
                && send
                    .send(String::from_utf8_lossy(&line).trim().to_owned())
                    .is_err()
            {
                return;
            }
            line.clear();
        } else if line.len() < 8192 {
            line.push(byte);
        }
    }
    if !line.is_empty() {
        let _ = send.send(String::from_utf8_lossy(&line).into_owned());
    }
}

pub fn root() -> PathBuf {
    std::env::var_os("DRUMLESS_DATA")
        .map(PathBuf::from)
        .or_else(|| {
            app_dir()
                .filter(|p| p.join("worker/python/python.exe").is_file())
                .map(|p| p.join("data"))
        })
        .unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("Drumroom")
        })
}

pub fn library_root() -> PathBuf {
    root()
}

fn app_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()?
        .parent()
        .map(Path::to_path_buf)
}

fn bundled_tools_path() -> Option<(PathBuf, std::ffi::OsString)> {
    let tools = [app_dir(), installed_runtime()]
        .into_iter()
        .flatten()
        .map(|root| root.join("tools"))
        .find(|path| path.is_dir())?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(tools.clone()).chain(std::env::split_paths(&path));
    Some((tools, std::env::join_paths(paths).ok()?))
}

fn media_command(program: &str) -> Command {
    if let Some((tools, path)) = bundled_tools_path() {
        let executable = tools.join(format!("{program}.exe"));
        if executable.is_file() {
            let mut cmd = command(executable);
            cmd.env("PATH", path);
            return cmd;
        }
    }
    command(program)
}

fn installed_runtime() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|path| path.join("Programs").join("Drumless IEM Studio"))
}

fn worker_dir() -> PathBuf {
    std::env::var_os("DRUMLESS_WORKER")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("worker");
            app_dir()
                .map(|path| path.join("worker"))
                .into_iter()
                .chain(std::iter::once(source.clone()))
                .chain(installed_runtime().map(|path| path.join("worker")))
                .find(|path| {
                    path.join("python/python.exe").is_file()
                        || path.join(".venv/Scripts/python.exe").is_file()
                })
                .unwrap_or(source)
        })
}

fn worker(subcommand: &str) -> Result<Command> {
    let directory = worker_dir();
    let bundled = directory.join("python/python.exe");
    let portable = bundled.is_file();
    let python = if portable {
        bundled
    } else {
        directory.join(".venv/Scripts/python.exe")
    };
    ensure!(
        python.is_file(),
        "Local AI worker missing. Open Drumroom > Set up or repair local AI from the Start menu."
    );
    let mut cmd = command(python);
    cmd.arg("-u")
        .arg(directory.join("worker.py"))
        .arg(subcommand)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8");
    if portable {
        cmd.env_remove("PYTHONHOME")
            .env_remove("PYTHONPATH")
            .env("PYTHONNOUSERSITE", "1")
            .env("TORCH_HOME", directory.join("models/torch"))
            .env("HF_HOME", directory.join("models/huggingface"))
            .env("HF_HUB_OFFLINE", "1");
    }
    if let Some((_, path)) = bundled_tools_path() {
        cmd.env("PATH", path);
    }
    Ok(cmd)
}

pub(crate) fn ffmpeg() -> Command {
    let mut cmd = media_command("ffmpeg");
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"]);
    cmd
}

fn format_audio(
    input: &Path,
    output: &Path,
    rate: u32,
    codec: &str,
    bits: u16,
    stage: &'static str,
    report: &Reporter,
) -> Result<()> {
    let mut cmd = ffmpeg();
    cmd.arg("-i")
        .arg(input)
        .args(["-map", "0:a:0", "-vn", "-ac", "2", "-ar"])
        .arg(rate.to_string())
        .args(["-c:a", codec]);
    if codec == "flac" {
        cmd.args(["-sample_fmt", if bits == 16 { "s16" } else { "s32" }]);
        cmd.args(["-bits_per_raw_sample", &bits.to_string()]);
    }
    cmd.arg(output);
    run(cmd, stage, report)
}

pub(crate) fn video_id(url: &str) -> Result<String> {
    let url = url::Url::parse(url.trim()).context("Enter a valid YouTube video URL")?;
    ensure!(
        matches!(url.scheme(), "https" | "http"),
        "Enter a YouTube HTTP or HTTPS URL"
    );
    let mut parts = url.path_segments().into_iter().flatten();
    let id = match url.host_str() {
        Some("youtu.be") => parts.next().map(str::to_owned),
        Some("youtube.com" | "www.youtube.com" | "m.youtube.com" | "music.youtube.com") => {
            match parts.next() {
                Some("watch") => url
                    .query_pairs()
                    .find(|(key, _)| key == "v")
                    .map(|(_, value)| value.into_owned()),
                Some("shorts" | "live" | "embed") => parts.next().map(str::to_owned),
                _ => None,
            }
        }
        _ => None,
    }
    .context("Enter a link to a single YouTube video")?;
    ensure!(
        id.len() == 11
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
        "Invalid YouTube video ID"
    );
    Ok(id)
}

pub(crate) fn digest_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path).with_context(|| format!("Open {}", path.display()))?;
    let mut digest = Sha256::new();
    std::io::copy(&mut file, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

fn ingest(
    source: &Source,
    settings: Settings,
    work: &Path,
    report: &Reporter,
) -> Result<(PathBuf, String, String)> {
    let cache = root().join("sources");
    fs::create_dir_all(&cache)?;
    let (id, mut title) = match source {
        Source::File(path) => {
            let extension = path.extension().and_then(OsStr::to_str).unwrap_or("");
            ensure!(
                ["wav", "flac", "mp3"]
                    .iter()
                    .any(|v| v.eq_ignore_ascii_case(extension)),
                "Choose a WAV, FLAC, or MP3 file"
            );
            (
                digest_file(path)?,
                path.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            )
        }
        Source::Youtube(url) => {
            let id = video_id(url)?;
            (
                id.clone(),
                fs::read_to_string(cache.join(format!("{id}.title"))).unwrap_or(id),
            )
        }
    };
    let ext = if settings.flac { "flac" } else { "wav" };
    let key = format!("{id}-{}-{}-{ext}", settings.rate, settings.bits);
    let cached = cache.join(format!("{key}.{ext}"));
    if cached.is_file() {
        status(report, "Import", "Using the cached source");
        return Ok((cached, title, key));
    }

    let packed = cache.join(format!("{key}.{ext}.flac"));
    if packed.is_file() {
        status(report, "Import", "Using the losslessly archived source");
        return Ok((packed, title, key));
    }
    let downloaded;
    let input = match source {
        Source::File(path) => path,
        Source::Youtube(_) => {
            status(
                report,
                "YouTube",
                "Downloading the best available audio stream",
            );
            let name = work.join("download.%(ext)s");
            let mut cmd = media_command("yt-dlp");
            cmd.args([
                "--ignore-config",
                "--no-playlist",
                "--no-colors",
                "--newline",
                "--progress",
                "--progress-delta",
                "0.35",
                "-f",
                "bestaudio/best",
                "--write-info-json",
                "-o",
            ])
            .arg(name)
            .arg(format!("https://www.youtube.com/watch?v={id}"));
            run(cmd, "YouTube", report)?;
            let meta: serde_json::Value =
                serde_json::from_slice(&fs::read(work.join("download.info.json"))?)?;
            if let Some(name) = meta["title"].as_str() {
                title = name.to_owned();
            }
            fs::write(cache.join(format!("{id}.title")), &title)?;
            downloaded = fs::read_dir(work)?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .find(|p| {
                    p.file_stem() == Some(OsStr::new("download"))
                        && p.extension() != Some(OsStr::new("part"))
                })
                .context("yt-dlp did not produce an audio file")?;
            &downloaded
        }
    };
    status(
        report,
        "Import",
        format!(
            "Converting to {} · {} Hz · {} bit",
            ext.to_uppercase(),
            settings.rate,
            settings.bits
        ),
    );
    let codec = if settings.flac {
        "flac"
    } else if settings.bits == 16 {
        "pcm_s16le"
    } else {
        "pcm_s24le"
    };
    let intermediate = work.join(format!("source.{ext}"));
    format_audio(
        input,
        &intermediate,
        settings.rate,
        codec,
        settings.bits,
        "Import",
        report,
    )?;
    if let Err(error) = fs::rename(&intermediate, &cached)
        && !cached.is_file()
    {
        return Err(error.into());
    }
    Ok((cached, title, key))
}

pub fn process(source: &Source, settings: Settings, report: &Reporter) -> Result<Session> {
    ensure!(
        [44_100, 48_000].contains(&settings.rate)
            && [16, 24].contains(&settings.bits)
            && [1, 2].contains(&settings.bars),
        "Invalid session settings"
    );
    let base = root();
    fs::create_dir_all(&base)?;
    let work = tempfile::tempdir_in(&base)?;
    let (input, title, key) = ingest(source, settings, work.path(), report)?;
    let model = if settings.fine_tuned {
        "htdemucs_ft"
    } else {
        "htdemucs"
    };
    let analysis_cache = base.join("analysis-v2").join(format!("{key}-{model}"));
    let analysis_file = analysis_cache.join("analysis.json");
    let cached = analysis_file.is_file();
    let active = if cached {
        analysis_cache.as_path()
    } else {
        work.path()
    };
    let sources = active.join("stems");
    let demucs_input = active.join("song.wav");
    let stem_dir = sources.join(model).join("song");
    if !cached {
        format_audio(
            &input,
            &demucs_input,
            44_100,
            "pcm_s24le",
            24,
            "Import",
            report,
        )?;
        let legacy = base
            .join("analysis-v1")
            .join(format!("{key}-{model}"))
            .join("stems")
            .join(model)
            .join("song");
        let stem_names = ["bass.wav", "drums.wav", "vocals.wav", "other.wav"];
        if stem_names.iter().all(|file| legacy.join(file).is_file()) {
            status(
                report,
                "Analysis",
                "Reusing stems with the updated beat and section models",
            );
            fs::create_dir_all(&stem_dir)?;
            for file in stem_names {
                fs::hard_link(legacy.join(file), stem_dir.join(file))?;
            }
        } else {
            status(
                report,
                "Demucs",
                format!("Separating four stems with {model}"),
            );
            let mut cmd = worker("separate")?;
            cmd.arg(&demucs_input)
                .arg(&sources)
                .args(["--model", model]);
            run(cmd, "Demucs", report)?;
        }
        if model != "htdemucs" {
            // All-In-One's cache convention is named after its default separator.
            let canonical = sources.join("htdemucs/song");
            fs::create_dir_all(&canonical)?;
            for file in stem_names {
                fs::hard_link(stem_dir.join(file), canonical.join(file))?;
            }
        }
        let rhythm = work.path().join("rhythm.wav");
        status(
            report,
            "Analysis",
            "Preparing drums and bass for beat tracking",
        );
        let mut cmd = ffmpeg();
        cmd.arg("-i")
            .arg(stem_dir.join("drums.wav"))
            .arg("-i")
            .arg(stem_dir.join("bass.wav"))
            .args([
                "-filter_complex",
                "amix=inputs=2:normalize=0",
                "-c:a",
                "pcm_f32le",
            ])
            .arg(&rhythm);
        run(cmd, "Analysis", report)?;
        let mut cmd = worker("analyze")?;
        cmd.arg(&demucs_input)
            .arg(&sources)
            .arg(&rhythm)
            .arg(work.path().join("analysis.json"));
        run(cmd, "Analysis", report)?;
    } else {
        status(report, "Analysis", "Using cached stems and analysis");
    }

    status(report, "Arrange", "Aligning stems and rendering the click");
    let wave_file = work.path().join("working.wav");
    let load_audio = |path: &Path| -> Result<Vec<session::Frame>> {
        format_audio(
            path,
            &wave_file,
            settings.rate,
            "pcm_f32le",
            32,
            "Arrange",
            report,
        )?;
        session::read_wav(&wave_file, settings.rate)
    };
    let length = load_audio(&input)?.len();
    ensure!(length > 0, "Imported track contains no audio");
    let load_stem = |name: &str| -> Result<Vec<session::Frame>> {
        let mut audio = load_audio(&stem_dir.join(format!("{name}.wav")))?;
        audio.resize(length, [0.0; 2]);
        Ok(audio)
    };
    let drums = load_stem("drums")?;
    let bass = load_stem("bass")?;
    let vocals = load_stem("vocals")?;
    let other = load_stem("other")?;
    let analysis: Analysis = serde_json::from_slice(&fs::read(active.join("analysis.json"))?)?;
    let duration = length as f64 / f64::from(settings.rate);
    let (beats, pre_roll) = session::beat_grid(
        &analysis,
        duration,
        settings.bars,
        settings.rate,
        settings.double_time,
    )?;
    let lead = pre_roll as f64 / f64::from(settings.rate);
    // Keep instrument transitions anchored to the inferred bars when the player
    // adds subdivisions. Changing the click should never move a drum cue target.
    let natural_grid;
    let drum_beats = if settings.double_time {
        let (mut natural_beats, natural_lead) =
            session::beat_grid(&analysis, duration, settings.bars, settings.rate, false)?;
        let shift = lead - natural_lead as f64 / f64::from(settings.rate);
        for beat in &mut natural_beats {
            beat.time += shift;
        }
        natural_grid = natural_beats;
        &natural_grid
    } else {
        &beats
    };
    let markers = session::markers(&analysis, &beats, drum_beats, &drums, settings.rate, lead);
    let padded = |audio: Vec<session::Frame>| -> Audio {
        let mut target = Vec::with_capacity(length + pre_roll);
        target.resize(pre_roll, [0.0; 2]);
        target.extend(audio);
        target.into()
    };
    let music = padded(
        (0..length)
            .map(|i| std::array::from_fn(|c| bass[i][c] + vocals[i][c] + other[i][c]))
            .collect(),
    );
    let frames = pre_roll + length;
    let click = session::make_click(&beats, frames, settings.rate);
    let tracks = [
        music,
        padded(drums),
        click,
        Arc::from([]),
        padded(bass),
        padded(vocals),
        padded(other),
    ];
    let waves = tracks.each_ref().map(|audio| session::wave(audio));
    let mut session = Session {
        stream: None,
        edited_grid: false,
        grid_correction: None,
        title,
        rate: settings.rate,
        bits: settings.bits,
        lead,
        frames,
        beats,
        markers,
        tracks,
        waves,
    };
    if !cached {
        // Publish the analysis only after all expected artifacts were parsed.
        let parent = analysis_cache.parent().unwrap();
        fs::create_dir_all(parent)?;
        let stage = tempfile::tempdir_in(parent)?;
        for name in ["analysis.json", "stems"] {
            fs::rename(work.path().join(name), stage.path().join(name))?;
        }
        if let Err(error) = fs::rename(stage.path(), &analysis_cache)
            && !analysis_file.exists()
        {
            return Err(error.into());
        }
    }
    session.tracks[3] = render_cues(&session, &session.markers, report)?;
    session.waves[3] = session::wave(&session.tracks[3]);
    Ok(session)
}

use std::sync::Arc;

pub fn render_cues(session: &Session, markers: &[Marker], report: &Reporter) -> Result<Audio> {
    status(report, "Voice Cues", "Rendering English cues with Piper");
    let cue_cache = root().join("speech-v1");
    fs::create_dir_all(&cue_cache)?;
    let work = tempfile::tempdir_in(root())?;
    let mut placements = Vec::<(String, f64, f64)>::new();
    let count_in: Vec<_> = session.beats.iter().take_while(|b| b.bar < 0).collect();
    let first_song_beat = session
        .beats
        .get(count_in.len())
        .map_or(session.lead, |b| b.time);
    for beat in count_in.len().saturating_sub(4)..count_in.len() {
        let beat_time = count_in[beat];
        if let Some(word) =
            ["One", "Two", "Three", "Four"].get(beat_time.count.saturating_sub(1) as usize)
        {
            let next = count_in.get(beat + 1).map_or(first_song_beat, |b| b.time);
            placements.push(((*word).into(), beat_time.time, next));
        }
    }
    let mut transitions: Vec<_> = markers
        .iter()
        .filter(|marker| marker.cue)
        .filter_map(|marker| session::cue_time(session, marker.time).map(|at| (at, marker)))
        .collect();
    transitions.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (at, marker) in transitions {
        if let Some((name, previous, until)) = placements.last_mut()
            && at - *previous <= 0.10
            && *previous >= first_song_beat
        {
            if !name.split(". ").any(|label| label == marker.label) {
                if marker.drum_event {
                    *name = format!("{}. {name}", marker.label);
                } else {
                    name.push_str(". ");
                    name.push_str(&marker.label);
                }
            }
            *until = until.min(marker.time);
        } else {
            placements.push((marker.label.clone(), at, marker.time));
        }
    }
    for i in 1..placements.len() {
        placements[i - 1].2 = placements[i - 1].2.min(placements[i].1);
    }
    let mut phrases = std::collections::BTreeMap::new();
    for (text, _, _) in &placements {
        let hash = format!("{:x}", Sha256::digest(text.as_bytes()));
        phrases.insert(
            text.clone(),
            (
                cue_cache.join(format!("{hash}.wav")),
                work.path().join(format!("{hash}.wav")),
            ),
        );
    }
    let requests: Vec<_> = phrases
        .iter()
        .filter(|(_, (target, _))| !target.is_file())
        .map(|(text, (_, path))| serde_json::json!({"text":text, "path":path}))
        .collect();
    if !requests.is_empty() {
        let manifest = work.path().join("cues.json");
        fs::write(&manifest, serde_json::to_vec(&requests)?)?;
        let mut cmd = worker("speak")?;
        cmd.arg(&manifest);
        run(cmd, "Voice Cues", report)?;
        for (target, path) in phrases.values().filter(|(_, path)| path.is_file()) {
            if let Err(error) = fs::rename(path, target)
                && !target.is_file()
            {
                return Err(error.into());
            }
        }
    }
    let mut rendered = vec![[0.0_f32; 2]; session.frames];
    let padded = work.path().join("phrase.wav");
    let mut audio = std::collections::HashMap::new();
    for (text, at, until) in placements {
        let phrase = match audio.entry(text.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                format_audio(
                    &phrases[&text].0,
                    &padded,
                    session.rate,
                    "pcm_f32le",
                    32,
                    "Voice Cues",
                    report,
                )?;
                e.insert(session::read_wav(&padded, session.rate)?)
            }
        };
        let rate = f64::from(session.rate);
        let start = (at * rate).round() as usize;
        let onset = phrase
            .iter()
            .position(|frame| frame.iter().any(|v| v.abs() >= 0.003))
            .unwrap_or(0)
            .saturating_sub((session.rate / 200) as usize);
        let phrase = &phrase[onset..];
        let count = (((until - at) * rate).round() as usize).min(phrase.len());
        let fade = (session.rate as usize / 100).max(1);
        for (i, (target, source)) in rendered
            .iter_mut()
            .skip(start)
            .zip(phrase.iter())
            .take(count)
            .enumerate()
        {
            let edge = ((count - i - 1) as f32 / fade as f32).min(1.0);
            for c in 0..2 {
                target[c] = (target[c] + source[c] * edge * 0.78).clamp(-1.0, 1.0);
            }
        }
    }
    Ok(rendered.into())
}

pub fn parse_source(value: &str) -> Result<Source> {
    let source = if value.starts_with("https://") || value.starts_with("http://") {
        video_id(value)?;
        Source::Youtube(value.into())
    } else if !value.trim().is_empty() {
        Source::File(PathBuf::from(value))
    } else {
        bail!("Enter a YouTube URL or choose an audio file")
    };
    Ok(source)
}
