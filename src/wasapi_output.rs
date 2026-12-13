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
        report_error: impl Fn(String) + Send + 'static,
    ) -> Result<(Self, u32)> {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let (ready, status) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("Drumroom WASAPI".into())
            .spawn(move || {
                let result = render_device(&name, transport, bus, &stopping, &ready);
                if let Err(error) = result {
                    let error = format!("{error:#}");
                    if ready.try_send(Err(error.clone())).is_err() {
                        report_error(error);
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
) -> Result<()> {
    initialize_mta().ok()?;
    let collection = DeviceEnumerator::new()?.get_device_collection(Direction::Render)?;
    let device = collection.get_device_with_name(name)?;
    let format = WaveFormat::new(16, 16, SampleType::Int, 48_000, 2, None).to_waveformatex()?;
    let mut client = device.get_iaudioclient()?;
    let (_, minimum) = client.get_device_period()?;
    let desired_period = if bus == OutputBus::Main {
        53_333
    } else {
        100_000
    };
    let period =
        client.calculate_aligned_period_near(minimum.max(desired_period), Some(128), &format)?;
    let mode = StreamMode::EventsExclusive { period_hns: period };
    if client
        .initialize_client(&format, Direction::Render, mode, None)
        .is_err()
    {
        client = device.get_iaudioclient()?;
        client.initialize_client(
            &format,
            Direction::Render,
            StreamMode::EventsExclusive {
                period_hns: desired_period.max(100_000),
            },
            None,
        )?;
    }
    let frames = client.get_buffer_size()?;
    let event = client.set_get_eventhandle()?;
    let output = client.get_audiorenderclient()?;
    let mut samples = vec![0i16; frames as usize * 2];
    let mut bytes = vec![0; samples.len() * 2];
    let mut render = output_renderer(2, 48_000, transport, bus);
    output.write_to_device(&bytes, None)?;
    client.start_stream()?;
    let _ = ready.send(Ok(frames));
    let result = (|| -> Result<()> {
        while !stop.load(Relaxed) {
            event.wait_for_event(200)?;
            if stop.load(Relaxed) {
                break;
            }
            render(&mut samples);
            for (&sample, bytes) in samples.iter().zip(bytes.chunks_exact_mut(2)) {
                bytes.copy_from_slice(&sample.to_le_bytes());
            }
            output.write_to_device(&bytes, None)?;
        }
        Ok(())
    })();
    let _ = client.stop_stream();
    result
}
