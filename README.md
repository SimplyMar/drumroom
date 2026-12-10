# Drumroom

Drumroom is a Windows practice studio for drummers. Prepare a drumless backing track in the background, then rehearse with a reference drum stem, a metronome, and an independent mix for two Windows audio outputs.

## Try the preview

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

1. Install the **Steven Slate Drums 5.5 Free** VST3 plug-in and library through Slate Audio Center.
2. Open **Drums → Load SSD 5.5 Free**. In the SSD editor, open **Create** and double-click a kit. Close the editor, then choose **Save kit** in Drumroom to restore it the next time you load SSD.
3. Connect the TDX-18 directly by USB. Open **Drums → Refresh MIDI** and select its input port (often **DDRUM**). The hit counter shows incoming notes and velocities.
4. **Kick**, **Snare**, and **Hi-hat** send synthetic MIDI when the hardware is unavailable. Drumroom displays the resulting peak. The kit can play with the song or by itself. Set its level, mute, and output sends in the same menu.

If the SSD editor shows an empty kit library, set **Settings → Base Dir** inside SSD to your installed SSD5Library folder and refresh the kit browser.

## Audio processing

The preview can reuse the local Drumless IEM Studio runtime on Windows. For a fresh developer setup, see [the upstream setup instructions](https://github.com/SimplyMar/drumless-iem-studio#build-from-source). The runtime uses FFmpeg and yt-dlp for source ingestion and local CUDA models for stem separation and analysis. Its Python/model files and your sessions are stored locally.

Drumroom starts a separate library at `%LOCALAPPDATA%\Drumroom`. The existing Drumless IEM Studio app is the upstream project. Older documentation and packaging scripts in this history describe its releases.

## Preview scope

This build covers practice playback, song processing, fixed and song-following click, and routing recorded stems to two devices. Hardware monitoring latency and long-run synchronization across two devices need measurement on the actual setup.

SSD 5.5 Free is the live VST3 instrument in this build. EZdrummer 3 compatibility, drum MIDI and audio recording, take and clip editing, and REAPER project import are planned work.

~~~powershell
cargo test --locked
~~~
