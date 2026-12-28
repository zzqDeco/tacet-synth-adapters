//! External out-of-process SoundFont (`.sf2`) synthesizer adapter speaking `TSP v1`.

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use tsp_sdk::{
    run_stdio_loop, AdapterInfo, SynthTargetDescriptor, TspMidiEvent, TspSynthEngine,
    TSP_EV_ALL_NOTES_OFF, TSP_EV_CONTROL_CHANGE, TSP_EV_NOTE_OFF, TSP_EV_NOTE_ON,
    TSP_EV_PROGRAM_CHANGE,
};

struct Sf2Adapter {
    sample_rate: u32,
    synth: Option<Synthesizer>,
    loaded_path: Option<PathBuf>,
}

impl Sf2Adapter {
    fn new() -> Self {
        Self {
            sample_rate: 44_100,
            synth: None,
            loaded_path: None,
        }
    }

    fn default_soundfont_dir() -> Option<PathBuf> {
        if let Ok(val) = std::env::var("TACET_SOUNDFONT_DIR") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(PathBuf::from(trimmed));
            }
        }
        #[cfg(target_os = "macos")]
        {
            let home = std::env::var_os("HOME").map(PathBuf::from)?;
            Some(
                home.join("Library")
                    .join("Application Support")
                    .join("Tacet")
                    .join("soundfonts"),
            )
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
                return Some(appdata.join("Tacet").join("soundfonts"));
            }
            let home = std::env::var_os("USERPROFILE").map(PathBuf::from)?;
            Some(home.join(".tacet").join("soundfonts"))
        }
        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        {
            if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from) {
                return Some(xdg.join("tacet").join("soundfonts"));
            }
            let home = std::env::var_os("HOME").map(PathBuf::from)?;
            Some(home.join(".config").join("tacet").join("soundfonts"))
        }
    }

    fn load_sf2_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        let mut cursor = Cursor::new(bytes);
        let sf = Arc::new(SoundFont::new(&mut cursor).context("failed to parse .sf2 SoundFont")?);
        let settings = SynthesizerSettings::new(self.sample_rate as i32);
        let synth = Synthesizer::new(&sf, &settings).context("failed to create rustysynth")?;
        self.synth = Some(synth);
        Ok(())
    }
}

impl TspSynthEngine for Sf2Adapter {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            adapter_id: "sf2".to_owned(),
            display_name: "SoundFont (.sf2) Synth".to_owned(),
            supports_offline_render: true,
            supports_editor_gui: false,
            file_extensions: vec!["sf2".to_owned()],
        }
    }

    fn list_targets(&mut self) -> Vec<SynthTargetDescriptor> {
        let Some(dir) = Self::default_soundfont_dir() else {
            return Vec::new();
        };
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("sf2"))
            })
            .collect();
        paths.sort();
        paths
            .into_iter()
            .map(|p| {
                let name = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("SoundFont")
                    .to_owned();
                SynthTargetDescriptor {
                    id: p.to_string_lossy().into_owned(),
                    display_name: name,
                    kind: "sf2".to_owned(),
                }
            })
            .collect()
    }

    fn configure(&mut self, sample_rate: u32, _max_frames: usize) -> Result<()> {
        self.sample_rate = sample_rate.max(8_000);
        if let Some(path) = self.loaded_path.clone() {
            let bytes = fs::read(&path)?;
            self.load_sf2_bytes(&bytes)?;
        }
        Ok(())
    }

    fn load_target(&mut self, target: &str) -> Result<String> {
        let path = Path::new(target);
        let bytes = fs::read(path)
            .with_context(|| format!("failed to read SoundFont {}", path.display()))?;
        self.load_sf2_bytes(&bytes)?;
        self.loaded_path = Some(path.to_path_buf());
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("bank.sf2")
            .to_owned();
        Ok(name)
    }

    fn handle_event(&mut self, ev: &TspMidiEvent) {
        let Some(synth) = self.synth.as_mut() else {
            return;
        };
        let ch = ev.channel.min(15) as i32;
        match ev.kind {
            TSP_EV_NOTE_ON => synth.note_on(ch, ev.data1 as i32, ev.data2 as i32),
            TSP_EV_NOTE_OFF => synth.note_off(ch, ev.data1 as i32),
            TSP_EV_CONTROL_CHANGE => {
                synth.process_midi_message(ch, 0xB0, ev.data1 as i32, ev.data2 as i32);
            }
            TSP_EV_PROGRAM_CHANGE => {
                synth.process_midi_message(ch, 0xC0, ev.data1 as i32, 0);
            }
            TSP_EV_ALL_NOTES_OFF => synth.note_off_all(false),
            _ => {}
        }
    }

    fn render_segment(&mut self, left: &mut [f32], right: &mut [f32]) {
        if let Some(synth) = self.synth.as_mut() {
            synth.render(left, right);
        }
    }

    fn all_notes_off(&mut self) {
        if let Some(synth) = self.synth.as_mut() {
            synth.note_off_all(false);
        }
    }
}

