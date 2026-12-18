//! Running a render callback on a device's realtime IO thread.

use std::{ffi::c_void, ptr::NonNull, slice};

use anyhow::{Result, bail, ensure};
use objc2_core_audio::{
    AudioDeviceCreateIOProcID, AudioDeviceDestroyIOProcID, AudioDeviceIOProcID, AudioDeviceStart,
    AudioDeviceStop, AudioObjectGetPropertyData, AudioObjectGetPropertyDataSize, AudioObjectID,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData, kAudioDevicePropertyIOProcStreamUsage,
    kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeInput,
};
use objc2_core_audio_types::{AudioBuffer, AudioBufferList, AudioTimeStamp};

use crate::process_tap::TapOutputDevice;

/// Most channels a frame can carry. Wider devices get silence on the extra channels.
pub const MAX_CHANNELS: usize = 8;
/// Process taps are created as stereo mixes.
const TAP_CHANNEL_COUNT: usize = 2;

/// Called on the realtime thread once per IO cycle.
///
/// Implementations must not allocate, lock, log, or block.
pub trait FrameProcessor: Send + 'static {
    /// `frame` holds one sample per output channel, already filled from the input.
    fn process_frame(&mut self, frame: &mut [f32]);

    /// Called after the last frame of each IO cycle.
    ///
    /// `starved_frame_count` is how many frames of this cycle had no input
    /// and went out as silence, which is heard as a click or a dropout.
    fn finish_cycle(&mut self, _starved_frame_count: usize) {}
}

/// A running IO callback. Dropping it stops the callback before freeing the processor.
pub struct IoProc<P: FrameProcessor> {
    device_id: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    processor: NonNull<P>,
}

// SAFETY: the processor is owned by this value alone and `FrameProcessor`
// requires `Send`; the ids are plain handles that CoreAudio accepts on any thread.
unsafe impl<P: FrameProcessor> Send for IoProc<P> {}

impl<P: FrameProcessor> IoProc<P> {
    pub fn start(device: &TapOutputDevice, processor: P) -> Result<Self> {
        let device_id = device.object_id();
        let processor = NonNull::from(Box::leak(Box::new(processor)));
        let mut proc_id: AudioDeviceIOProcID = None;
        // SAFETY: `processor` stays allocated until `drop`, which first stops the callback.
        let status = unsafe {
            AudioDeviceCreateIOProcID(
                device_id,
                Some(run_io_cycle::<P>),
                processor.as_ptr().cast::<c_void>(),
                NonNull::from(&mut proc_id),
            )
        };
        if status != 0 {
            // SAFETY: the callback was never registered, so nothing else holds the pointer.
            drop(unsafe { Box::from_raw(processor.as_ptr()) });
            bail!("creating IO callback failed with status {status}");
        }

        let io_proc = Self {
            device_id,
            proc_id,
            processor,
        };
        if let Err(error) = turn_off_hardware_inputs(device_id, proc_id) {
            log::error!("could not turn off hardware inputs: {error:#}");
        }
        // SAFETY: `proc_id` was just created on this device.
        let status = unsafe { AudioDeviceStart(device_id, proc_id) };
        ensure!(
            status == 0,
            "starting IO callback failed with status {status}"
        );
        Ok(io_proc)
    }
}

impl<P: FrameProcessor> Drop for IoProc<P> {
    fn drop(&mut self) {
        // SAFETY: both calls take the ids this value created. `AudioDeviceDestroyIOProcID`
        // returns only once the callback can no longer run, so freeing the
        // processor afterwards cannot race with the realtime thread.
        unsafe {
            let stop_status = AudioDeviceStop(self.device_id, self.proc_id);
            let destroy_status = AudioDeviceDestroyIOProcID(self.device_id, self.proc_id);
            if stop_status != 0 || destroy_status != 0 {
                log::error!(
                    "stopping IO callback failed: stop {stop_status}, destroy {destroy_status}"
                );
            }
            drop(Box::from_raw(self.processor.as_ptr()));
        }
    }
}

