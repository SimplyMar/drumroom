use super::*;
use audio::{OutputBus, Transport, output_renderer};
use instrument::{DrumKit, LiveDrums};
use std::sync::{Arc, atomic::Ordering::Relaxed};

#[test]
fn midi_velocity_and_first_block_at_common_rates() {
    for rate in [44100, 48000, 96000] {
        for note in [
            35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 53, 55, 57, 59,
        ] {
            let peak = |velocity| {
                let live = LiveDrums::new();
                let mut out = [[0.; 2]; 64];
                live.push_midi(&[0x99, note, velocity]);
                live.render(&mut out, rate, false);
                assert_eq!(live.input_hits.load(Relaxed), u32::from(velocity != 0));
                out.iter().flatten().fold(0f32, |p, x| p.max(x.abs()))
            };
            assert_eq!(peak(0), 0.);
            assert!(peak(40) > 0.001 && peak(127) > peak(40) * 3.);
        }
    }
}

#[test]
fn overflow_mute_solo_and_stereo_sends() {
    let live = LiveDrums::new();
    let mut block = [[0.; 2]; 128];
    for _ in 0..1024 {
        live.push_midi(&[0x99, 36, 80]);
    }
    live.muted.store(true, Relaxed);
    live.render(&mut block, 48000, false);
    assert_eq!(block, [[0.; 2]; 128]);
    live.muted.store(false, Relaxed);
    live.render(&mut block, 48000, true);
    assert_eq!(block, [[0.; 2]; 128]);
    live.second_active.store(true, Relaxed);
    live.route[0].store(false, Relaxed);
    live.render(&mut block, 48000, false);
    assert_eq!(block, [[0.; 2]; 128]);
    assert!(live.second_frame().unwrap()[0].abs() > 0.001);
    live.clear_second();
    assert_eq!(live.second_frames_available(), 0);
}

#[test]
fn render_mixed_rates_loop_seek_and_variable_blocks() {
    let t = Arc::new(Transport::new());
    t.install(Arc::new(demo::session()));
    t.loop_a.store(24000, Relaxed);
    t.loop_b.store(48000, Relaxed);
    t.looping.store(true, Relaxed);
    t.seek_to(47999);
    t.playing.store(true, Relaxed);
    t.live.main_rate.store(48000, Relaxed);
    t.live.second_active.store(true, Relaxed);
    let mut main = output_renderer::<f32>(2, 48000, t.clone(), OutputBus::Main);
    let mut second = output_renderer::<f32>(2, 44100, t.clone(), OutputBus::Second);
    let mut data = [0.; 2048];
    let mut total = 0;
    for i in 0..3000 {
        let frames = [64, 96, 128, 256, 480, 512, 1024][i % 7];
        if i % 9 == 0 {
            t.live.push_midi(&[0x99, 38, 100]);
        }
        main(&mut data[..frames * 2]);
        total += frames;
        assert_eq!(
            t.cursor.load(Relaxed),
            24000 + ((23999 + total) % 24000) as u64
        );
        assert!(data.iter().all(|v| v.is_finite() && v.abs() <= 1.));
        second(&mut data[..(frames * 441 / 480) * 2]);
        assert!(data.iter().all(|v| v.is_finite() && v.abs() <= 1.));
    }
    t.stop();
    main(&mut data);
    assert_eq!(t.cursor.load(Relaxed), 0);
}

#[test]
#[ignore = "requires SSD5 and a saved kit"]
fn local_ssd() {
    exercise_plugin("SSDSampler5");
}

#[test]
#[ignore = "requires EZdrummer 3 and its sound library"]
fn local_ezdrummer() {
    exercise_plugin("EZdrummer 3");
}

