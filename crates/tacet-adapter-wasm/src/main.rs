//! External out-of-process WebAssembly DSP synthesizer adapter speaking `TSP v1`.
//!
//! Executes sandboxed `.wasm` / `.wat` synthesizer modules inside `wasmi` using the
//! 8-function linear-memory WASM Synth Guest ABI (`tacet_synth_init`, `tacet_synth_note_on`,
//! `tacet_synth_note_off`, `tacet_synth_control_change`, `tacet_synth_all_notes_off`,
//! `tacet_synth_left_ptr`, `tacet_synth_right_ptr`, `tacet_synth_render`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tsp_sdk::{
    run_stdio_loop, AdapterInfo, SynthTargetDescriptor, TspMidiEvent, TspSynthEngine,
    TSP_EV_ALL_NOTES_OFF, TSP_EV_CONTROL_CHANGE, TSP_EV_NOTE_OFF, TSP_EV_NOTE_ON, TSP_MAX_FRAMES,
};
use wasmi::{Config, Engine, Linker, Memory, Module, Store, TypedFunc};

const BUNDLED_FM_EPIANO_WAT: &str = include_str!("../synths/fm-epiano.wat");
const BUNDLED_WARM_ORGAN_WAT: &str = include_str!("../synths/warm-organ.wat");

struct LoadedWasmSynth {
    store: Store<()>,
    memory: Memory,
    note_on: TypedFunc<(i32, i32, i32), ()>,
    note_off: TypedFunc<(i32, i32), ()>,
    control_change: Option<TypedFunc<(i32, i32, i32), ()>>,
    all_notes_off: Option<TypedFunc<(), ()>>,
    render: TypedFunc<i32, ()>,
    left_ptr: usize,
    right_ptr: usize,
    byte_scratch: Vec<u8>,
}

impl LoadedWasmSynth {
    fn from_bytes(bytes: &[u8], sample_rate: u32) -> Result<Self> {
        let cfg = Config::default();
        let engine = Engine::new(&cfg);
        let module = Module::new(&engine, bytes).context("failed to compile WASM synth module")?;

        let mut linker = Linker::<()>::new(&engine);
        linker
            .func_wrap("tacet_dsp", "sin_f32", |x: f32| x.sin())
            .context("register sin_f32")?;
        linker
            .func_wrap("tacet_dsp", "exp_f32", |x: f32| x.exp())
            .context("register exp_f32")?;
        linker
            .func_wrap("tacet_dsp", "pow2_f32", |x: f32| 2.0f32.powf(x))
            .context("register pow2_f32")?;

        let mut store = Store::new(&engine, ());
        let instance = linker
            .instantiate_and_start(&mut store, &module)
            .context("failed to instantiate WASM synth")?;

        let memory = instance
            .get_memory(&store, "memory")
            .context("WASM synth missing exported 'memory'")?;
        let init_fn = instance
            .get_typed_func::<f32, ()>(&store, "tacet_synth_init")
            .context("WASM synth missing 'tacet_synth_init(f32)'")?;
        let note_on = instance
            .get_typed_func::<(i32, i32, i32), ()>(&store, "tacet_synth_note_on")
            .context("WASM synth missing 'tacet_synth_note_on(i32,i32,i32)'")?;
        let note_off = instance
            .get_typed_func::<(i32, i32), ()>(&store, "tacet_synth_note_off")
            .context("WASM synth missing 'tacet_synth_note_off(i32,i32)'")?;
        let control_change = instance
            .get_typed_func::<(i32, i32, i32), ()>(&store, "tacet_synth_control_change")
            .ok();
        let all_notes_off = instance
            .get_typed_func::<(), ()>(&store, "tacet_synth_all_notes_off")
            .ok();
        let left_ptr_fn = instance
            .get_typed_func::<(), i32>(&store, "tacet_synth_left_ptr")
            .context("WASM synth missing 'tacet_synth_left_ptr() -> i32'")?;
        let right_ptr_fn = instance
            .get_typed_func::<(), i32>(&store, "tacet_synth_right_ptr")
            .context("WASM synth missing 'tacet_synth_right_ptr() -> i32'")?;
        let render = instance
            .get_typed_func::<i32, ()>(&store, "tacet_synth_render")
            .context("WASM synth missing 'tacet_synth_render(i32)'")?;

        init_fn
            .call(&mut store, sample_rate.max(8_000) as f32)
            .context("tacet_synth_init trapped")?;
        let left_ptr = left_ptr_fn.call(&mut store, ()).context("left_ptr")? as usize;
        let right_ptr = right_ptr_fn.call(&mut store, ()).context("right_ptr")? as usize;

        Ok(Self {
            store,
            memory,
            note_on,
            note_off,
            control_change,
            all_notes_off,
            render,
            left_ptr,
            right_ptr,
            byte_scratch: vec![0u8; TSP_MAX_FRAMES * 4],
        })
    }