/// Tells the device this callback reads only its last input stream, the tap.
///
/// The output hardware's own inputs, such as a headset's microphone, would
/// otherwise be opened too, lighting the system's microphone indicator and,
/// on Bluetooth headsets, dropping them into low-quality call mode.
fn turn_off_hardware_inputs(device_id: AudioObjectID, proc_id: AudioDeviceIOProcID) -> Result<()> {
    const HEADER_WORDS: usize = 3;

    let mut address = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyIOProcStreamUsage,
        mScope: kAudioObjectPropertyScopeInput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut byte_count = 0_u32;
    // SAFETY: both pointers refer to live locals for the duration of the call.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            device_id,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut byte_count),
        )
    };
    ensure!(
        status == 0,
        "reading stream usage size failed with status {status}"
    );

    // `AudioHardwareIOProcStreamUsage` is a pointer, a stream count, then one
    // `u32` flag per stream. As `u32` words that is two for the pointer, one
    // for the count, and the flags, in a buffer aligned for the pointer.
    let word_count = (byte_count as usize).div_ceil(size_of::<u32>());
    let mut usage = vec![0_u64; word_count.div_ceil(2).max(2)];
    let Some(first_word) = usage.first_mut() else {
        return Ok(());
    };
    *first_word = proc_id.map_or(0, |io_proc| io_proc as usize as u64);
    let usage_pointer = NonNull::from(first_word).cast::<c_void>();

    // SAFETY: `usage` holds at least `byte_count` writable bytes, and its
    // first field names the callback whose usage is asked for.
    let status = unsafe {
        AudioObjectGetPropertyData(
            device_id,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            NonNull::from(&mut byte_count),
            usage_pointer,
        )
    };
    ensure!(
        status == 0,
        "reading stream usage failed with status {status}"
    );

    // SAFETY: `usage` is `word_count` initialized `u32` words, suitably aligned.
    let words =
        unsafe { std::slice::from_raw_parts_mut(usage_pointer.cast::<u32>().as_ptr(), word_count) };
    let stream_count = words.get(HEADER_WORDS - 1).copied().unwrap_or(0) as usize;
    let Some(stream_flags) = words.get_mut(HEADER_WORDS..HEADER_WORDS + stream_count) else {
        bail!("stream usage reports more streams than it holds");
    };
    let Some((_tap_stream, hardware_streams)) = stream_flags.split_last_mut() else {
        return Ok(());
    };
    if hardware_streams.is_empty() {
        return Ok(());
    }
    hardware_streams.fill(0);

    // SAFETY: `usage` still holds `byte_count` bytes in the layout just read.
    let status = unsafe {
        AudioObjectSetPropertyData(
            device_id,
            NonNull::from(&mut address),
            0,
            std::ptr::null(),
            byte_count,
            usage_pointer,
        )
    };
    ensure!(
        status == 0,
        "writing stream usage failed with status {status}"
    );
    Ok(())
}

unsafe extern "C-unwind" fn run_io_cycle<P: FrameProcessor>(
    _device_id: AudioObjectID,
    _now: NonNull<AudioTimeStamp>,
    input: NonNull<AudioBufferList>,
    _input_time: NonNull<AudioTimeStamp>,
    output: NonNull<AudioBufferList>,
    _output_time: NonNull<AudioTimeStamp>,
    client_data: *mut c_void,
) -> i32 {
    // SAFETY: CoreAudio passes buffer lists valid for this call, and `client_data`
    // is the processor registered in `IoProc::start`, used by this thread only.
    unsafe {
        let processor = &mut *client_data.cast::<P>();
        let (input_channels, input_channel_count, input_frame_count) = tap_channels(input);
        let (output_channels, output_channel_count, output_frame_count) = channels(output);
        let frame_count = input_frame_count.min(output_frame_count);

        let mut frame = [0.0_f32; MAX_CHANNELS];
        for frame_index in 0..frame_count {
            for (channel_index, sample) in frame[..output_channel_count].iter_mut().enumerate() {
                *sample = if channel_index < input_channel_count {
                    input_channels[channel_index].read(frame_index)
                } else if input_channel_count == 1 {
                    input_channels[0].read(frame_index)
                } else {
                    0.0
                };
            }
            processor.process_frame(&mut frame[..output_channel_count]);
            for (channel, sample) in output_channels[..output_channel_count].iter().zip(frame) {
                channel.write(frame_index, sample);
            }
        }
        // With no input yet, the output must still be silence rather than stale memory.
        for frame_index in frame_count..output_frame_count {
            for channel in &output_channels[..output_channel_count] {
                channel.write(frame_index, 0.0);
            }
        }
        processor.finish_cycle(output_frame_count - frame_count);
    }
    0
}

