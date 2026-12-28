use crate::audio::{OutputBus, Transport, output_renderer};
use anyhow::{Context, Result, anyhow};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread::{self, JoinHandle},
};
use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat, initialize_mta};

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Format {
    pub rate: u32,
    pub frames: u32,
}

impl Default for Format {
    fn default() -> Self {
        Self {
            rate: 48000,
            frames: 0,
        }
    }
}

impl Format {
    pub const RATES: [u32; 3] = [44100, 48000, 96000];
    pub const BUFFERS: [u32; 8] = [0, 64, 96, 128, 192, 256, 512, 1024];

    pub fn load() -> Self {
        std::fs::read(crate::pipeline::root().join("audio-format.json"))
            .ok()
            .and_then(|data| serde_json::from_slice::<Self>(&data).ok())
            .filter(|f| Self::RATES.contains(&f.rate) && Self::BUFFERS.contains(&f.frames))
            .unwrap_or_default()
    }

    fn candidates(self, bus: OutputBus, failed: u32) -> Vec<u32> {
        if bus == OutputBus::Second {
            return vec![self.rate / 100];
        }
        let mut choices = vec![self.frames, 256, self.rate / 100];
        choices.retain(|&frames| frames >= self.frames && (failed == 0 || frames > failed));
        choices.dedup();
        choices
    }
}

pub struct ExclusiveOutput {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ExclusiveOutput {
    pub fn open(
        name: String,
        transport: Arc<Transport>,
        bus: OutputBus,
        requested: Format,
        failed_frames: u32,
        report_error: impl Fn(String) + Send + 'static,
    ) -> Result<(Self, u32)> {
        // Realtek accepts 160-frame exclusive opens here, then stalls after preroll.
        // Use the proven 256-frame target only in Auto, leaving manual choices intact.
        let requested = if bus == OutputBus::Main
            && requested.frames == 0
            && requested.rate == 48_000
            && name.contains("Realtek(R) Audio")
        {
            Format {
                frames: 256,
                ..requested
            }
        } else {
            requested
        };
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready, status) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("Drumroom WASAPI".into())
            .spawn(move || {
                let mut started = false;
                let mut result = Err(anyhow!("No larger exclusive buffer available"));
                for frames in requested.candidates(bus, failed_frames) {
                    result = render_device(
                        &name,
                        transport.clone(),
                        bus,
                        &stopping,
                        &ready,
                        Format {
                            frames,
                            ..requested
                        },
                        &mut started,
                    );
                    if started || result.is_ok() {
                        break;
                    }
                }
                if let Err(error) = result {
                    let error = format!("{error:#}");
                    if started {
                        report_error(error);
                    } else {
                        let _ = ready.send(Err(error));
                    }
                }
            })?;
        let stream = Self {
            stop,
            worker: Some(worker),
        };
        let frames = status
            .recv()
            .context("Audio thread stopped before opening")?
            .map_err(|error| anyhow!("{error}"))?;
        anyhow::ensure!(
            frames > failed_frames,
            "Driver could not increase its audio buffer"
        );
        Ok((stream, frames))
    }
}

impl Drop for ExclusiveOutput {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn render_device(
    name: &str,
    transport: Arc<Transport>,
    bus: OutputBus,
    stop: &AtomicBool,
    ready: &mpsc::SyncSender<Result<u32, String>>,
    requested: Format,
    started: &mut bool,
) -> Result<()> {
    initialize_mta().ok()?;
    let collection = DeviceEnumerator::new()?.get_device_collection(Direction::Render)?;
    let device = collection.get_device_with_name(name)?;
    let rate = requested.rate;
    let desired_period =
        (i64::from(requested.frames) * 10_000_000 + i64::from(rate) / 2) / i64::from(rate);
    let format =
        WaveFormat::new(16, 16, SampleType::Int, rate as usize, 2, None).to_waveformatex()?;
    let mut client = device.get_iaudioclient()?;
    let (_, minimum) = client.get_device_period()?;

    let period =
        client.calculate_aligned_period_near(minimum.max(desired_period), Some(128), &format)?;
    let mode = StreamMode::EventsExclusive { period_hns: period };
    client.initialize_client(&format, Direction::Render, mode, None)?;
    let frames = client.get_buffer_size()?;
    let event = client.set_get_eventhandle()?;
    let output = client.get_audiorenderclient()?;
    let mut samples = vec![0i16; frames as usize * 2];

    let mut render = output_renderer(2, rate, transport, bus);
    output.write_to_device(bytemuck::cast_slice(&samples), None)?;
    client.start_stream()?;
    // A successful Start alone does not prove the driver delivers callbacks.
    for _ in 0..(rate / 10 / frames.max(1)).max(12) {
        if let Err(error) = event.wait_for_event(350) {
            let _ = client.stop_stream();
            return Err(error).context("WASAPI startup timeout");
        }
        output.write_to_device(bytemuck::cast_slice(&samples), None)?;
    }
    *started = true;
    let _ = ready.send(Ok(frames));
    let mut callbacks = 0u64;
    let result = (|| -> Result<()> {
        while !stop.load(Relaxed) {
            event
                .wait_for_event(200)
                .with_context(|| format!("WASAPI callback timeout after {callbacks} buffers"))?;
            callbacks += 1;
            if stop.load(Relaxed) {
                break;
            }
            render(&mut samples);
            output.write_to_device(bytemuck::cast_slice(&samples), None)?;
        }
        Ok(())
    })();
    let _ = client.stop_stream();
    result
}