    fn render_into(&mut self, left: &mut [f32], right: &mut [f32]) {
        let n = left.len().min(right.len()).min(TSP_MAX_FRAMES);
        if n == 0 {
            return;
        }
        if self.render.call(&mut self.store, n as i32).is_err() {
            left[..n].fill(0.0);
            right[..n].fill(0.0);
            return;
        }
        let byte_len = n * 4;
        if self
            .memory
            .read(
                &self.store,
                self.left_ptr,
                &mut self.byte_scratch[..byte_len],
            )
            .is_ok()
        {
            for (dst, &chunk) in left[..n]
                .iter_mut()
                .zip(self.byte_scratch[..byte_len].as_chunks::<4>().0.iter())
            {
                *dst = f32::from_le_bytes(chunk);
            }
        }
        if self
            .memory
            .read(
                &self.store,
                self.right_ptr,
                &mut self.byte_scratch[..byte_len],
            )
            .is_ok()
        {
            for (dst, &chunk) in right[..n]
                .iter_mut()
                .zip(self.byte_scratch[..byte_len].as_chunks::<4>().0.iter())
            {
                *dst = f32::from_le_bytes(chunk);
            }
        }
    }
}

struct WasmSynthAdapter {
    sample_rate: u32,
    active_target: String,
    synth: Option<LoadedWasmSynth>,
}

impl WasmSynthAdapter {
    fn new() -> Self {
        Self {
            sample_rate: 44_100,
            active_target: "builtin:fm-epiano".to_owned(),
            synth: None,
        }
    }

    fn extra_wasm_dir() -> Option<PathBuf> {
        let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let dir = exe_dir.join("wasm");
        dir.is_dir().then_some(dir)
    }

    fn instantiate_target(&mut self, target: &str) -> Result<String> {
        let (bytes, label) = match target {
            "builtin:fm-epiano" | "fm-epiano" => (
                BUNDLED_FM_EPIANO_WAT.as_bytes().to_vec(),
                "FM Electric Piano (WASM)".to_owned(),
            ),
            "builtin:warm-organ" | "warm-organ" => (
                BUNDLED_WARM_ORGAN_WAT.as_bytes().to_vec(),
                "Warm Drawbar Organ (WASM)".to_owned(),
            ),
            path_str => {
                let path = Path::new(path_str);
                let bytes = fs::read(path)
                    .with_context(|| format!("failed to read WASM synth {}", path.display()))?;
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("wasm-synth")
                    .to_owned();
                (bytes, format!("{name} (WASM)"))
            }
        };
        self.synth = Some(LoadedWasmSynth::from_bytes(&bytes, self.sample_rate)?);
        self.active_target = target.to_owned();
        Ok(label)
    }
}