/// One channel inside a buffer that may interleave several.
#[derive(Clone, Copy)]
struct Channel {
    first_sample: *mut f32,
    stride: usize,
}

impl Channel {
    const EMPTY: Self = Self {
        first_sample: std::ptr::null_mut(),
        stride: 0,
    };

    unsafe fn read(self, frame_index: usize) -> f32 {
        // SAFETY: the caller keeps `frame_index` below the buffer's frame count.
        unsafe { *self.first_sample.add(frame_index * self.stride) }
    }

    unsafe fn write(self, frame_index: usize, sample: f32) {
        // SAFETY: the caller keeps `frame_index` below the buffer's frame count.
        unsafe { *self.first_sample.add(frame_index * self.stride) = sample }
    }
}

/// The tap's channels within the input buffers.
///
/// A tap output device lists the output hardware's own inputs first, such as a
/// headset's microphone, and the tap's stereo mix last. Reading from the front
/// would play the microphone back instead of the app.
unsafe fn tap_channels(list: NonNull<AudioBufferList>) -> ([Channel; MAX_CHANNELS], usize, usize) {
    // SAFETY: the caller passes a buffer list valid for this IO cycle.
    let (all_channels, all_channel_count, frame_count) = unsafe { channels(list) };
    let tap_channel_count = all_channel_count.min(TAP_CHANNEL_COUNT);
    let mut tap_channels = [Channel::EMPTY; MAX_CHANNELS];
    tap_channels[..tap_channel_count]
        .copy_from_slice(&all_channels[all_channel_count - tap_channel_count..all_channel_count]);
    (tap_channels, tap_channel_count, frame_count)
}

/// Flattens a buffer list into per-channel views, plus the channel and frame counts.
unsafe fn channels(list: NonNull<AudioBufferList>) -> ([Channel; MAX_CHANNELS], usize, usize) {
    let mut channels = [Channel::EMPTY; MAX_CHANNELS];
    let mut channel_count = 0;
    let mut frame_count = usize::MAX;

    // SAFETY: `mBuffers` is a C flexible array holding `mNumberBuffers` entries.
    let buffers: &[AudioBuffer] = unsafe {
        let list = list.as_ref();
        slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize)
    };
    for buffer in buffers {
        let buffer_channel_count = buffer.mNumberChannels as usize;
        if buffer.mData.is_null() || buffer_channel_count == 0 {
            continue;
        }
        let buffer_frame_count =
            buffer.mDataByteSize as usize / (size_of::<f32>() * buffer_channel_count);
        frame_count = frame_count.min(buffer_frame_count);
        for channel_offset in 0..buffer_channel_count {
            if channel_count == MAX_CHANNELS {
                // Keep the newest channels: for input, the tap's come last.
                channels.copy_within(1.., 0);
                channel_count -= 1;
            }
            channels[channel_count] = Channel {
                // SAFETY: `channel_offset` is within the first frame of the buffer.
                first_sample: unsafe { buffer.mData.cast::<f32>().add(channel_offset) },
                stride: buffer_channel_count,
            };
            channel_count += 1;
        }
    }
    if channel_count == 0 {
        frame_count = 0;
    }
    (channels, channel_count, frame_count)
}
