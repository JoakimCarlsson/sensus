//! Plays sound with the wave functions of Windows.

use crate::pieces::{Device, PIECES, Speaker, length};
use crate::sink::{Silent, Sink};
use std::ffi::c_void;
use std::ptr::null_mut;

/// What samples are like.
#[repr(C, packed)]
struct Format {
    /// The kind of numbers.
    kind: u16,
    /// The number of channels.
    channels: u16,
    /// Samples in a second.
    rate: u32,
    /// Bytes in a second.
    speed: u32,
    /// Bytes of a sample of all channels.
    frame: u16,
    /// Bits of a sample.
    bits: u16,
    /// Bytes that follow.
    more: u16,
}

/// A piece of sound as the system knows it.
#[repr(C)]
struct Header {
    /// The samples.
    data: *mut f32,
    /// Their number of bytes.
    length: u32,
    /// How many were recorded.
    recorded: u32,
    /// A value for the program.
    own: usize,
    /// What happened to it.
    flags: u32,
    /// How often it is played.
    loops: u32,
    /// Two values for the system.
    system: [usize; 2],
}

#[link(name = "winmm")]
unsafe extern "system" {
    fn waveOutGetNumDevs() -> u32;
    fn waveOutOpen(
        out: *mut *mut c_void,
        device: u32,
        format: *const Format,
        callback: usize,
        own: usize,
        flags: u32,
    ) -> u32;
    fn waveOutPrepareHeader(device: *mut c_void, header: *mut Header, size: u32) -> u32;
    fn waveOutUnprepareHeader(device: *mut c_void, header: *mut Header, size: u32) -> u32;
    fn waveOutWrite(device: *mut c_void, header: *mut Header, size: u32) -> u32;
    fn waveOutReset(device: *mut c_void) -> u32;
    fn waveOutClose(device: *mut c_void) -> u32;
}

const ANY_DEVICE: u32 = u32::MAX;
const FLOATS: u16 = 3;
const DONE: u32 = 1;
const HEADER_SIZE: u32 = size_of::<Header>() as u32;

/// An open device.
struct Wave {
    /// What the system calls it.
    device: *mut c_void,
    /// The pieces, which stay where they are as the system writes to them.
    headers: Box<[Header; PIECES]>,
    /// Room for the samples of all pieces.
    _samples: Vec<f32>,
}

unsafe impl Send for Wave {}

impl Wave {
    /// Opens the usual device. Returns nothing if there is none or it cannot
    /// play this.
    fn open(rate: u32, channels: usize) -> Option<Wave> {
        let frame = channels as u16 * 4;
        let format = Format {
            kind: FLOATS,
            channels: channels as u16,
            rate,
            speed: rate * u32::from(frame),
            frame,
            bits: 32,
            more: 0,
        };
        let mut device = null_mut();
        if unsafe { waveOutOpen(&mut device, ANY_DEVICE, &format, 0, 0, 0) } != 0 {
            return None;
        }
        let size = length(rate) * channels;
        let mut samples = vec![0.0; size * PIECES];
        let start = samples.as_mut_ptr();
        let mut headers = Box::new(std::array::from_fn(|piece| Header {
            data: unsafe { start.add(piece * size) },
            length: size as u32 * 4,
            recorded: 0,
            own: 0,
            flags: 0,
            loops: 0,
            system: [0; 2],
        }));
        for header in headers.iter_mut() {
            unsafe { waveOutPrepareHeader(device, header, HEADER_SIZE) };
            header.flags |= DONE;
        }
        Some(Wave {
            device,
            headers,
            _samples: samples,
        })
    }
}

impl Device for Wave {
    fn is_free(&self, piece: usize) -> bool {
        let flags = &raw const self.headers[piece].flags;
        unsafe { flags.read_volatile() & DONE != 0 }
    }

    fn play(&mut self, piece: usize, samples: &[f32]) -> bool {
        let header = &mut self.headers[piece];
        header.length = samples.len() as u32 * 4;
        header.flags &= !DONE;
        unsafe {
            header.data.copy_from(samples.as_ptr(), samples.len());
            waveOutWrite(self.device, header, HEADER_SIZE) == 0
        }
    }
}

impl Drop for Wave {
    fn drop(&mut self) {
        unsafe {
            waveOutReset(self.device);
            for header in self.headers.iter_mut() {
                waveOutUnprepareHeader(self.device, header, HEADER_SIZE);
            }
            waveOutClose(self.device);
        }
    }
}

/// Reports whether there is something to play sound with.
pub fn is_there() -> bool {
    unsafe { waveOutGetNumDevs() > 0 }
}

/// Makes a sink that plays through the usual device, or nothing when there is
/// none or it cannot play this.
pub fn open(rate: u32, channels: usize) -> Box<dyn Sink> {
    match Wave::open(rate, channels) {
        Some(device) => Box::new(Speaker::new(rate, channels, device)),
        None => Box::new(Silent::new(rate, channels)),
    }
}
