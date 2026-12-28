#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod asio_output;
mod audio;
mod buffered;
mod codec;
mod demo;
mod encoded;
mod export;
mod grid;
mod instrument;
mod instrument_ui;
mod kit;
mod library;
mod pipeline;
mod project;
mod sequence;
mod session;
mod sound_check;
mod storage;
mod tempo;
mod ui;
#[cfg(windows)]
mod wasapi_output;

use anyhow::{Context, Result};
use eframe::egui;
use std::path::Path;

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();

    if matches!(arguments.first().map(String::as_str), Some("--process")) {
        let source = pipeline::parse_source(
            arguments
                .get(1)
                .context("Pass an input file or YouTube URL")?,
        )?;
        let output = Path::new(
            arguments
                .get(2)
                .context("Pass an export destination folder")?,
        );
        let settings = pipeline::Settings {
            double_time: arguments.get(3).is_some_and(|arg| arg == "--double-time"),
            ..Default::default()
        };
        let report =
            |progress: pipeline::Progress| eprintln!("[{}] {}", progress.stage, progress.line);
        let session = pipeline::process(&source, settings, &report)?;
        eprintln!(
            "{} beats and {} markers, {:.2} s",
            session.beats.len(),
            session.markers.len(),
            session.duration()
        );
        let path = export::export(&session, &session.markers, output, &report)?;
        println!("{}", path.display());
        return Ok(());
    }

    let open = if arguments.first().is_some_and(|arg| arg == "--open") {
        Some(pipeline::parse_source(
            arguments
                .get(1)
                .context("Pass an input file or YouTube URL")?,
        )?)
    } else {
        None
    };
    let demo = arguments.first().is_some_and(|arg| arg == "--demo");
    let low_latency = !arguments.iter().any(|arg| arg == "--shared")
        && (arguments.iter().any(|arg| arg == "--low-latency")
            || !pipeline::root().join("shared-output").exists());
    eframe::run_native(
        "Drumroom",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1250.0, 760.0])
                .with_min_inner_size([1060.0, 740.0]),
            renderer: eframe::Renderer::Glow,
            ..Default::default()
        },
        Box::new(move |context| Ok(Box::new(ui::Studio::new(context, open, demo, low_latency)))),
    )
    .map_err(|error| anyhow::anyhow!("{error}"))
}

#[cfg(test)]
mod checks;

#[cfg(test)]
mod storage_tests;
