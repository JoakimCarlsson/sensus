//! Plays sound with the audio queues of macOS.

use crate::pieces::{Device, PIECES, Speaker, length};
use crate::sink::{Silent, Sink};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};

/// What samples are like.
#[repr(C)]
struct Format {
    /// Samples in a second.
    rate: f64,
    /// How they are coded.
    kind: u32,
    /// What the numbers are like.
    flags: u32,
    /// Bytes, samples and again bytes that belong together.
    sizes: [u32; 3],
    /// The number of channels.
    channels: u32,
    /// Bits of a sample.
    bits: u32,
    /// Nothing.
    rest: u32,
}

/// A piece of sound as the system knows it.
#[repr(C)]
struct Buffer {
    /// How many bytes there is room for.
    capacity: u32,
    /// The samples.
    data: *mut f32,
    /// How many bytes are used.
    length: u32,
    /// Whether it is free, which is not looked at by the system.
    is_free: *const AtomicBool,
}

/// Tells that a piece was played.
type Callback = extern "C" fn(*mut c_void, *mut c_void, *mut Buffer);

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioQueueNewOutput(
        format: *const Format,
        callback: Callback,
        own: *mut c_void,
        run_loop: *const c_void,
        mode: *const c_void,
        flags: u32,
        out: *mut *mut c_void,
    ) -> i32;
    fn AudioQueueAllocateBuffer(queue: *mut c_void, size: u32, out: *mut *mut Buffer) -> i32;
    fn AudioQueueEnqueueBuffer(
        queue: *mut c_void,
        buffer: *mut Buffer,
        count: u32,
        packets: *const c_void,
    ) -> i32;
    fn AudioQueueStart(queue: *mut c_void, time: *const c_void) -> i32;
    fn AudioQueueDispose(queue: *mut c_void, is_now: u8) -> i32;
}

/// Samples without any coding: `lpcm`.
const PLAIN: u32 = 0x6c70_636d;
/// Floats without gaps.
const PACKED_FLOATS: u32 = 1 | 8;

/// Notes that a piece was played. Runs on a thread of the system.
extern "C" fn played(_: *mut c_void, _: *mut c_void, buffer: *mut Buffer) {
    unsafe { (*(*buffer).is_free).store(true, Ordering::Release) };
}

/// A running queue.
struct Queue {
    /// What the system calls it.
    queue: *mut c_void,
    /// The pieces, which belong to it.
    buffers: [*mut Buffer; PIECES],
    /// Which pieces are free.
    free: Box<[AtomicBool; PIECES]>,
}

unsafe impl Send for Queue {}

impl Queue {
    /// Starts a queue for the usual device. Returns nothing if there is none or
    /// it cannot play this.
    fn open(rate: u32, channels: usize) -> Option<Queue> {
        let frame = channels as u32 * 4;
        let format = Format {
            rate: rate.into(),
            kind: PLAIN,
            flags: PACKED_FLOATS,
            sizes: [frame, 1, frame],
            channels: channels as u32,
            bits: 32,
            rest: 0,
        };
        let mut queue = null_mut();
        let made = unsafe {
            AudioQueueNewOutput(&format, played, null_mut(), null(), null(), 0, &mut queue)
        };
        if made != 0 {
            return None;
        }
        let mut own = Queue {
            queue,
            buffers: [null_mut(); PIECES],
            free: Box::new(std::array::from_fn(|_| AtomicBool::new(true))),
        };
        let size = length(rate) as u32 * frame;
        for (buffer, free) in own.buffers.iter_mut().zip(own.free.iter()) {
            unsafe {
                if AudioQueueAllocateBuffer(queue, size, buffer) != 0 {
                    return None;
                }
                (**buffer).is_free = free;
            }
        }
        (unsafe { AudioQueueStart(queue, null()) } == 0).then_some(own)
    }
}

impl Device for Queue {
    fn is_free(&self, piece: usize) -> bool {
        self.free[piece].load(Ordering::Acquire)
    }

    fn play(&mut self, piece: usize, samples: &[f32]) -> bool {
        self.free[piece].store(false, Ordering::Release);
        let buffer = self.buffers[piece];
        unsafe {
            (*buffer).data.copy_from(samples.as_ptr(), samples.len());
            (*buffer).length = samples.len() as u32 * 4;
            AudioQueueEnqueueBuffer(self.queue, buffer, 0, null()) == 0
        }
    }
}

impl Drop for Queue {
    fn drop(&mut self) {
        unsafe { AudioQueueDispose(self.queue, 1) };
    }
}

/// Reports whether there is something to play sound with.
pub fn is_there() -> bool {
    Queue::open(48_000, 2).is_some()
}

/// Makes a sink that plays through the usual device, or nothing when there is
/// none or it cannot play this.
pub fn open(rate: u32, channels: usize) -> Box<dyn Sink> {
    match Queue::open(rate, channels) {
        Some(device) => Box::new(Speaker::new(rate, channels, device)),
        None => Box::new(Silent::new(rate, channels)),
    }
}
