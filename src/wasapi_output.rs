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

pub struct ExclusiveOutput {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ExclusiveOutput {
    pub fn open(
        name: String,
        transport: Arc<Transport>,
        bus: OutputBus,
        failed_frames: u32,
        report_error: impl Fn(String) + Send + 'static,
    ) -> Result<(Self, u32)> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready, status) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("Drumroom WASAPI".into())
            .spawn(move || {
                let mut started = false;
                let periods: &[i64] = if bus == OutputBus::Second || failed_frames >= 256 {
                    &[100_000]
                } else if failed_frames > 0 {
                    &[53_333, 100_000]
                } else {
                    &[0, 53_333, 100_000]
                };
                let mut result = Ok(());
                for &period in periods {
                    result = render_device(
                        &name,
                        transport.clone(),
                        bus,
                        &stopping,
                        &ready,
                        period,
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
    desired_period: i64,
    started: &mut bool,
) -> Result<()> {
    initialize_mta().ok()?;
    let collection = DeviceEnumerator::new()?.get_device_collection(Direction::Render)?;
    let device = collection.get_device_with_name(name)?;
    let format = WaveFormat::new(16, 16, SampleType::Int, 48_000, 2, None).to_waveformatex()?;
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

    let mut render = output_renderer(2, 48_000, transport, bus);
    output.write_to_device(bytemuck::cast_slice(&samples), None)?;
    client.start_stream()?;
    // A successful Start alone does not prove the driver delivers callbacks.
    for _ in 0..(4800 / frames.max(1)).max(12) {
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
