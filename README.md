# Drumroom

Drumroom is a Windows practice studio for drummers. Prepare a drumless backing track in the background, then rehearse with a reference drum stem, a metronome, and an independent mix for two Windows audio outputs.

## Install on Windows x64

[Download Drumroom Setup](https://github.com/SimplyMar/drumroom/releases/download/drumroom-v0.3.0/Drumroom-Setup-0.3.0-win-x64.exe). Run the single installer under your Windows account. Full setup downloads several GB of AI models, Python packages and media tools. Keep the setup window open until it finishes. An NVIDIA GPU speeds up analysis. Without CUDA the worker uses the CPU. To resume interrupted downloads, run **Drumroom → Set up or repair local AI** from Start.

Choose **Offline kit and saved sessions** to play immediately without downloading the AI runtime. Open **Drums** and try Kick, Snare and Hi-hat, or choose a MIDI input. The built-in electronic kit supports 22 General MIDI percussion notes, velocity and open hi-hat choking. SSD samples are separate.

**Output → Low latency** requests WASAPI exclusive stereo at 48 kHz. Drumroom checks callbacks before accepting a buffer and falls back to shared audio if exclusive access fails. The displayed milliseconds describe one buffer. USB MIDI, drivers and converters add latency. Use wired headphones. Disable exclusive access to share audio with other apps or start with `--shared`.

## Build from source

Build on Windows with the Rust MSVC toolchain.

~~~powershell
cargo build --release --locked
.\target\release\drumroom.exe --demo
~~~

**Pocket Study** is a built-in practice loop. It works offline and uses audio synthesized by Drumroom. Press **Space** to start or pause. Use **M** and **S** on the selected track. The **Drum Reference** track starts muted.

- **Project → Open saved session** opens a Drumless IEM Studio `.iem` session.
- **Add song** takes a local WAV, FLAC, MP3, or a YouTube / YouTube Music link you are authorized to process. The processed session appears in **Songs**. Select **Open** when you want to switch.
- **Fixed BPM** uses the median interval between detected beats and starts from the first song downbeat. **Follow song** uses the detected beat grid. Use **Edit beat grid** to correct the timing.
- **Output** selects the main device and an optional second stereo device. When both compatible Realtek names appear, **Use Realtek speakers + headphones** opens the other device alongside the main one.
- Select a mixer track and open its **routing** control to send that track to either or both devices. Both sends start on. Project saves keep the routing and metronome mode.

## Play a drum kit

1. For optional SSD sounds, follow [Slate’s Windows guide](https://support.stevenslatedrums.com/hc/en-us/articles/360043323793-How-to-install-SSD5-5-Free-on-Windows-using-the-Slate-Audio-Center) to register and install the SSD 5.5 Free VST3 plug-in and library with your own account.
2. Open **Drums → Load SSD 5.5 Free**. In the SSD editor, open **Create** and double-click a kit. Close the editor, then choose **Save kit** in Drumroom to restore it the next time you load SSD.
3. Connect the TDX-18 directly by USB. Open **Drums → Refresh MIDI** and select its input port (often **DDRUM**). The hit counter shows incoming notes and velocities.
4. **Kick**, **Snare**, and **Hi-hat** send synthetic MIDI when the hardware is unavailable. Drumroom displays the resulting peak. The kit can play with the song or by itself. Set its level, mute, and output sends in the same menu.

If the SSD editor shows an empty kit library, set **Settings → Base Dir** inside SSD to your installed SSD5Library folder and refresh the kit browser.

## Audio processing

The preview can reuse the local Drumless IEM Studio runtime on Windows. For a fresh developer setup, see [the upstream setup instructions](https://github.com/SimplyMar/drumless-iem-studio#build-from-source). The runtime uses FFmpeg and yt-dlp for source ingestion and local models for stem separation and analysis. Its Python/model files and your sessions are stored locally.

Drumroom starts a separate library at `%LOCALAPPDATA%\Drumroom`. The existing Drumless IEM Studio app is the upstream project. Older documentation and packaging scripts in this history describe its releases.

## Preview scope

This build covers practice playback, song processing, fixed and song-following click, and routing recorded stems to two devices. Hardware monitoring latency and long-run synchronization across two devices need measurement on the actual setup.

The built-in kit starts by default. SSD 5.5 Free is the optional live VST3 instrument. EZdrummer 3 compatibility, drum MIDI and audio recording, take and clip editing, and REAPER project import are planned work.

~~~powershell
cargo test --locked
~~~
