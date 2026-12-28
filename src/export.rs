use crate::{
    pipeline::Reporter,
    session::{self, COLORS, FILES, Marker, NAMES, Session, TRACKS},
};
use anyhow::{Context, Result};
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

pub fn export(
    session: &Session,
    markers: &[Marker],
    parent: &Path,
    report: &Reporter,
) -> Result<PathBuf> {
    let tracks = session.full_audio()?;
    const EXPORT_ORDER: [usize; TRACKS] = [0, 1, 4, 5, 6, 2, 3];
    fs::create_dir_all(parent)?;
    let stem = safe_name(&session.title);
    let stage = tempfile::tempdir_in(parent)?;
    for (index, &track) in EXPORT_ORDER.iter().enumerate() {
        report(crate::pipeline::Progress {
            stage: "Reaper Export",
            line: format!("Writing {}.wav", FILES[track]),
            fraction: Some(index as f32 / TRACKS as f32),
        });
        session::write_wav(
            &stage.path().join(format!("{}.wav", FILES[track])),
            &tracks[track],
            session.rate,
            session.bits,
        )?;
    }
    let mut rpp = String::from("<REAPER_PROJECT 0.1 \"7.0/win64\" 0\n");
    writeln!(
        rpp,
        "  SAMPLERATE {} 1 0\n  TIMELOCKMODE 1\n  TEMPOENVLOCKMODE 1\n  TEMPO {:.9} 4 4 0",
        session.rate,
        session.bpm_at(0.0)
    )?;
    let mut sections: Vec<&Marker> = markers.iter().filter(|m| !m.drum_event).collect();
    sections.sort_by(|a, b| a.time.total_cmp(&b.time));
    for (index, marker) in sections.iter().enumerate() {
        let end = sections
            .get(index + 1)
            .map_or(session.duration(), |next| next.time);
        if marker.time >= end {
            continue;
        }
        let color = native_color(COLORS[0]);
        let id = index + 1;
        writeln!(
            rpp,
            "  MARKER {id} {:.9} {} 1 {color} 1 R",
            marker.time,
            quote(&marker.label)
        )?;
        writeln!(rpp, "  MARKER {id} {end:.9} \"\" 1")?;
    }
    let first_id = sections.len() + 1;
    for (index, marker) in markers.iter().filter(|m| m.drum_event).enumerate() {
        writeln!(
            rpp,
            "  MARKER {} {:.9} {} 0 {} 1 R",
            first_id + index,
            marker.time,
            quote(&marker.label),
            native_color(COLORS[3])
        )?;
    }

    rpp.push_str("  <TEMPOENVEX\n    ACT 1 -1\n    VIS 1 0 1\n    LANEHEIGHT 0 0\n    ARM 0\n    DEFSHAPE 1 -1 -1\n");
    for (index, pair) in session.beats.windows(2).enumerate() {
        let beat = pair[0];
        let tempo = 60.0 / (pair[1].time - beat.time);
        let start = if index == 0 { 0.0 } else { beat.time };
        // Square tempo segments place the next quarter on the next observed beat.
        let signature = if index == 0 { " 262148 0 1 0" } else { "" };
        writeln!(rpp, "    PT {start:.9} {tempo:.9} 1{signature}")?;
    }
    rpp.push_str("  >\n");
    for track in EXPORT_ORDER {
        let muted = u8::from(track == 1 || track >= 4);
        let gain = match track {
            2 => 0.4,
            3 => 0.7,
            _ => 1.0,
        };
        let name = if track == 0 {
            "Music (Minus One)"
        } else {
            NAMES[track]
        };
        writeln!(
            rpp,
            "  <TRACK\n    NAME {}\n    PEAKCOL {}\n    VOLPAN {gain} 0 -1 -1 1\n    MUTESOLO {muted} 0 0\n    MAINSEND 1 0",
            quote(name),
            native_color(COLORS[track])
        )?;
        writeln!(
            rpp,
            "    <ITEM\n      POSITION 0\n      LENGTH {:.9}\n      BEAT 0\n      NAME {}\n      SOFFS 0\n      PLAYRATE 1 1 0 -1 0 0.0025\n      <SOURCE WAVE\n        FILE \"{}.wav\"\n      >\n    >\n  >",
            session.duration(),
            quote(name),
            FILES[track]
        )?;
    }
    rpp.push_str(">\n");
    let project = format!("{stem}.rpp");
    fs::write(stage.path().join(&project), rpp)?;
    for suffix in 1..10_000 {
        let folder = if suffix == 1 {
            stem.clone()
        } else {
            format!("{stem} ({suffix})")
        };
        let target = parent.join(folder);
        if target.exists() {
            continue;
        }
        match fs::rename(stage.path(), &target) {
            Ok(()) => return Ok(target.join(&project)),
            Err(_) if target.exists() => continue,
            Err(error) => return Err(error).context("Save Reaper export"),
        }
    }
    anyhow::bail!("Too many exports for this song in the selected folder")
}

fn native_color([r, g, b]: [u8; 3]) -> u32 {
    0x1000000 | u32::from(r) | u32::from(g) << 8 | u32::from(b) << 16
}

fn quote(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "'").replace(['\r', '\n'], " "))
}

fn safe_name(value: &str) -> String {
    let name: String = value
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(80)
        .collect();
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() {
        "Drumless Session".into()
    } else {
        format!("{name} - IEM")
    }
}
