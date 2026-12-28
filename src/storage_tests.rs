use crate::{
    audio::{self, OutputBus, Transport},
    codec, demo, project, storage,
};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    sync::{Arc, atomic::Ordering::Relaxed},
    time::{Duration, Instant},
};
fn wait(s: &crate::session::Session, pos: usize) {
    let stream = s.stream.as_ref().unwrap();
    let start = Instant::now();
    while !stream.ready(pos, pos + 1024, None, true) {
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "{:?}",
            stream.error
        );
        std::thread::sleep(Duration::from_millis(4));
    }
}
#[test]
fn stream_matches_original_through_boundary_seek_and_loop() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path().join("test.iem");
    let original = Arc::new(demo::session());
    project::save(&p, &original, Transport::new().progress(), &[]).unwrap();
    let opened = Arc::new(project::load(&p).unwrap().0);
    assert!(opened.tracks.iter().all(|t| t.is_empty()));
    assert_eq!(opened.waves, original.waves);
    let t = Arc::new(Transport::new());
    let base = Arc::new(Transport::new());
    for (a, s) in [(&t, opened.clone()), (&base, original.clone())] {
        a.install(s);
        a.playing.store(true, Relaxed);
    }
    for rate in [44100, 48000, 96000] {
        let mut a = audio::output_renderer::<f32>(2, rate, t.clone(), OutputBus::Main);
        let mut b = audio::output_renderer::<f32>(2, rate, base.clone(), OutputBus::Main);
        for pos in [
            0,
            codec::BLOCK - 92,
            codec::BLOCK * 13 + 65,
            1400,
            codec::BLOCK * 7 - 67,
        ] {
            let looping = pos == codec::BLOCK * 7 - 67;
            for s in [&t, &base] {
                s.seek_to(pos as u64);
                s.loop_a.store(593, Relaxed);
                s.loop_b.store((codec::BLOCK * 7) as u64, Relaxed);
                s.looping.store(looping, Relaxed);
            }
            wait(&opened, pos);
            if looping {
                let stream = opened.stream.as_ref().unwrap();
                let until = Instant::now() + Duration::from_secs(3);
                stream.ready(pos, pos + 1024, Some(593), true);
                while !stream.ready(593, 1700, None, false) {
                    assert!(Instant::now() < until);
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let mut left = [0.; 1024];
            let mut right = [0.; 1024];
            a(&mut left);
            b(&mut right);
            assert_eq!(left, right, "Rate {rate}, frame {pos}");
        }
    }
}
#[test]
fn v1_repack_preserves_revision_and_rejects_corruption() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("legacy.iem");
    let mut s = demo::session();
    s.frames = 100_000;
    s.beats.truncate(3);
    s.markers.clear();
    for t in &mut s.tracks {
        *t = t[..s.frames].into();
    }
    let mut music = s.tracks[0].to_vec();
    music[1][1] = -0.0;
    music[2][0] = f32::from_bits(1);
    s.tracks[0] = music.into();
    project::save(&path, &s, Transport::new().progress(), &[]).unwrap();
    let (_, meta) = codec::header(&mut File::open(&path).unwrap()).unwrap();
    {
        let mut file = File::create(&path).unwrap();
        file.write_all(codec::V1).unwrap();
        file.write_all(&(meta.len() as u32).to_le_bytes()).unwrap();
        file.write_all(&meta).unwrap();
        for track in &s.tracks {
            file.write_all(bytemuck::cast_slice(track)).unwrap();
        }
    }
    let legacy = project::inspect(&path).unwrap();
    assert!(project::load(&path).unwrap().0.stream.is_none());
    storage::optimize(vec![path.clone()], &|_| {}).unwrap();
    let (new, _, info, _) = project::load(&path).unwrap();
    assert_eq!(legacy.revision, info.revision);
    let tracks = new.full_audio().unwrap();
    for (a, b) in s.tracks.iter().zip(&tracks) {
        assert_eq!(
            bytemuck::cast_slice::<_, u8>(a),
            bytemuck::cast_slice::<_, u8>(b)
        );
    }
    let mut file = File::options().read(true).write(true).open(&path).unwrap();
    let mut b = [0];
    file.seek(SeekFrom::Start(17 + meta.len() as u64)).unwrap();
    file.read_exact(&mut b).unwrap();
    file.seek(SeekFrom::Current(-1)).unwrap();
    file.write_all(&[b[0] ^ 1]).unwrap();
    drop(file);
    assert!(project::load(&path).is_err());
}
#[test]
#[ignore = "uses local FFmpeg"]
fn optional_modes_decode_with_exact_click_and_cues() {
    let tmp = tempfile::tempdir().unwrap();
    for rate in [44100, 48000] {
        let mut s = demo::session();
        s.rate = rate;
        s.frames = 100001;
        s.beats.truncate(3);
        s.markers.clear();
        for t in &mut s.tracks {
            *t = t[..s.frames].into();
        }
        for mode in [1, 2] {
            let path = tmp.path().join(format!("{rate}-{mode}.iem"));
            project::save_mode(&path, &s, Transport::new().progress(), &[], mode).unwrap();
            let read = project::load(&path).unwrap().0;
            assert_eq!(read.frames, s.frames);
            assert_eq!(read.tracks[2..4], s.tracks[2..4]);
            for n in [1, 4, 5, 6] {
                let rms = (read.tracks[n]
                    .iter()
                    .flatten()
                    .zip(s.tracks[n].iter().flatten())
                    .map(|(a, b)| (a - b).powi(2))
                    .sum::<f32>()
                    / (2 * s.frames) as f32)
                    .sqrt();
                assert!(
                    rms < if mode == 1 { 0.000001 } else { 0.05 },
                    "{mode} {n}: {rms}"
                );
            }
            println!(
                "rate {rate} mode {mode} bytes {}",
                fs::metadata(&path).unwrap().len()
            );
        }
    }
}
#[test]
#[ignore = "requires DRUMROOM_CHECK pointing to staged sessions"]
fn staged_library() {
    let root = std::path::PathBuf::from(std::env::var_os("DRUMROOM_CHECK").unwrap());
    let mut count = 0;
    for path in fs::read_dir(root)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|v| v == "iem"))
    {
        let (s, _, _, _) = project::load(&path).unwrap();
        let pos = s.frames / 2;
        wait(&s, pos);
        for i in 0..7 {
            assert!(
                s.stream
                    .as_ref()
                    .unwrap()
                    .pair(i, pos)
                    .0
                    .into_iter()
                    .all(f32::is_finite)
            );
        }
        count += 1;
    }
    println!("Opened and sought {count} staged files");
    assert!(count > 0);
}

