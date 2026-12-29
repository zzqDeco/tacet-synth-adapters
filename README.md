# Tacet Synth Adapters (`TSP v1`)

Independent, out-of-process synthesizer adapters for [Tacet](https://github.com/zzqDeco/Tacet) speaking the **Tacet Synth Protocol (`TSP v1`)**.

Each adapter runs as an isolated child process outside Tacet core so third-party C/C++/AudioUnit/WASM synthesizer engines never contaminate Tacet's licensing, dependencies, or real-time stability — while supporting both **low-latency live playback** and **deterministic offline WAV export**.

## Included Adapters

| Adapter | Binary | Manifest | Capabilities |
|---|---|---|---|
| **SoundFont (`.sf2`)** | `tacet-adapter-sf2` | `manifests/sf2.toml` | Loads any `.sf2` bank via `rustysynth`; auto-scans `Tacet/soundfonts/` |
| **WebAssembly DSP** | `tacet-adapter-wasm` | `manifests/wasm-dsp.toml` | Sandboxed `wasmi` runtime hosting `.wasm`/`.wat` synths; bundles polyphonic **FM Electric Piano** & **Warm Drawbar Organ** |
| **macOS AudioUnit** | `tacet-adapter-au` | `manifests/macos-au.toml` | Native CoreAudio `AudioToolbox` `MusicDevice` (`'aumu'`) host enumerating `Apple: DLSMusicDevice`, `AUMIDISynth`, `AUSampler`, and third-party AUs (Pianoteq, Kontakt, etc.) |

## Protocol Overview (`TSP v1`)

- **Control Plane**: UTF-8 line-delimited JSON (`NDJSON`) over `stdin` / `stdout` (`handshake`, `list_targets`, `configure`, `load_target`, `process_block`, `all_notes_off`, `shutdown`).
- **Data Plane**: Zero-copy file-backed `mmap` (`TspSharedBlock`, `36,896` bytes `#[repr(C)]`) carrying up to `512` sample-accurate `TspMidiEvent`s (`8` bytes each) and `4096` planar stereo `f32` frames.
- **Discovery Directory**:
  - macOS: `~/Library/Application Support/Tacet/synth-adapters/`
  - Linux: `$XDG_CONFIG_HOME/tacet/synth-adapters/` or `~/.config/tacet/synth-adapters/`
  - Windows: `%APPDATA%\Tacet\synth-adapters\`
  - Override: `TACET_SYNTH_ADAPTER_DIR`

## Writing a Custom WebAssembly DSP Synthesizer

Any language compiling to WebAssembly (Rust `wasm32-unknown-unknown`, C/Clang, Zig, AssemblyScript, or `.wat`) can target `tacet-adapter-wasm` by exporting linear `memory` and:

- `tacet_synth_init(sample_rate: f32)`
- `tacet_synth_note_on(channel: i32, midi: i32, velocity: i32)`
- `tacet_synth_note_off(channel: i32, midi: i32)`
- `tacet_synth_control_change(channel: i32, cc: i32, value: i32)` *(optional)*
- `tacet_synth_all_notes_off()` *(optional)*
- `tacet_synth_left_ptr() -> i32`
- `tacet_synth_right_ptr() -> i32`
- `tacet_synth_render(frames: i32)`

## Local Build & Installation

```bash
chmod +x scripts/install-local.sh
./scripts/install-local.sh
```

Then verify from Tacet:

```bash
/Applications/Tacet.app/Contents/MacOS/tacet --check-plugins
```
