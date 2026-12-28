//! Device callbacks. Keep UI, file access and driver negotiation off the render path.
use crate::{
    audio::{OutputBus, Transport, output_renderer},
    wasapi_output::Format,
};
use anyhow::{Context, Result, ensure};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Stats {
    pub callbacks: AtomicU64,
    pub gaps: AtomicU64,
    pub overruns: AtomicU64,
    pub overload: AtomicU64,
    pub latency: AtomicU32,
    #[cfg(test)]
    pub samples: Option<crossbeam_queue::ArrayQueue<(Instant, u64, f32)>>,
}

pub struct Asio {
    pub stats: Arc<Stats>,
    pub frames: u32,
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for Asio {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn drivers() -> Vec<String> {
    maolan_asio::drivers()
        .unwrap_or_default()
        .into_iter()
        .map(|d| d.name)
        .collect()
}

impl Asio {
    pub fn open(
        name: String,
        format: Format,
        transport: Arc<Transport>,
        errors: impl FnOnce(String) + Send + 'static,
        stats: Arc<Stats>,
    ) -> Result<Self> {
        let (ready, rx) = mpsc::channel();
        let (stop, shutdown) = mpsc::channel();
        let counters = stats.clone();
        let worker = thread::Builder::new()
            .name("ASIO owner".into())
            .spawn(move || {
                let result = run(&name, format, transport, &ready, shutdown, counters);
                if let Err(e) = result {
                    let message = format!("{e:#}");
                    if ready.send(Err(message.clone())).is_err() {
                        errors(message);
                    }
                }
            })?;
        let frame = rx
            .recv_timeout(Duration::from_secs(8))
            .context("ASIO driver startup timed out")?
            .map_err(anyhow::Error::msg)?;
        Ok(Self {
            stats,
            frames: frame,
            stop,
            worker: Some(worker),
        })
    }
}
fn run(
    name: &str,
    format: Format,
    t: Arc<Transport>,
    ready: &mpsc::Sender<Result<u32, String>>,
    shutdown: mpsc::Receiver<()>,
    stats: Arc<Stats>,
) -> Result<()> {
    use maolan_asio::{Driver, StreamConfig, stream::event as events};
    let info = maolan_asio::drivers()?
        .into_iter()
        .find(|d| d.name == name)
        .context("ASIO driver missing")?;
    let com = maolan_asio::com::initialize().map_err(|e| anyhow::anyhow!("ASIO COM: {e:?}"))?;
    let mut driver = Driver::open(&info, &com)?;
    ensure!(driver.channels()?.1 >= 2, "ASIO requires two outputs");
    let rate = format.rate;
    ensure!(
        driver.can_sample_rate(rate as f64),
        "Unsupported ASIO sample rate"
    );
    if driver.sample_rate()? != rate as f64 {
        driver.set_sample_rate(rate as f64)?;
    }
    ensure!(
        driver.sample_rate()? == rate as f64,
        "ASIO rate did not change"
    );
    let sizes = driver.buffer_sizes()?;
    ensure!(
        sizes.min > 0 && sizes.min <= sizes.max && sizes.max <= 1_048_576,
        "Invalid ASIO buffer range"
    );
    let config = StreamConfig {
        sample_rate: rate as f64,
        buffer_size: if format.frames == 0 {
            sizes.preferred.max(1) as usize
        } else {
            format.frames as usize
        },
        num_inputs: 0,
        num_outputs: 2,
    };
    let mut block = vec![0f32; sizes.max as usize * 2];
    let mut render = output_renderer::<f32>(2, rate, t.clone(), OutputBus::Main);
    let meter = stats.clone();
    let mut previous: Option<Instant> = None;
    let mut stream = driver.stream(&config, move |mut ctx| {
        let now = Instant::now();
        let n = ctx.frames();
        let budget = 1_000_000_000u64 * n as u64 / rate as u64;
        if let Some(last) = previous.replace(now)
            && (now - last).as_nanos() as u64 >= budget * 2
        {
            meter.gaps.fetch_add(1, Relaxed);
        }
        if n * 2 > block.len() {
            for ch in 0..2 {
                ctx.output(ch).fill(0.);
            }
            return;
        }
        render(&mut block[..n * 2]);
        #[cfg(test)]
        if let Some(samples) = &meter.samples {
            let peak = block[..n * 2].iter().fold(0f32, |a, x| a.max(x.abs()));
            // Benchmark the complete mix but silence the physical output.
            block[..n * 2].fill(0.);
            let _ = samples.push((now, now.elapsed().as_nanos() as u64, peak));
        }
        for ch in 0..2 {
            for (dst, pair) in ctx.output(ch).iter_mut().zip(block.as_chunks::<2>().0) {
                *dst = pair[ch];
            }
        }
        if now.elapsed().as_nanos() as u64 > budget {
            meter.overruns.fetch_add(1, Relaxed);
        }
        meter.callbacks.fetch_add(1, Relaxed);
    })?;
    let start = stats.callbacks.load(Relaxed);
    stream.start()?;
    let mut before = start;
    let mut last = Instant::now();
    let mut running = false;
    loop {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        // SAFETY: pump only messages dequeued by this COM owner.
        unsafe {
            let mut msg = MSG::default();
            for _ in 0..32 {
                if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let events = stream.take_events();
        if events & (events::OVERLOAD | events::RESYNC_REQUESTED) != 0 {
            stats.overload.fetch_add(1, Relaxed);
        }
        // ASIO4ALL can signal a reset during initial rate negotiation.
        // Recheck the running rate and only accept steady callbacks.
        ensure!(
            (name == "ASIO4ALL v2"
                && !running
                && events & (events::SAMPLE_RATE_CHANGED | events::BUFFER_SIZE_CHANGED) == 0
                && stream.current_sample_rate() == rate as f64)
                || events
                    & (events::RESET_REQUESTED
                        | events::SAMPLE_RATE_CHANGED
                        | events::BUFFER_SIZE_CHANGED)
                    == 0,
            "ASIO device changed. Reopen the output."
        );
        if running && events & events::LATENCIES_CHANGED != 0 {
            stats.latency.store(
                stream.latencies().map_or(0, |(_, out)| out.max(0) as u32),
                Relaxed,
            );
        }
        let count = stats.callbacks.load(Relaxed);
        if count != before {
            before = count;
            last = Instant::now();
        }
        if !running && count.wrapping_sub(start) >= 16 {
            ensure!(
                stream.current_sample_rate() == rate as f64,
                "Unexpected ASIO sample rate"
            );
            if let Ok((_, out)) = stream.latencies() {
                stats.latency.store(out.max(0) as u32, Relaxed);
            }
            running = true;
            if ready.send(Ok(stream.buffer_size as u32)).is_err() {
                break;
            }
        }
        ensure!(
            last.elapsed() < Duration::from_secs(2),
            "ASIO callbacks stalled"
        );
        if !matches!(
            shutdown.recv_timeout(Duration::from_millis(15)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            break;
        }
    }
    stream.stop()?;
    Ok(())
}
