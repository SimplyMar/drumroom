# Changelog

## 0.4.4

- Finish installing Drumroom when local AI setup fails. Show the failed step and keep the log for repair.
- Use smaller CPU packages on PCs without a detected NVIDIA GPU and fall back to CPU if CUDA packages fail.
- Limit download retries and preserve previous setup diagnostics.

## 0.4.3

- Choose an installed ASIO driver in **Output** and save the sample rate and buffer size. Drumroom uses the first stereo pair and can fall back to Windows shared audio.
- See the actual buffer duration, estimated output latency, slow renders, long callback gaps and driver alerts.

## 0.4.1

- Save applied beat anchors, grid shift, and first downbeat in the `.iem` session. Reopen **Edit beat grid** to adjust them and render again.

## 0.4.0

- Edit the beat grid from the timeline. Set the first downbeat, shift the grid in milliseconds, and use timing anchors to correct drift. Render only the click and spoken cues using the existing stems.
- Build a setlist from saved sessions, see song duration and BPM, change song order, and open the next song with one button.
- Resume from Recent Sessions on the start screen. The app autosaves the playhead, loop, and mixer in a small local library file.

## 0.3.0

- Added **Sound Check IEM** to the Output menu. Play short backing, metronome, and voice cue samples at a fixed ceiling of −30 dBFS.
- In Live Split IEM, test the left FOH and right IEM channels individually and check their output peaks. The samples work with no song loaded and in the playback-only installation.

## 0.2.2

- First public Windows installer. Downloads All-In-One checkpoints as ordinary files so setup works on Windows volumes where the Hugging Face cache cannot create usable links.

## 0.2.1

- Added a Windows installer with automatic local AI and tool provisioning, a playback-only option, a Start menu shortcut, and a runtime repair command.
- The Python worker uses the installed media tools without requiring a system PATH change.
- Published the project guide, screenshots, sample session, sample mix, and an editable demo.

## 0.2.0

- Added portable sessions that restore rendered audio, playhead, loop, mixer, and markers without rerunning analysis.
- Moved Session, Settings, and Activity into the main window's menus.
- Moved Windows audio device enumeration to a background thread so Output opens immediately.

## 0.1.0

- First Windows build with CUDA stem separation, click and spoken cues, IEM routing, output selection, and REAPER export.