fn exercise_plugin(name: &str) {
    let root = tempfile::tempdir().unwrap();
    if name == "SSDSampler5" {
        std::fs::copy(
            pipeline::root().join("ssd-kit.vststate"),
            root.path().join("ssd-kit.vststate"),
        )
        .unwrap();
    }
    let path = instrument::find_plugin(name).unwrap();
    let live = LiveDrums::new();
    live.main_rate.store(48000, Relaxed);
    let mut kit = DrumKit::open(&live, &path, root.path()).unwrap();
    if std::env::var_os("DRUMROOM_EDITOR_TEST").is_some() {
        kit.open_editor().unwrap();
        for _ in 0..750 {
            pump();
            kit.service_editor().unwrap();
            live.render(&mut [[0.; 2]; 256], 48000, false);
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
    }
    for _ in 0..500 {
        pump();
        live.render(&mut [[0.; 2]; 256], 48000, false);
        std::thread::sleep(std::time::Duration::from_millis(6));
    }
    for rate in [48000, 44100, 96000, 48000] {
        kit.set_rate(&live, rate).unwrap();
        for _ in 0..240 {
            pump();
            live.render(&mut [[0.; 2]; 256], rate, false);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        for note in [36, 38, 42] {
            let mut peak = 0f32;
            for i in 0..400 {
                pump();
                if i % 100 == 0 {
                    live.push_midi(&[0x99, note, 100]);
                }
                if i % 100 == 30 {
                    live.push_midi(&[0x89, note, 0]);
                }
                let mut block = [[0.; 2]; 128];
                live.render(&mut block, rate, false);
                for &v in block.iter().flatten() {
                    assert!(v.is_finite());
                    peak = peak.max(v.abs());
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            println!("{rate} note {note} peak {peak}");
            assert!(peak > 0.0001 && !live.render_failed.load(Relaxed));
        }
    }
    kit.save().unwrap();
    kit.close(&live);
    drop(kit);
    let mut restored = DrumKit::open(&live, &path, root.path()).unwrap();
    for _ in 0..500 {
        pump();
        live.render(&mut [[0.; 2]; 256], 48000, false);
        std::thread::sleep(std::time::Duration::from_millis(6));
    }
    live.push_midi(&[0x99, 36, 100]);
    live.peak.store(0, Relaxed);
    let mut peak = 0.0_f32;
    for _ in 0..120 {
        live.render(&mut [[0.; 2]; 256], 48000, false);
        peak = peak.max(f32::from_bits(live.peak.load(Relaxed)));
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    println!("Restored {name} peak {peak}");
    assert!(peak > 0.0001);
    restored.close(&live);
}

#[cfg(windows)]
#[test]
#[ignore = "temporarily opens Windows audio devices for silent output"]
fn local_wasapi() {
    let t = Arc::new(Transport::new());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut streams = Vec::new();
    for device in audio::output_devices()
        .unwrap()
        .into_iter()
        .filter(|d| d.name.contains("Realtek"))
        .take(2)
    {
        let bus = if streams.is_empty() {
            OutputBus::Main
        } else {
            OutputBus::Second
        };
        let errors = tx.clone();
        let (stream, frames) = wasapi_output::ExclusiveOutput::open(
            device.name.clone(),
            t.clone(),
            bus,
            Default::default(),
            0,
            move |e| {
                let _ = errors.send(e);
            },
        )
        .unwrap();
        println!("{}: {frames} frames", device.name);
        streams.push(stream);
    }
    assert!(!streams.is_empty());
    std::thread::sleep(std::time::Duration::from_secs(4));
    drop(streams);
    if let Ok(error) = rx.try_recv() {
        panic!("{error}");
    }
}

fn pump() {
    #[cfg(windows)]
    // SAFETY: dispatch only messages dequeued on this isolated test thread.
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::*;
        let mut msg = MSG::default();
        for _ in 0..64 {
            if PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) == 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

#[test]
fn pads_track_note_off_even_if_mapping_changes() {
    let live = LiveDrums::new();
    let mut held = [[None; 128]; 16];
    live.mapping.store(Arc::new(instrument::tdx18()));
    assert_eq!(instrument::map_note(&live, &mut held, 0x99, 22, 110), 42);
    live.mapping.store(Arc::new(instrument::identity()));
    assert_eq!(instrument::map_note(&live, &mut held, 0x91, 22, 99), 22);
    assert_eq!(instrument::map_note(&live, &mut held, 0xa9, 22, 21), 42);
    assert_eq!(instrument::map_note(&live, &mut held, 0x99, 22, 0), 42);
    assert_eq!(instrument::map_note(&live, &mut held, 0x81, 22, 0), 22);
    assert_eq!(live.pad_hits.load(Relaxed), 2);
    assert_eq!(live.last_pad.load(Relaxed), 22);
}

#[test]
#[ignore = "uses installed VST3 kits, renders to memory only"]
fn local_articulations() {
    for name in ["SSDSampler5", "EZdrummer 3"] {
        let root = tempfile::tempdir().unwrap();
        if name == "SSDSampler5" {
            std::fs::copy(
                pipeline::root().join("ssd-kit.vststate"),
                root.path().join("ssd-kit.vststate"),
            )
            .unwrap();
        }
        let live = LiveDrums::new();
        live.main_rate.store(48000, Relaxed);
        let mut kit =
            DrumKit::open(&live, &instrument::find_plugin(name).unwrap(), root.path()).unwrap();
        let mut block = [[0.; 2]; 256];
        for _ in 0..600 {
            pump();
            live.render(&mut block, 48000, false);
            std::thread::sleep(std::time::Duration::from_millis(6));
        }
        let mut router = instrument::PadRouter::default();
        let mut map = instrument::tdx18();
        map[70] = instrument::CHOKE_LEFT;
        map[71] = instrument::CHOKE_RIDE;
        live.mapping.store(Arc::new(map));
        for note in [38, 40, 37, 49, 51] {
            let mut levels = Vec::new();
            for mode in 0..if note >= 49 { 4 } else { 1 } {
                router.receive(&live, &[0x99, note, 110]);
                let mut early = 0.0;
                let mut tail = 0.0;
                for i in 0..550 {
                    if i == 12 {
                        router.receive(&live, &[0x89, note, 0]);
                    }
                    if mode == 1 && i == 40 {
                        router.receive(&live, &[0xa9, note, 127]);
                    }
                    if mode == 1 && i == 100 {
                        router.receive(&live, &[0xa9, note, 0]);
                    }
                    if mode == 2 && i == 40 {
                        router.receive(&live, &[0xd9, 127]);
                    }
                    if mode == 2 && i == 100 {
                        router.receive(&live, &[0xd9, 0]);
                    }
                    let squeeze = if note == 49 { 70 } else { 71 };
                    if mode == 3 && i == 40 {
                        router.receive(&live, &[0x99, squeeze, 100]);
                    }
                    if mode == 3 && i == 100 {
                        router.receive(&live, &[0x89, squeeze, 64]);
                    }
                    live.render(&mut block, 48000, false);
                    let energy = block.iter().flatten().map(|v| v * v).sum::<f32>();
                    if i < 32 {
                        early += energy;
                    }
                    if (90..180).contains(&i) {
                        tail += energy;
                    }
                    if i % 8 == 0 {
                        pump();
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                }
                levels.push((early, tail));
            }
            println!("{name} note {note} attack/tail energy {levels:?}");
            assert!(levels.iter().all(|(attack, _)| *attack > 0.001));
            for &(attack, tail) in &levels[1..] {
                assert!(
                    tail / attack < 0.3 * levels[0].1 / levels[0].0,
                    "No distinct choke on {name} {note}"
                );
            }
        }
        kit.close(&live);
    }
}

#[test]
fn builtin_choke_is_selective_and_snare_zones_differ() {
    let render = |note: u8, choke: u8| {
        let live = LiveDrums::new();
        live.mapping.store(Arc::new(instrument::tdx18()));
        let mut router = instrument::PadRouter::default();
        let mut frames = [[0.; 2]; 256];
        router.receive(&live, &[0x99, note, 100]);
        live.render(&mut frames, 48000, false);
        router.receive(&live, &[0x89, note, 64]);
        if choke != 0 {
            router.receive(&live, &[0xa9, choke, 127]);
        }
        for _ in 0..6 {
            live.render(&mut frames, 48000, false);
        }
        frames
    };
    for (note, other) in [(49, 51), (51, 49), (57, 49)] {
        let baseline = render(note, 0);
        assert!(baseline.iter().flatten().any(|v| v.abs() > 0.01));
        assert_eq!(baseline, render(note, other));
        if note != 57 {
            assert_eq!(render(note, note), [[0.; 2]; 256]);
        }
    }
    for (a, b) in [(38, 40), (37, 40), (37, 38)] {
        assert_ne!(render(a, 0), render(b, 0));
    }
}

#[test]
fn legacy_pad_migration_preserves_custom_notes() {
    let mut map = instrument::tdx18();
    map[40] = 38;
    let load = |m: &[u8]| instrument::load_map(&serde_json::to_vec(m).unwrap());
    assert_eq!(load(&map).unwrap()[40], 40);
    let current = serde_json::json!({"targets":map.as_slice()});
    assert_eq!(
        instrument::load_map(&serde_json::to_vec(&current).unwrap()),
        Some(map)
    );
    map[62] = instrument::CHOKE_LEFT;
    assert_eq!(load(&map), Some(map));
    map[63] = 130;
    assert!(load(&map).is_none());
}

#[cfg(windows)]
#[test]
#[ignore = "opens local ASIO4ALL and SSDSampler5 with silent output"]
fn asio_vst() {
    use crate::asio_output::{Asio, Stats};
    use std::time::{Duration, Instant};
    let frames = std::env::var("ASIO_FRAMES")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(64u32);
    let seconds = std::env::var("ASIO_SECONDS")
        .ok()
        .and_then(|x| x.parse().ok())
        .unwrap_or(60u64);
    assert!((1..=180).contains(&seconds) && (64..=1024).contains(&frames));
    let format = wasapi_output::Format {
        rate: 48000,
        frames,
    };
    let t = Arc::new(Transport::new());
    t.live.main_rate.store(format.rate, Relaxed);
    let tmp = tempfile::tempdir().unwrap();
    let path = instrument::find_plugin("SSDSampler5").unwrap();
    let root = pipeline::root();
    std::fs::create_dir(tmp.path().join("kits")).unwrap();
    if let Ok(files) = std::fs::read_dir(root.join("kits")) {
        for entry in files.flatten() {
            if entry.path().extension().is_some_and(|x| x == "vststate") {
                std::fs::copy(
                    entry.path(),
                    tmp.path().join("kits").join(entry.file_name()),
                )
                .unwrap();
            }
        }
    }
    if root.join("ssd-kit.vststate").is_file() {
        std::fs::copy(
            root.join("ssd-kit.vststate"),
            tmp.path().join("ssd-kit.vststate"),
        )
        .unwrap();
    }
    let mut kit = DrumKit::open(&t.live, &path, tmp.path()).unwrap();
    eprintln!(
        "VST={} latency_samples={}",
        path.display(),
        kit.latency_samples()
    );
    let stats = Arc::new(Stats {
        samples: Some(crossbeam_queue::ArrayQueue::new(150000)),
        ..Default::default()
    });
    let (tx, rx) = std::sync::mpsc::channel();
    let stream = Asio::open(
        "ASIO4ALL v2".into(),
        format,
        t.clone(),
        move |e| {
            let _ = tx.send(e);
        },
        stats.clone(),
    )
    .unwrap();
    assert_eq!(stream.frames, frames);
    eprintln!(
        "48kHz frames={} output_samples={}",
        frames,
        stats.latency.load(Relaxed)
    );
    let q = stats.samples.as_ref().unwrap();
    let warm = Instant::now();
    while warm.elapsed().as_secs() < 6 {
        pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    while q.pop().is_some() {}
    let base = stats.overload.load(Relaxed);
    let start = Instant::now();
    let mut tick = 0;
    let mut last = vec![];
    while start.elapsed().as_secs() < seconds {
        pump();
        if let Ok(err) = rx.try_recv() {
            panic!("{err}")
        }
        if start.elapsed().as_millis() >= tick * 100 {
            for note in last.drain(..) {
                t.live.push_midi(&[0x89, note, 0]);
            }
            let mut hit = |n| {
                t.live.push_midi(&[0x99, n, 105]);
                last.push(n);
            };
            hit(if tick % 16 == 0 { 49 } else { 42 });
            if tick % 4 == 0 || tick % 8 == 3 {
                hit(36);
            }
            if tick % 4 == 2 {
                hit(38);
            }
            if tick % 32 >= 28 {
                hit([48, 45, 43, 38][tick as usize % 4]);
            }
            tick += 1;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    drop(stream);
    let data: Vec<_> = std::iter::from_fn(|| q.pop()).collect();
    let mut gaps: Vec<_> = data
        .windows(2)
        .map(|w| (w[1].0 - w[0].0).as_nanos() as u64)
        .collect();
    let mut costs: Vec<_> = data.iter().map(|x| x.1).collect();
    let budget = frames as u64 * 1_000_000_000 / 48000;
    let active = data.iter().filter(|x| x.2 > 0.00001).count();
    eprintln!(
        "seconds={seconds} callbacks={} hits={} active={} peak={} overload/resync={} failed={}",
        data.len(),
        t.live.input_hits.load(Relaxed),
        active,
        data.iter().map(|x| x.2).fold(0f32, f32::max),
        stats.overload.load(Relaxed) - base,
        t.live.render_failed.load(Relaxed)
    );
    for (label, v) in [("interval", &mut gaps), ("render", &mut costs)] {
        v.sort_unstable();
        eprintln!(
            "{label} us p99={} p999={} max={} >budget={} >=2x={}",
            v[v.len() * 99 / 100] / 1000,
            v[v.len() * 999 / 1000] / 1000,
            v.last().unwrap() / 1000,
            v.iter().filter(|x| **x > budget).count(),
            v.iter().filter(|x| **x >= 2 * budget).count()
        );
    }
    assert!(!t.live.render_failed.load(Relaxed));
    assert!(active > data.len() / 2, "VST silent");
    assert!(
        data.len()
            .abs_diff((seconds * 48000 / frames as u64) as usize)
            < 10,
        "Unexpected callback count"
    );
    assert_eq!(
        stats.overload.load(Relaxed),
        base,
        "Driver reported an overload or resync"
    );
    assert!(costs.last().unwrap() <= &budget, "Render deadline missed");
    assert!(*gaps.last().unwrap() < budget * 2, "Long callback gap");
    kit.close(&t.live);
}
