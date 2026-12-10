use crate::{audio::PlaybackProgress, project::SessionInfo};
use anyhow::Result;
use eframe::egui::Context;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc,
    thread::{self, JoinHandle},
};

const RECENT_LIMIT: usize = 12;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub recent: Vec<SessionInfo>,
    pub songs: Vec<SessionInfo>,
    pub setlist: Vec<SessionInfo>,
    progress: BTreeMap<PathBuf, Progress>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Progress {
    revision: String,
    value: PlaybackProgress,
}

impl Library {
    pub fn remember(&mut self, session: &SessionInfo) {
        self.recent.retain(|item| item.path != session.path);
        self.recent.insert(0, session.clone());
        self.recent.truncate(RECENT_LIMIT);
        if let Some(item) = self
            .setlist
            .iter_mut()
            .find(|item| item.path == session.path)
        {
            *item = session.clone();
        }
    }

    pub fn progress(&self, session: &SessionInfo) -> Option<PlaybackProgress> {
        self.progress
            .get(&session.path)
            .filter(|entry| entry.revision == session.revision)
            .map(|entry| entry.value)
    }

    pub fn record(&mut self, session: &SessionInfo, value: PlaybackProgress) -> bool {
        if self.progress(session) == Some(value) {
            return false;
        }
        self.progress.insert(
            session.path.clone(),
            Progress {
                revision: session.revision.clone(),
                value,
            },
        );
        true
    }

    pub fn add(&mut self, session: SessionInfo) {
        if let Some(item) = self
            .setlist
            .iter_mut()
            .find(|item| item.path == session.path)
        {
            *item = session;
        } else {
            self.setlist.push(session);
        }
    }

    pub fn next(&self, current: Option<&SessionInfo>) -> Option<&SessionInfo> {
        let index = current.and_then(|current| {
            self.setlist
                .iter()
                .position(|item| item.path == current.path)
        });
        self.setlist.get(index.map_or(0, |index| index + 1))
    }
}

pub struct Store {
    pub data: Library,
    pub errors: mpsc::Receiver<String>,
    sender: Option<mpsc::Sender<Library>>,
    writer: Option<JoinHandle<()>>,
}

impl Store {
    pub fn open(path: PathBuf, ctx: Context) -> Self {
        let (sender, receiver) = mpsc::channel();
        let (error_tx, errors) = mpsc::channel();
        let data = match fs::read(&path)
            .map_err(anyhow::Error::from)
            .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?))
        {
            Ok(data) => data,
            Err(error) => {
                if !error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                {
                    let _ = error_tx.send(format!("Read session library: {error}"));
                }
                Library::default()
            }
        };
        let writer = thread::spawn(move || {
            while let Ok(mut data) = receiver.recv() {
                while let Ok(latest) = receiver.try_recv() {
                    data = latest;
                }
                if let Err(error) = write(&path, &data) {
                    let _ = error_tx.send(format!("Save session library: {error}"));
                    ctx.request_repaint();
                }
            }
        });
        Self {
            data,
            errors,
            sender: Some(sender),
            writer: Some(writer),
        }
    }

    pub fn persist(&self) {
        if let Some(sender) = &self.sender {
            let _ = sender.send(self.data.clone());
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

fn write(path: &Path, data: &Library) -> Result<()> {
    let folder = path.parent().expect("library path has a parent");
    fs::create_dir_all(folder)?;
    let mut staged = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(&mut staged, data)?;
    staged.flush()?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}