fn main() -> Result<()> {
    let mut adapter = Sf2Adapter::new();
    run_stdio_loop(&mut adapter)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_test_sf2() -> Vec<u8> {
        fn chunk(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut out = Vec::with_capacity(8 + payload.len() + 1);
            out.extend_from_slice(tag);
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            out.extend_from_slice(payload);
            if payload.len() % 2 == 1 {
                out.push(0);
            }
            out
        }
        fn list(kind: &[u8; 4], children: &[Vec<u8>]) -> Vec<u8> {
            let mut body = Vec::new();
            body.extend_from_slice(kind);
            for c in children {
                body.extend_from_slice(c);
            }
            chunk(b"LIST", &body)
        }
        fn fixed_name(s: &str) -> [u8; 20] {
            let mut buf = [0u8; 20];
            let bytes = s.as_bytes();
            let n = bytes.len().min(19);
            buf[..n].copy_from_slice(&bytes[..n]);
            buf
        }

        let info = list(
            b"INFO",
            &[
                chunk(b"ifil", &[2, 0, 1, 0]),
                chunk(b"isng", b"EMU8000\0"),
                chunk(b"INAM", b"TacetTestSF2!\0"),
            ],
        );
        let mut smpl = Vec::with_capacity(1046 * 2);
        for i in 0..1000 {
            let t = (i as f32) / 44_100.0;
            let sample = ((std::f32::consts::TAU * 440.0 * t).sin() * 24_000.0) as i16;
            smpl.extend_from_slice(&sample.to_le_bytes());
        }
        for _ in 0..46 {
            smpl.extend_from_slice(&0i16.to_le_bytes());
        }
        let sdta = list(b"sdta", &[chunk(b"smpl", &smpl)]);

        let mut phdr = Vec::new();
        phdr.extend_from_slice(&fixed_name("Sine"));
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&[0u8; 12]);
        phdr.extend_from_slice(&fixed_name("EOP"));
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&0u16.to_le_bytes());
        phdr.extend_from_slice(&1u16.to_le_bytes());
        phdr.extend_from_slice(&[0u8; 12]);

        let mut pbag = Vec::new();
        pbag.extend_from_slice(&0u16.to_le_bytes());
        pbag.extend_from_slice(&0u16.to_le_bytes());
        pbag.extend_from_slice(&1u16.to_le_bytes());
        pbag.extend_from_slice(&0u16.to_le_bytes());

        let pmod = vec![0u8; 10];
        let mut pgen = Vec::new();
        pgen.extend_from_slice(&41u16.to_le_bytes());
        pgen.extend_from_slice(&0u16.to_le_bytes());
        pgen.extend_from_slice(&0u32.to_le_bytes());

        let mut inst = Vec::new();
        inst.extend_from_slice(&fixed_name("SineInst"));
        inst.extend_from_slice(&0u16.to_le_bytes());
        inst.extend_from_slice(&fixed_name("EOI"));
        inst.extend_from_slice(&1u16.to_le_bytes());

        let mut ibag = Vec::new();
        ibag.extend_from_slice(&0u16.to_le_bytes());
        ibag.extend_from_slice(&0u16.to_le_bytes());
        ibag.extend_from_slice(&3u16.to_le_bytes());
        ibag.extend_from_slice(&0u16.to_le_bytes());

        let imod = vec![0u8; 10];
        let mut igen = Vec::new();
        igen.extend_from_slice(&54u16.to_le_bytes());
        igen.extend_from_slice(&1u16.to_le_bytes());
        igen.extend_from_slice(&38u16.to_le_bytes());
        igen.extend_from_slice(&(-7200i16).to_le_bytes());
        igen.extend_from_slice(&53u16.to_le_bytes());
        igen.extend_from_slice(&0u16.to_le_bytes());
        igen.extend_from_slice(&0u32.to_le_bytes());

        let mut shdr = Vec::new();
        shdr.extend_from_slice(&fixed_name("Sine440"));
        shdr.extend_from_slice(&0u32.to_le_bytes());
        shdr.extend_from_slice(&1000u32.to_le_bytes());
        shdr.extend_from_slice(&100u32.to_le_bytes());
        shdr.extend_from_slice(&900u32.to_le_bytes());
        shdr.extend_from_slice(&44_100u32.to_le_bytes());
        shdr.push(69u8);
        shdr.push(0u8);
        shdr.extend_from_slice(&0u16.to_le_bytes());
        shdr.extend_from_slice(&1u16.to_le_bytes());
        shdr.extend_from_slice(&fixed_name("EOS"));
        shdr.extend_from_slice(&[0u8; 26]);

        let pdta = list(
            b"pdta",
            &[
                chunk(b"phdr", &phdr),
                chunk(b"pbag", &pbag),
                chunk(b"pmod", &pmod),
                chunk(b"pgen", &pgen),
                chunk(b"inst", &inst),
                chunk(b"ibag", &ibag),
                chunk(b"imod", &imod),
                chunk(b"igen", &igen),
                chunk(b"shdr", &shdr),
            ],
        );

        let mut sfbk = Vec::new();
        sfbk.extend_from_slice(b"sfbk");
        sfbk.extend_from_slice(&info);
        sfbk.extend_from_slice(&sdta);
        sfbk.extend_from_slice(&pdta);
        chunk(b"RIFF", &sfbk)
    }

    #[test]
    fn sf2_adapter_renders_and_releases_cleanly() {
        let sf2 = build_minimal_test_sf2();
        let tmp = std::env::temp_dir().join("tacet-adapter-sf2-unit.sf2");
        fs::write(&tmp, &sf2).expect("write tmp sf2");

        let mut adapter = Sf2Adapter::new();
        adapter.configure(44_100, 1024).unwrap();
        let loaded = adapter.load_target(tmp.to_str().unwrap()).unwrap();
        assert_eq!(loaded, "tacet-adapter-sf2-unit.sf2");

        let mut l = vec![0.0f32; 1024];
        let mut r = vec![0.0f32; 1024];
        adapter.process_block(
            &[
                TspMidiEvent::program_change(0, 0, 0),
                TspMidiEvent::note_on(0, 0, 69, 110),
            ],
            &mut l,
            &mut r,
        );
        let peak = l.iter().chain(&r).fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!(peak > 0.05, "expected audible SF2 PCM, got {peak}");

        adapter.process_block(&[TspMidiEvent::note_off(0, 0, 69)], &mut l, &mut r);
        for _ in 0..85 {
            adapter.process_block(&[], &mut l, &mut r);
        }
        let tail = l.iter().chain(&r).fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!(tail < 1e-3, "expected SF2 release decay < 1e-3, got {tail}");
        let _ = fs::remove_file(&tmp);
    }
}
