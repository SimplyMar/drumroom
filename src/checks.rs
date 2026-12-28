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
    let live = LiveDrums::new();
    live.main_rate.store(48000, Relaxed);
    let mut kit = DrumKit::open_ssd(&live).unwrap();
    for rate in [48000, 44100, 48000] {
        kit.set_rate(&live, rate).unwrap();
        for note in [36, 38, 42] {
            let mut peak = 0f32;
            for i in 0..400 {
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
    kit.close(&live);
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