impl TspSynthEngine for WasmSynthAdapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: "wasm-dsp".to_owned(),
            display_name: "WebAssembly DSP Synth".to_owned(),
            supports_offline_render: true,
            supports_editor_gui: false,
            file_extensions: vec!["wasm".to_owned(), "wat".to_owned()],
        }
    }

    fn list_targets(&mut self) -> Vec<SynthTargetDescriptor> {
        let mut targets = vec![
            SynthTargetDescriptor {
                id: "builtin:fm-epiano".to_owned(),
                display_name: "FM Electric Piano".to_owned(),
                kind: "wasm".to_owned(),
            },
            SynthTargetDescriptor {
                id: "builtin:warm-organ".to_owned(),
                display_name: "Warm Drawbar Organ".to_owned(),
                kind: "wasm".to_owned(),
            },
        ];
        if let Some(dir) = Self::extra_wasm_dir() {
            if let Ok(entries) = fs::read_dir(&dir) {
                let mut paths: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| {
                        p.extension().and_then(|s| s.to_str()).is_some_and(|e| {
                            e.eq_ignore_ascii_case("wasm") || e.eq_ignore_ascii_case("wat")
                        })
                    })
                    .collect();
                paths.sort();
                for p in paths {
                    let name = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Custom")
                        .to_owned();
                    targets.push(SynthTargetDescriptor {
                        id: p.to_string_lossy().into_owned(),
                        display_name: name,
                        kind: "wasm".to_owned(),
                    });
                }
            }
        }
        targets
    }

    fn configure(&mut self, sample_rate: u32, _max_frames: usize) -> Result<()> {
        self.sample_rate = sample_rate.max(8_000);
        let tgt = self.active_target.clone();
        let _ = self.instantiate_target(&tgt)?;
        Ok(())
    }

    fn load_target(&mut self, target: &str) -> Result<String> {
        self.instantiate_target(target)
    }

    fn handle_event(&mut self, ev: &TspMidiEvent) {
        let Some(synth) = self.synth.as_mut() else {
            return;
        };
        let ch = ev.channel as i32;
        match ev.kind {
            TSP_EV_NOTE_ON => {
                let _ = synth
                    .note_on
                    .call(&mut synth.store, (ch, ev.data1 as i32, ev.data2 as i32));
            }
            TSP_EV_NOTE_OFF => {
                let _ = synth.note_off.call(&mut synth.store, (ch, ev.data1 as i32));
            }
            TSP_EV_CONTROL_CHANGE => {
                if let Some(cc_fn) = &synth.control_change {
                    let _ = cc_fn.call(&mut synth.store, (ch, ev.data1 as i32, ev.data2 as i32));
                }
            }
            TSP_EV_ALL_NOTES_OFF => {
                if let Some(all_fn) = &synth.all_notes_off {
                    let _ = all_fn.call(&mut synth.store, ());
                }
            }
            _ => {}
        }
    }

    fn render_segment(&mut self, left: &mut [f32], right: &mut [f32]) {
        if let Some(synth) = self.synth.as_mut() {
            synth.render_into(left, right);
        }
    }

    fn all_notes_off(&mut self) {
        if let Some(synth) = self.synth.as_mut() {
            if let Some(all_fn) = &synth.all_notes_off {
                let _ = all_fn.call(&mut synth.store, ());
            }
        }
    }
}

fn main() -> Result<()> {
    let mut adapter = WasmSynthAdapter::new();
    run_stdio_loop(&mut adapter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_wasm_synths_synthesize_audio_honor_cc64_and_decay() {
        for target in ["builtin:fm-epiano", "builtin:warm-organ"] {
            let mut adapter = WasmSynthAdapter::new();
            adapter.configure(44_100, 1024).unwrap();
            let name = adapter.load_target(target).unwrap();
            assert!(!name.is_empty());

            let mut l = vec![0.0f32; 1024];
            let mut r = vec![0.0f32; 1024];
            adapter.process_block(
                &[
                    TspMidiEvent::control_change(0, 0, 64, 127),
                    TspMidiEvent::note_on(0, 0, 60, 105),
                    TspMidiEvent::note_on(0, 0, 64, 96),
                    TspMidiEvent::note_on(0, 0, 67, 100),
                ],
                &mut l,
                &mut r,
            );
            let peak = l.iter().chain(&r).fold(0.0f32, |a, &b| a.max(b.abs()));
            assert!(
                peak > 0.05 && peak <= 1.0,
                "{target} produced unexpected peak {peak}"
            );

            // Note-off while CC64=127 must keep sounding
            adapter.process_block(
                &[
                    TspMidiEvent::note_off(0, 0, 60),
                    TspMidiEvent::note_off(0, 0, 64),
                    TspMidiEvent::note_off(0, 0, 67),
                ],
                &mut l,
                &mut r,
            );
            for _ in 0..10 {
                adapter.process_block(&[], &mut l, &mut r);
            }
            let ped_peak = l.iter().chain(&r).fold(0.0f32, |a, &b| a.max(b.abs()));
            assert!(ped_peak > 0.02, "{target} should sustain under CC64=127");

            // CC64=0 must release cleanly to silence
            adapter.process_block(&[TspMidiEvent::control_change(0, 0, 64, 0)], &mut l, &mut r);
            for _ in 0..16 {
                adapter.process_block(&[], &mut l, &mut r);
            }
            let tail = l.iter().chain(&r).fold(0.0f32, |a, &b| a.max(b.abs()));
            assert!(tail < 1e-4, "{target} should decay to silence, got {tail}");
        }
    }
}
