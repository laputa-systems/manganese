//! Direct playback on a selected Linux ALSA PCM node.

use crate::cli::PlaybackDevice;
use rustix::ioctl::{NoArg, Opcode, Updater, ioctl, opcode};
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};
use web_protocol::AUDIO_BYTES;

const CHANNELS: u32 = 2;
const RATE: u32 = 48_000;
const FRAME_BYTES: usize = 4;
const PERIOD: u32 = 960;
const BUFFER: u32 = PERIOD * 8;

// Linux sound/asound.h, LP64. The first three masks select access, format and subformat.
// Intervals 8 through 19 describe the sample, frame, period and buffer geometry.
#[repr(C)]
struct Hardware {
    flags: u32,
    masks: [[u32; 8]; 8],
    intervals: [[u32; 3]; 21],
    requested: u32,
    changed: u32,
    info: u32,
    msbits: u32,
    rate_num: u32,
    rate_den: u32,
    fifo_size: u64,
    sync: [u8; 16],
    reserved: [u8; 48],
}

#[repr(C)]
struct Software {
    timestamp: i32,
    period_step: u32,
    sleep_min: u32,
    avail_min: u64,
    transfer_align: u64,
    start_threshold: u64,
    stop_threshold: u64,
    silence_threshold: u64,
    silence_size: u64,
    boundary: u64,
    protocol: u32,
    timestamp_type: u32,
    reserved: [u8; 56],
}

const _: () = {
    assert!(size_of::<Hardware>() == 608);
    assert!(std::mem::offset_of!(Hardware, intervals) == 260);
    assert!(std::mem::offset_of!(Hardware, requested) == 512);
    assert!(size_of::<Software>() == 136);
    assert!(std::mem::offset_of!(Software, start_threshold) == 32);
    assert!(AUDIO_BYTES == 480 * FRAME_BYTES);
};

const HW_PARAMS: Opcode = opcode::read_write::<Hardware>(b'A', 0x11);
const SW_PARAMS: Opcode = opcode::read_write::<Software>(b'A', 0x13);
const PREPARE: Opcode = opcode::none(b'A', 0x40);

fn prepare(file: &File) -> io::Result<()> {
    // SAFETY: The playback file accepts SNDRV_PCM_IOCTL_PREPARE without an argument.
    unsafe { ioctl(file, NoArg::<PREPARE>::new()) }?;
    Ok(())
}

fn open(device: PlaybackDevice) -> io::Result<File> {
    let path = format!("/dev/snd/pcmC{}D{}p", device.card, device.device);
    let file = OpenOptions::new().write(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)?;
    let mut hw = Hardware {
        flags: 0, masks: [[0; 8]; 8], intervals: [[0; 3]; 21],
        requested: u32::MAX, changed: 0, info: u32::MAX, msbits: 0,
        rate_num: 0, rate_den: 0, fifo_size: 0, sync: [0; 16], reserved: [0; 48],
    };
    hw.masks[0][0] = 1 << 3; // SNDRV_PCM_ACCESS_RW_INTERLEAVED
    hw.masks[1][0] = 1 << 2; // SNDRV_PCM_FORMAT_S16_LE
    hw.masks[2][0] = 1;
    hw.intervals[..12].fill([0, u32::MAX, 0]);
    for (index, value) in [(10, CHANNELS), (11, RATE), (13, PERIOD), (17, BUFFER)] {
        hw.intervals[index - 8] = [value, value, 4]; // snd_interval.integer
    }
    // SAFETY: SNDRV_PCM_IOCTL_HW_PARAMS reads and updates one LP64 snd_pcm_hw_params.
    unsafe { ioctl(&file, Updater::<HW_PARAMS, _>::new(&mut hw)) }?;
    if hw.intervals[1][0] != 32 || hw.intervals[2][0] != CHANNELS || hw.intervals[3][0] != RATE {
        return Err(io::Error::other("ALSA returned incompatible stereo PCM parameters"));
    }
    let mut sw = Software {
        timestamp: 0, period_step: 1, sleep_min: 0, avail_min: u64::from(PERIOD), transfer_align: 1,
        start_threshold: u64::from(PERIOD * 2), stop_threshold: u64::from(BUFFER),
        silence_threshold: 0, silence_size: 0, boundary: 0, protocol: 0, timestamp_type: 0, reserved: [0; 56],
    };
    // SAFETY: SNDRV_PCM_IOCTL_SW_PARAMS reads and updates one LP64 snd_pcm_sw_params.
    unsafe { ioctl(&file, Updater::<SW_PARAMS, _>::new(&mut sw)) }?;
    prepare(&file)?;
    Ok(file)
}

struct Stream {
    file: File,
    loader: String,
    audible: Instant,
    pending: Vec<u8>,
}

impl Stream {
    fn submit(&mut self, block: &[u8; AUDIO_BYTES]) -> io::Result<()> {
        // Keep at most one prior block of latency if the hardware clock falls behind.
        if self.pending.len() > AUDIO_BYTES {
            self.pending.drain(..self.pending.len() - AUDIO_BYTES);
        }
        self.pending.extend_from_slice(block);
        let mut written = self.file.write(&self.pending);
        if matches!(&written, Err(error) if error.raw_os_error() == Some(libc::EPIPE)) {
            prepare(&self.file)?;
            written = self.file.write(&self.pending);
        }
        match written {
            Ok(n) if n > 0 && n.is_multiple_of(FRAME_BYTES) => { self.pending.drain(..n); }
            Ok(_) => return Err(io::Error::other("incomplete ALSA frame")),
            Err(error) if matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
            Err(error) => return Err(error),
        }
        Ok(())
    }
}

pub(super) struct Output {
    device: PlaybackDevice,
    stream: Option<Stream>,
}

impl Output {
    pub(super) fn new(device: PlaybackDevice) -> Self {
        Self { device, stream: None }
    }

    pub(super) fn update(&mut self, loader: Option<&str>, block: Option<&[u8; AUDIO_BYTES]>) -> io::Result<()> {
        if self.stream.as_ref().is_some_and(|s|
            Some(s.loader.as_str()) != loader || s.audible.elapsed() >= Duration::from_millis(250))
        {
            self.stream = None;
        }
        let (Some(loader), Some(block)) = (loader, block) else { return Ok(()); };
        let audible = block.iter().any(|sample| *sample != 0);
        if self.stream.is_none() && audible {
            self.stream = Some(Stream {
                file: open(self.device)?, loader: loader.into(), audible: Instant::now(),
                pending: Vec::with_capacity(2 * AUDIO_BYTES),
            });
        }
        if let Some(stream) = self.stream.as_mut() {
            if audible { stream.audible = Instant::now(); }
            stream.submit(block)?;
        }
        Ok(())
    }
}
