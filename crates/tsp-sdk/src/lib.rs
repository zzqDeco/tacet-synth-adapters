//! Standalone Tacet Synth Protocol (`TSP v1`) Guest SDK.
//!
//! Matches Tacet's `tacet-synth-protocol` wire specification byte-for-byte with zero dependency
//! on the Tacet source repository:
//! - Control plane: UTF-8 NDJSON over `stdin` / `stdout` (diagnostics on `stderr`).
//! - Data plane: file-backed `mmap` (`TspSharedBlock`, `36,896` bytes `#[repr(C)]`) carrying
//!   sample-accurate `TspMidiEvent`s (`8` bytes) and stereo planar `f32` PCM buffers.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;

use anyhow::{bail, Context, Result};
use memmap2::{MmapMut, MmapOptions};
use serde::{Deserialize, Serialize};

pub const TSP_MAGIC: u32 = 0x5453_5031; // "TSP1"
pub const TSP_PROTOCOL_VERSION: u32 = 1;
pub const TSP_MAX_FRAMES: usize = 4096;
pub const TSP_MAX_EVENTS: usize = 512;

pub const TSP_EV_NOTE_ON: u8 = 1;
pub const TSP_EV_NOTE_OFF: u8 = 2;
pub const TSP_EV_CONTROL_CHANGE: u8 = 3;
pub const TSP_EV_PROGRAM_CHANGE: u8 = 4;
pub const TSP_EV_ALL_NOTES_OFF: u8 = 5;

pub const TSP_FLAG_OFFLINE: u32 = 1 << 0;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TspMidiEvent {
    pub frame_offset: u16,
    pub kind: u8,
    pub channel: u8,
    pub data1: u8,
    pub data2: u8,
    pub _pad: u16,
}

impl TspMidiEvent {
    pub const fn note_on(frame_offset: u16, channel: u8, midi: u8, velocity: u8) -> Self {
        Self {
            frame_offset,
            kind: TSP_EV_NOTE_ON,
            channel: channel & 0x0F,
            data1: midi & 0x7F,
            data2: velocity & 0x7F,
            _pad: 0,
        }
    }

    pub const fn note_off(frame_offset: u16, channel: u8, midi: u8) -> Self {
        Self {
            frame_offset,
            kind: TSP_EV_NOTE_OFF,
            channel: channel & 0x0F,
            data1: midi & 0x7F,
            data2: 0,
            _pad: 0,
        }
    }

    pub const fn control_change(frame_offset: u16, channel: u8, controller: u8, value: u8) -> Self {
        Self {
            frame_offset,
            kind: TSP_EV_CONTROL_CHANGE,
            channel: channel & 0x0F,
            data1: controller & 0x7F,
            data2: value & 0x7F,
            _pad: 0,
        }
    }

    pub const fn program_change(frame_offset: u16, channel: u8, program: u8) -> Self {
        Self {
            frame_offset,
            kind: TSP_EV_PROGRAM_CHANGE,
            channel: channel & 0x0F,
            data1: program & 0x7F,
            data2: 0,
            _pad: 0,
        }
    }

    pub const fn all_notes_off(frame_offset: u16) -> Self {
        Self {
            frame_offset,
            kind: TSP_EV_ALL_NOTES_OFF,
            channel: 0,
            data1: 0,
            data2: 0,
            _pad: 0,
        }
    }
}

#[repr(C)]
pub struct TspSharedBlock {
    pub magic: u32,
    pub version: u32,
    pub sample_rate: u32,
    pub frames: u32,
    pub event_count: u32,
    pub flags: u32,
    pub seq: u64,
    pub events: [TspMidiEvent; TSP_MAX_EVENTS],
    pub left: [f32; TSP_MAX_FRAMES],
    pub right: [f32; TSP_MAX_FRAMES],
}

pub struct TspSharedMemory {
    mmap: MmapMut,
    _file: File,
}

impl TspSharedMemory {
    pub fn open_guest(path: &Path) -> Result<Self> {
        let size = std::mem::size_of::<TspSharedBlock>();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .with_context(|| format!("failed to open TSP shm {}", path.display()))?;
        let meta = file.metadata()?;
        if (meta.len() as usize) < size {
            bail!(
                "TSP shm file {} too small ({} < {size})",
                path.display(),
                meta.len()
            );
        }
        // SAFETY: `file` is sized to at least `size_of::<TspSharedBlock>()`, and host/guest
        // access is strictly serialized by the NDJSON `ProcessBlock` -> `BlockReady` turn-taking.
        let mmap = unsafe {
            MmapOptions::new()
                .len(size)
                .map_mut(&file)
                .context("failed to mmap TSP shared block")?
        };
        let shm = Self { mmap, _file: file };
        let blk = shm.block();
        if blk.magic != TSP_MAGIC || blk.version != TSP_PROTOCOL_VERSION {
            bail!(
                "invalid TSP shm header (magic=0x{:08x}, version={})",
                blk.magic,
                blk.version
            );
        }
        Ok(shm)
    }

