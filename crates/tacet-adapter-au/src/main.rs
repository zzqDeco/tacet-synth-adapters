//! Native macOS AudioUnit (`kAudioUnitType_MusicDevice` / `'aumu'`) synthesizer host adapter
//! speaking `TSP v1`. Compiles with a clean no-op stub on non-macOS targets.

use anyhow::Result;
use tsp_sdk::run_stdio_loop;

#[cfg(target_os = "macos")]
mod macos_au {
    use std::ffi::{c_char, c_void, CStr};
    use std::ptr;

    use anyhow::{bail, Result};
    use tsp_sdk::{
        AdapterInfo, SynthTargetDescriptor, TspMidiEvent, TspSynthEngine, TSP_EV_ALL_NOTES_OFF,
        TSP_EV_CONTROL_CHANGE, TSP_EV_NOTE_OFF, TSP_EV_NOTE_ON, TSP_EV_PROGRAM_CHANGE,
        TSP_MAX_FRAMES,
    };

    type OsStatus = i32;
    type AudioComponent = *mut c_void;
    type AudioComponentInstance = *mut c_void;
    type CfStringRef = *const c_void;

    const K_AUDIO_UNIT_TYPE_MUSIC_DEVICE: u32 = u32::from_be_bytes(*b"aumu");
    const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
    const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
    const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
    const K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED: u32 = 1 << 5;
    const K_AUDIO_UNIT_SCOPE_GLOBAL: u32 = 0;
    const K_AUDIO_UNIT_SCOPE_OUTPUT: u32 = 2;
    const K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT: u32 = 8;
    const K_AUDIO_UNIT_PROPERTY_MAX_FRAMES_PER_SLICE: u32 = 14;
    const K_AUDIO_TIME_STAMP_SAMPLE_TIME_VALID: u32 = 1 << 0;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct AudioComponentDescription {
        component_type: u32,
        component_sub_type: u32,
        component_manufacturer: u32,
        component_flags: u32,
        component_flags_mask: u32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct AudioStreamBasicDescription {
        sample_rate: f64,
        format_id: u32,
        format_flags: u32,
        bytes_per_packet: u32,
        frames_per_packet: u32,
        bytes_per_frame: u32,
        channels_per_frame: u32,
        bits_per_channel: u32,
        reserved: u32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct SmpteTime {
        subframes: i16,
        subframe_divisor: i16,
        counter: u32,
        smpte_type: u32,
        flags: u32,
        hours: i16,
        minutes: i16,
        seconds: i16,
        frames: i16,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy, Default)]
    struct AudioTimeStamp {
        sample_time: f64,
        host_time: u64,
        rate_scalar: f64,
        word_clock_time: u64,
        smpte_time: SmpteTime,
        flags: u32,
        reserved: u32,
    }

    #[repr(C)]
    #[derive(Debug, Clone, Copy)]
    struct AudioBuffer {
        number_channels: u32,
        data_byte_size: u32,
        data: *mut c_void,
    }

    /// 64-bit macOS `AudioBufferList` for 2 non-interleaved stereo channels.
    /// Explicit `_pad` matches C struct alignment of `AudioBuffer` (8-byte aligned pointer).
    #[repr(C)]
    struct StereoAudioBufferList {
        number_buffers: u32,
        _pad: u32,
        buffers: [AudioBuffer; 2],
    }

    #[link(name = "AudioToolbox", kind = "framework")]
    extern "C" {
        fn AudioComponentFindNext(
            in_component: AudioComponent,
            in_desc: *const AudioComponentDescription,
        ) -> AudioComponent;
        fn AudioComponentGetDescription(
            in_component: AudioComponent,
            out_desc: *mut AudioComponentDescription,
        ) -> OsStatus;
        fn AudioComponentCopyName(
            in_component: AudioComponent,
            out_name: *mut CfStringRef,
        ) -> OsStatus;
        fn AudioComponentInstanceNew(
            in_component: AudioComponent,
            out_instance: *mut AudioComponentInstance,
        ) -> OsStatus;
        fn AudioComponentInstanceDispose(in_instance: AudioComponentInstance) -> OsStatus;
        fn AudioUnitSetProperty(
            in_unit: AudioComponentInstance,
            in_id: u32,
            in_scope: u32,
            in_element: u32,
            in_data: *const c_void,
            in_data_size: u32,
        ) -> OsStatus;
        fn AudioUnitInitialize(in_unit: AudioComponentInstance) -> OsStatus;
        fn AudioUnitUninitialize(in_unit: AudioComponentInstance) -> OsStatus;
        fn AudioUnitRender(
            in_unit: AudioComponentInstance,
            io_action_flags: *mut u32,
            in_time_stamp: *const AudioTimeStamp,
            in_output_bus_number: u32,
            in_number_frames: u32,
            io_data: *mut StereoAudioBufferList,
        ) -> OsStatus;
        fn MusicDeviceMIDIEvent(
            in_unit: AudioComponentInstance,
            in_status: u32,
            in_data1: u32,
            in_data2: u32,
            in_offset_sample_frame: u32,
        ) -> OsStatus;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringGetCString(
            the_string: CfStringRef,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    fn fourcc_to_string(code: u32) -> String {
        let bytes = code.to_be_bytes();
        bytes
            .iter()
            .map(|&b| {
                if (0x20..=0x7E).contains(&b) {
                    b as char
                } else {
                    '?'
                }
            })
            .collect()
    }

    fn parse_fourcc(s: &str) -> Result<u32> {
        let b = s.as_bytes();
        if b.len() != 4 {
            bail!("expected 4-character OSType, got '{s}'");
        }
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn parse_au_target_id(id: &str) -> Result<AudioComponentDescription> {
        let parts: Vec<&str> = id.split(':').collect();
        if parts.len() != 3 {
            bail!("invalid AudioUnit target id '{id}' (expected 'aumu:<sub4>:<mfg4>')");
        }
        Ok(AudioComponentDescription {
            component_type: parse_fourcc(parts[0])?,
            component_sub_type: parse_fourcc(parts[1])?,
            component_manufacturer: parse_fourcc(parts[2])?,
            component_flags: 0,
            component_flags_mask: 0,
        })
    }

    fn cf_string_to_rust(cf: CfStringRef) -> String {
        if cf.is_null() {
            return String::new();
        }
        let mut buf = [0i8; 256];
        // SAFETY: `cf` is a non-null `CFStringRef` owned by the caller; `buf` is a valid 256-byte
        // stack buffer passed with its exact length for NUL-terminated UTF-8 extraction.
        let ok = unsafe {
            CFStringGetCString(
                cf,
                buf.as_mut_ptr(),
                buf.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
            )
        };
        if ok != 0 {
            // SAFETY: `CFStringGetCString` succeeded and NUL-terminated `buf`.
            unsafe { CStr::from_ptr(buf.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        } else {
            String::new()
        }
    }

    pub fn enumerate_music_devices() -> Vec<SynthTargetDescriptor> {
        let query = AudioComponentDescription {
            component_type: K_AUDIO_UNIT_TYPE_MUSIC_DEVICE,
            ..Default::default()
        };
        let mut out = Vec::new();
        let mut comp: AudioComponent = ptr::null_mut();
        loop {
            // SAFETY: `AudioComponentFindNext` iterates macOS registered AudioComponents safely
            // starting from NULL until it returns NULL.
            comp = unsafe { AudioComponentFindNext(comp, &query) };
            if comp.is_null() {
                break;
            }
            let mut desc = AudioComponentDescription::default();
            // SAFETY: `comp` is a valid non-null `AudioComponent` returned by `AudioComponentFindNext`.
            if unsafe { AudioComponentGetDescription(comp, &mut desc) } != 0 {
                continue;
            }
            let mut cf_name: CfStringRef = ptr::null();
            // SAFETY: `AudioComponentCopyName` writes an owned `CFStringRef` on status 0.
            let name = if unsafe { AudioComponentCopyName(comp, &mut cf_name) } == 0
                && !cf_name.is_null()
            {
                let s = cf_string_to_rust(cf_name);
                // SAFETY: `cf_name` was returned with +1 retain count by `AudioComponentCopyName`.
                unsafe { CFRelease(cf_name) };
                s
            } else {
                format!(
                    "{}:{}",
                    fourcc_to_string(desc.component_manufacturer),
                    fourcc_to_string(desc.component_sub_type)
                )
            };
            let id = format!(
                "{}:{}:{}",
                fourcc_to_string(desc.component_type),
                fourcc_to_string(desc.component_sub_type),
                fourcc_to_string(desc.component_manufacturer)
            );
            out.push(SynthTargetDescriptor {
                id,
                display_name: name,
                kind: "audiounit".to_owned(),
            });
        }
        // Put Apple's DLSMusicDevice (built-in GM sampled piano) first for instant usability.
        out.sort_by_key(|t| {
            let priority = if t.id == "aumu:dls :appl" { 0 } else { 1 };
            (priority, t.display_name.clone())
        });
        out
    }

    struct LiveAudioUnit {
        instance: AudioComponentInstance,
        sample_time: f64,
    }

    impl LiveAudioUnit {
        fn open(
            desc: AudioComponentDescription,
            sample_rate: u32,
            max_frames: u32,
        ) -> Result<Self> {
            // SAFETY: `AudioComponentFindNext` looks up the requested MusicDevice component.
            let comp = unsafe { AudioComponentFindNext(ptr::null_mut(), &desc) };
            if comp.is_null() {
                bail!("macOS AudioUnit component not found");
            }
            let mut instance: AudioComponentInstance = ptr::null_mut();
            // SAFETY: `comp` is non-null; `instance` receives the created AudioUnit handle.
            let st = unsafe { AudioComponentInstanceNew(comp, &mut instance) };
            if st != 0 || instance.is_null() {
                bail!("AudioComponentInstanceNew failed with OSStatus {st}");
            }

            let asbd = AudioStreamBasicDescription {
                sample_rate: sample_rate.max(8_000) as f64,
                format_id: K_AUDIO_FORMAT_LINEAR_PCM,
                format_flags: K_AUDIO_FORMAT_FLAG_IS_FLOAT
                    | K_AUDIO_FORMAT_FLAG_IS_PACKED
                    | K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED,
                bytes_per_packet: 4,
                frames_per_packet: 1,
                bytes_per_frame: 4,
                channels_per_frame: 2,
                bits_per_channel: 32,
                reserved: 0,
            };
            // SAFETY: Setting output bus 0 StreamFormat with an exact `AudioStreamBasicDescription`.
            let st_fmt = unsafe {
                AudioUnitSetProperty(
                    instance,
                    K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT,
                    K_AUDIO_UNIT_SCOPE_OUTPUT,
                    0,
                    (&asbd as *const AudioStreamBasicDescription).cast(),
                    std::mem::size_of::<AudioStreamBasicDescription>() as u32,
                )
            };
            if st_fmt != 0 {
                // SAFETY: Disposing initialized-failed instance prevents CoreAudio resource leak.
                unsafe { AudioComponentInstanceDispose(instance) };
                bail!("AudioUnitSetProperty(StreamFormat) failed with OSStatus {st_fmt}");
            }

            let max_f = max_frames.clamp(64, TSP_MAX_FRAMES as u32);
            // SAFETY: Setting global MaximumFramesPerSlice with a valid `u32`.
            let _ = unsafe {
                AudioUnitSetProperty(
                    instance,
                    K_AUDIO_UNIT_PROPERTY_MAX_FRAMES_PER_SLICE,
                    K_AUDIO_UNIT_SCOPE_GLOBAL,
                    0,
                    (&max_f as *const u32).cast(),
                    std::mem::size_of::<u32>() as u32,
                )
            };

            // SAFETY: Finalizing AudioUnit initialization after stream format configuration.
            let st_init = unsafe { AudioUnitInitialize(instance) };
            if st_init != 0 {
                // SAFETY: Disposing failed instance cleanly.
                unsafe { AudioComponentInstanceDispose(instance) };
                bail!("AudioUnitInitialize failed with OSStatus {st_init}");
            }

            Ok(Self {
                instance,
                sample_time: 0.0,
            })
        }

        fn send_midi(&mut self, status: u32, data1: u32, data2: u32, frame_offset: u32) {
            // SAFETY: `self.instance` is an initialized `MusicDevice` AudioUnit.
            let _ =
                unsafe { MusicDeviceMIDIEvent(self.instance, status, data1, data2, frame_offset) };
        }

        fn render(&mut self, left: &mut [f32], right: &mut [f32]) {
            let n = left.len().min(right.len());
            if n == 0 {
                return;
            }
            let byte_size = (n * std::mem::size_of::<f32>()) as u32;
            let mut buf_list = StereoAudioBufferList {
                number_buffers: 2,
                _pad: 0,
                buffers: [
                    AudioBuffer {
                        number_channels: 1,
                        data_byte_size: byte_size,
                        data: left.as_mut_ptr().cast(),
                    },
                    AudioBuffer {
                        number_channels: 1,
                        data_byte_size: byte_size,
                        data: right.as_mut_ptr().cast(),
                    },
                ],
            };
            let ts = AudioTimeStamp {
                sample_time: self.sample_time,
                flags: K_AUDIO_TIME_STAMP_SAMPLE_TIME_VALID,
                ..Default::default()
            };
            let mut action_flags: u32 = 0;
            // SAFETY: `buf_list` holds two valid writable `f32` slices of `n` samples matching our
            // non-interleaved stereo ASBD, and `self.instance` is initialized.
            let st = unsafe {
                AudioUnitRender(
                    self.instance,
                    &mut action_flags,
                    &ts,
                    0,
                    n as u32,
                    &mut buf_list,
                )
            };
            if st != 0 {
                left[..n].fill(0.0);
                right[..n].fill(0.0);
            }
            self.sample_time += n as f64;
        }
    }

    impl Drop for LiveAudioUnit {
        fn drop(&mut self) {
            // SAFETY: Paired uninitialize + dispose on owned `AudioComponentInstance`.
            unsafe {
                AudioUnitUninitialize(self.instance);
                AudioComponentInstanceDispose(self.instance);
            }
        }
    }

    pub struct MacOsAudioUnitAdapter {
        sample_rate: u32,
        max_frames: usize,
        active_target_id: String,
        unit: Option<LiveAudioUnit>,
    }

    impl MacOsAudioUnitAdapter {
        pub fn new() -> Self {
            Self {
                sample_rate: 44_100,
                max_frames: TSP_MAX_FRAMES,
                active_target_id: "aumu:dls :appl".to_owned(),
                unit: None,
            }
        }

        fn open_target(&mut self, id: &str) -> Result<String> {
            let desc = parse_au_target_id(id)?;
            let unit = LiveAudioUnit::open(desc, self.sample_rate, self.max_frames as u32)?;
            self.unit = Some(unit);
            self.active_target_id = id.to_owned();
            let label = enumerate_music_devices()
                .into_iter()
                .find(|t| t.id == id)
                .map(|t| t.display_name)
                .unwrap_or_else(|| id.to_owned());
            Ok(label)
        }
    }

    impl TspSynthEngine for MacOsAudioUnitAdapter {
        fn info(&self) -> AdapterInfo {
            AdapterInfo {
                adapter_id: "macos-au".to_owned(),
                display_name: "macOS AudioUnit".to_owned(),
                supports_offline_render: true,
                supports_editor_gui: false,
                file_extensions: Vec::new(),
            }
        }

        fn list_targets(&mut self) -> Vec<SynthTargetDescriptor> {
            enumerate_music_devices()
        }

        fn configure(&mut self, sample_rate: u32, max_frames: usize) -> Result<()> {
            self.sample_rate = sample_rate.max(8_000);
            self.max_frames = max_frames.clamp(64, TSP_MAX_FRAMES);
            let default_id = self.active_target_id.clone();
            let _ = self.open_target(&default_id);
            Ok(())
        }

        fn load_target(&mut self, target: &str) -> Result<String> {
            self.open_target(target)
        }

        fn handle_event(&mut self, ev: &TspMidiEvent) {
            let Some(unit) = self.unit.as_mut() else {
                return;
            };
            let ch = (ev.channel & 0x0F) as u32;
            let off = ev.frame_offset as u32;
            match ev.kind {
                TSP_EV_NOTE_ON => unit.send_midi(0x90 | ch, ev.data1 as u32, ev.data2 as u32, off),
                TSP_EV_NOTE_OFF => unit.send_midi(0x80 | ch, ev.data1 as u32, 0, off),
                TSP_EV_CONTROL_CHANGE => {
                    unit.send_midi(0xB0 | ch, ev.data1 as u32, ev.data2 as u32, off);
                }
                TSP_EV_PROGRAM_CHANGE => unit.send_midi(0xC0 | ch, ev.data1 as u32, 0, off),
                TSP_EV_ALL_NOTES_OFF => self.all_notes_off(),
                _ => {}
            }
        }

        fn render_segment(&mut self, left: &mut [f32], right: &mut [f32]) {
            if let Some(unit) = self.unit.as_mut() {
                unit.render(left, right);
            }
        }

        fn all_notes_off(&mut self) {
            if let Some(unit) = self.unit.as_mut() {
                for ch in 0..16u32 {
                    unit.send_midi(0xB0 | ch, 64, 0, 0);
                    unit.send_midi(0xB0 | ch, 123, 0, 0);
                }
            }
        }

        /// Native sample-accurate AudioUnit dispatch: queues all events directly with their exact
        /// `inOffsetSampleFrame` before a single `AudioUnitRender` call for maximum efficiency.
        fn process_block(&mut self, events: &[TspMidiEvent], left: &mut [f32], right: &mut [f32]) {
            let n = left.len().min(right.len());
            for ev in events {
                let mut clamped = *ev;
                clamped.frame_offset = (ev.frame_offset as usize).min(n.saturating_sub(1)) as u16;
                self.handle_event(&clamped);
            }
            self.render_segment(&mut left[..n], &mut right[..n]);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn macos_dls_music_device_enumerates_and_renders_real_piano_audio() {
            assert_eq!(std::mem::size_of::<AudioBuffer>(), 16);
            assert_eq!(std::mem::size_of::<StereoAudioBufferList>(), 40);
            assert_eq!(std::mem::size_of::<AudioTimeStamp>(), 64);

            let targets = enumerate_music_devices();
            assert!(
                targets.iter().any(|t| t.id == "aumu:dls :appl"),
                "expected built-in Apple DLSMusicDevice, found: {targets:?}"
            );

            // Headless GitHub Actions macOS VMs lack an initialized CoreAudio HAL session,
            // so `AudioUnitInitialize` on Apple's DLSMusicDevice can hang indefinitely in IPC.
            // Run live synthesis with a bounded timeout on CI while keeping full synthesis
            // strictly enforced on real macOS workstations.
            let is_ci = std::env::var_os("GITHUB_ACTIONS").is_some();
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut adapter = MacOsAudioUnitAdapter::new();
                let res = adapter
                    .configure(44_100, 1024)
                    .and_then(|()| adapter.load_target("aumu:dls :appl"))
                    .map(|loaded| {
                        let mut l = vec![0.0f32; 1024];
                        let mut r = vec![0.0f32; 1024];
                        adapter.process_block(
                            &[
                                TspMidiEvent::program_change(0, 0, 0),
                                TspMidiEvent::note_on(0, 0, 60, 110),
                                TspMidiEvent::note_on(0, 0, 64, 100),
                                TspMidiEvent::note_on(0, 0, 67, 105),
                            ],
                            &mut l,
                            &mut r,
                        );
                        let mut peak = l.iter().chain(&r).fold(0.0f32, |a, &b| a.max(b.abs()));
                        for _ in 0..4 {
                            adapter.process_block(&[], &mut l, &mut r);
                            peak = l.iter().chain(&r).fold(peak, |a, &b| a.max(b.abs()));
                        }
                        (loaded, peak)
                    });
                let _ = tx.send(res);
            });

            let timeout = std::time::Duration::from_secs(if is_ci { 4 } else { 15 });
            match rx.recv_timeout(timeout) {
                Ok(Ok((loaded, peak))) => {
                    assert!(loaded.contains("DLS"), "unexpected name: {loaded}");
                    assert!(
                        peak > 0.02,
                        "expected real CoreAudio DLSMusicDevice PCM > 0.02, got {peak}"
                    );
                }
                Ok(Err(err)) if is_ci => {
                    eprintln!("skipping live DLSMusicDevice render on headless CI: {err}");
                }
                Err(_) if is_ci => {
                    eprintln!(
                        "skipping live DLSMusicDevice render on headless CI (CoreAudio IPC timeout)"
                    );
                }
                Ok(Err(err)) => panic!("DLSMusicDevice load/render failed: {err}"),
                Err(err) => panic!("DLSMusicDevice render timed out: {err}"),
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod stub_au {
    use anyhow::{bail, Result};
    use tsp_sdk::{AdapterInfo, TspMidiEvent, TspSynthEngine};

    pub struct NonMacStub;
    impl TspSynthEngine for NonMacStub {
        fn info(&self) -> AdapterInfo {
            AdapterInfo {
                adapter_id: "macos-au".to_owned(),
                display_name: "macOS AudioUnit (macOS only)".to_owned(),
                supports_offline_render: false,
                supports_editor_gui: false,
                file_extensions: Vec::new(),
            }
        }
        fn configure(&mut self, _: u32, _: usize) -> Result<()> {
            Ok(())
        }
        fn load_target(&mut self, _: &str) -> Result<String> {
            bail!("AudioUnit hosting is only available on macOS")
        }
        fn handle_event(&mut self, _: &TspMidiEvent) {}
        fn render_segment(&mut self, left: &mut [f32], right: &mut [f32]) {
            left.fill(0.0);
            right.fill(0.0);
        }
        fn all_notes_off(&mut self) {}
    }
}

fn main() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let mut adapter = macos_au::MacOsAudioUnitAdapter::new();
        run_stdio_loop(&mut adapter)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut adapter = stub_au::NonMacStub;
        run_stdio_loop(&mut adapter)
    }
}