#[test]
fn cache_cleanup_and_dedup_only_touch_owned_artifacts() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path();
    let name = "song-fixture";
    let path = base.join("songs").join(name);
    fs::create_dir_all(&path).unwrap();
    let session = demo::session();
    project::save(
        &path.join("session.iem"),
        &session,
        Transport::new().progress(),
        &[],
    )
    .unwrap();
    let imports = base.join("imports");
    fs::create_dir_all(&imports).unwrap();
    fs::write(imports.join("key.json"), serde_json::to_vec(name).unwrap()).unwrap();
    assert!(storage::cached(base, "key.json").is_some());
    fs::write(imports.join("key.json"), b"\"song-../other\"").unwrap();
    assert!(storage::cached(base, "key.json").is_none());
    let folder = base.join("analysis-v2/key");
    let stems = folder.join("stems/htdemucs/song");
    fs::create_dir_all(&stems).unwrap();
    for filename in [
        "vocals.wav",
        "other.wav",
        "drums.wav",
        "bass.wav",
        "unrelated.wav",
    ] {
        fs::write(stems.join(filename), b"data").unwrap();
    }
    fs::write(folder.join("analysis.json"), b"{}").unwrap();
    storage::clean_analysis(&folder, "htdemucs");
    assert!(!stems.join("bass.wav").exists() && !folder.join("analysis.json").exists());
    assert!(stems.join("unrelated.wav").exists());
}