    pub fn block(&self) -> &TspSharedBlock {
        let ptr = self.mmap.as_ptr();
        debug_assert!(self.mmap.len() >= std::mem::size_of::<TspSharedBlock>());
        debug_assert!((ptr as usize).is_multiple_of(std::mem::align_of::<TspSharedBlock>()));
        // SAFETY: `mmap` is page-aligned and sized to `size_of::<TspSharedBlock>()`.
        unsafe { &*(ptr as *const TspSharedBlock) }
    }

    pub fn block_mut(&mut self) -> &mut TspSharedBlock {
        let ptr = self.mmap.as_mut_ptr();
        debug_assert!(self.mmap.len() >= std::mem::size_of::<TspSharedBlock>());
        debug_assert!((ptr as usize).is_multiple_of(std::mem::align_of::<TspSharedBlock>()));
        // SAFETY: `mmap` is exclusively borrowed mutably, page-aligned, and sized to
        // `size_of::<TspSharedBlock>()`.
        unsafe { &mut *(ptr as *mut TspSharedBlock) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SynthTargetDescriptor {
    pub id: String,
    pub display_name: String,
    #[serde(default)]
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HostRequest {
    Handshake {
        protocol_version: u32,
    },
    ListTargets,
    Configure {
        sample_rate: u32,
        max_frames: u32,
        shm_path: String,
    },
    LoadTarget {
        target: String,
    },
    ProcessBlock {
        frames: u32,
        event_count: u32,
        seq: u64,
    },
    AllNotesOff,
    OpenEditor,
    CloseEditor,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AdapterResponse {
    Handshake {
        protocol_version: u32,
        adapter_id: String,
        display_name: String,
        #[serde(default)]
        supports_offline_render: bool,
        #[serde(default)]
        supports_editor_gui: bool,
        #[serde(default)]
        file_extensions: Vec<String>,
    },
    Targets {
        targets: Vec<SynthTargetDescriptor>,
    },
    Configured,
    TargetLoaded {
        display_name: String,
    },
    BlockReady {
        frames: u32,
        seq: u64,
    },
    Ok,
    Error {
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub adapter_id: String,
    pub display_name: String,
    pub supports_offline_render: bool,
    pub supports_editor_gui: bool,
    pub file_extensions: Vec<String>,
}

/// Core trait implemented by external synthesizer adapters.
pub trait TspSynthEngine {
    fn info(&self) -> AdapterInfo;
    fn list_targets(&mut self) -> Vec<SynthTargetDescriptor> {
        Vec::new()
    }
    fn configure(&mut self, sample_rate: u32, max_frames: usize) -> Result<()>;
    fn load_target(&mut self, target: &str) -> Result<String>;
    fn handle_event(&mut self, ev: &TspMidiEvent);
    fn render_segment(&mut self, left: &mut [f32], right: &mut [f32]);
    fn all_notes_off(&mut self);

    /// Override to handle native sample-offset scheduling directly (e.g. macOS AudioUnit
    /// `MusicDeviceMIDIEvent` `inOffsetSampleFrame`) instead of sub-block slicing.
    fn process_block(&mut self, events: &[TspMidiEvent], left: &mut [f32], right: &mut [f32]) {
        render_sample_accurate(self, events, left, right);
    }
}

/// Default sample-accurate sub-block event slicer splitting `[0..frames]` at each `frame_offset`.
pub fn render_sample_accurate<E: TspSynthEngine + ?Sized>(
    engine: &mut E,
    events: &[TspMidiEvent],
    left: &mut [f32],
    right: &mut [f32],
) {
    let total = left.len().min(right.len());
    if total == 0 {
        return;
    }
    if events.is_empty() {
        engine.render_segment(&mut left[..total], &mut right[..total]);
        return;
    }
    let mut sorted = events.to_vec();
    sorted.sort_by_key(|e| e.frame_offset);

    let mut cursor = 0usize;
    let mut ev_idx = 0usize;
    while cursor < total {
        while ev_idx < sorted.len() && (sorted[ev_idx].frame_offset as usize).min(total) <= cursor {
            engine.handle_event(&sorted[ev_idx]);
            ev_idx += 1;
        }
        let next_pos = sorted
            .get(ev_idx)
            .map(|e| (e.frame_offset as usize).min(total))
            .unwrap_or(total);
        let seg_end = next_pos.max(cursor + 1).min(total);
        if seg_end > cursor {
            engine.render_segment(&mut left[cursor..seg_end], &mut right[cursor..seg_end]);
            cursor = seg_end;
        }
    }
    while ev_idx < sorted.len() {
        engine.handle_event(&sorted[ev_idx]);
        ev_idx += 1;
    }
}

/// Runs the blocking `TSP v1` NDJSON + `mmap` shared-memory adapter loop on `stdin`/`stdout`.
pub fn run_stdio_loop<E: TspSynthEngine>(engine: &mut E) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    let mut shm: Option<TspSharedMemory> = None;
    let mut ev_scratch = Vec::with_capacity(TSP_MAX_EVENTS);

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: HostRequest = match serde_json::from_str(trimmed) {
            Ok(r) => r,
            Err(err) => {
                write_response(
                    &mut writer,
                    &AdapterResponse::Error {
                        message: format!("invalid request JSON: {err}"),
                    },
                )?;
                continue;
            }
        };

        let mut should_exit = false;
        let resp = match req {
            HostRequest::Handshake { protocol_version } => {
                if protocol_version != TSP_PROTOCOL_VERSION {
                    AdapterResponse::Error {
                        message: format!(
                            "unsupported protocol version {protocol_version} (expected {TSP_PROTOCOL_VERSION})"
                        ),
                    }
                } else {
                    let info = engine.info();
                    AdapterResponse::Handshake {
                        protocol_version: TSP_PROTOCOL_VERSION,
                        adapter_id: info.adapter_id,
                        display_name: info.display_name,
                        supports_offline_render: info.supports_offline_render,
                        supports_editor_gui: info.supports_editor_gui,
                        file_extensions: info.file_extensions,
                    }
                }
            }
            HostRequest::ListTargets => AdapterResponse::Targets {
                targets: engine.list_targets(),
            },
            HostRequest::Configure {
                sample_rate,
                max_frames,
                shm_path,
            } => match TspSharedMemory::open_guest(Path::new(&shm_path)).and_then(|opened| {
                engine.configure(sample_rate, (max_frames as usize).min(TSP_MAX_FRAMES))?;
                Ok(opened)
            }) {
                Ok(opened) => {
                    shm = Some(opened);
                    AdapterResponse::Configured
                }
                Err(err) => AdapterResponse::Error {
                    message: err.to_string(),
                },
            },
            HostRequest::LoadTarget { target } => match engine.load_target(&target) {
                Ok(display_name) => AdapterResponse::TargetLoaded { display_name },
                Err(err) => AdapterResponse::Error {
                    message: err.to_string(),
                },
            },
            HostRequest::ProcessBlock {
                frames,
                event_count,
                seq,
            } => {
                if let Some(mem) = shm.as_mut() {
                    let n_frames = (frames as usize).min(TSP_MAX_FRAMES);
                    let n_events = (event_count as usize).min(TSP_MAX_EVENTS);
                    let blk = mem.block_mut();
                    ev_scratch.clear();
                    ev_scratch.extend_from_slice(&blk.events[..n_events]);
                    blk.left[..n_frames].fill(0.0);
                    blk.right[..n_frames].fill(0.0);
                    engine.process_block(
                        &ev_scratch,
                        &mut blk.left[..n_frames],
                        &mut blk.right[..n_frames],
                    );
                    AdapterResponse::BlockReady {
                        frames: n_frames as u32,
                        seq,
                    }
                } else {
                    AdapterResponse::Error {
                        message: "adapter not configured before process_block".to_owned(),
                    }
                }
            }
            HostRequest::AllNotesOff => {
                engine.all_notes_off();
                AdapterResponse::Ok
            }
            HostRequest::OpenEditor | HostRequest::CloseEditor => AdapterResponse::Error {
                message: "adapter does not expose a native editor GUI".to_owned(),
            },
            HostRequest::Shutdown => {
                should_exit = true;
                AdapterResponse::Ok
            }
        };

        write_response(&mut writer, &resp)?;
        if should_exit {
            break;
        }
    }
    Ok(())
}

fn write_response<W: Write>(writer: &mut W, resp: &AdapterResponse) -> Result<()> {
    let mut s = serde_json::to_string(resp)?;
    s.push('\n');
    writer.write_all(s.as_bytes())?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_struct_sizes_match_tacet_tsp_v1() {
        assert_eq!(std::mem::size_of::<TspMidiEvent>(), 8);
        assert_eq!(std::mem::size_of::<TspSharedBlock>(), 36_896);
    }
}
