//! Listens to, and changes the volume of, individual apps.
//!
//! Each app gets a tap session. A listening session only measures the app's
//! audio. A controlling session also mutes the app's normal playback and
//! replays the captured audio at the chosen volume.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::Duration,
};

use crate::{
    dsp::GainRamp,
    hal::{AudioProcess, OutputDevice},
    io_proc::{FrameProcessor, IoProc},
    process_tap::{self, ProcessTap, TapOutputDevice, TappedPlayback},
};
use anyhow::{Context as _, Result};

const DEVICE_UID_PREFIX: &str = "eave-tap-";
const GAIN_RAMP_TIME: Duration = Duration::from_millis(30);
const UNCHANGED_GAIN: f32 = 1.0;

/// Restores apps silenced by a previous run that was killed before it could clean up.
pub fn restore_apps_silenced_by_previous_run() -> Result<usize> {
    process_tap::destroy_orphaned_tap_output_devices(DEVICE_UID_PREFIX)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TapMode {
    /// Measure the app's audio and leave its playback alone.
    Listen,
    /// Replace the app's playback with a copy at this volume.
    Control { volume: f32 },
}

pub struct TapSession {
    // Field order is teardown order: stop the callback, then remove the device
    // it runs on, then the tap feeding that device.
    _io_proc: IoProc<SessionProcessor>,
    _output_device: TapOutputDevice,
    _tap: ProcessTap,
    controls: Arc<Controls>,
    processes: Vec<AudioProcess>,
    output: OutputDevice,
    output_sample_rate: f64,
    is_controlling: bool,
}

impl TapSession {
    pub fn start(app_process_id: i32, processes: &[AudioProcess], mode: TapMode) -> Result<Self> {
        let (playback, initial_gain) = match mode {
            TapMode::Listen => (TappedPlayback::Audible, UNCHANGED_GAIN),
            TapMode::Control { volume } => (TappedPlayback::Muted, volume),
        };
        let name = format!("Eave {app_process_id}");

        let output = OutputDevice::system_default()?;
        let tap = ProcessTap::new(processes, &name, playback)
            .context("is audio capture allowed for this app in System Settings?")?;
        let sample_rate = tap.sample_rate()?;
        let output_device = TapOutputDevice::new(
            &tap,
            &output,
            &format!("{DEVICE_UID_PREFIX}{app_process_id}"),
            &name,
        )?;

        let controls = Arc::new(Controls {
            target_gain: AtomicU32::new(initial_gain.to_bits()),
            input_peak: AtomicU32::new(0.0_f32.to_bits()),
            completed_cycles: AtomicU64::new(0),
            starved_frames: AtomicU64::new(0),
        });
        let processor = SessionProcessor {
            controls: controls.clone(),
            // Starting from the target avoids a burst at full volume before the ramp settles.
            gain_ramp: GainRamp::new(sample_rate as f32, GAIN_RAMP_TIME, initial_gain),
            replays_input: playback == TappedPlayback::Muted,
            cycle_input_peak: 0.0,
        };
        let io_proc = IoProc::start(&output_device, processor)?;

        Ok(Self {
            _io_proc: io_proc,
            _output_device: output_device,
            _tap: tap,
            controls,
            processes: processes.to_vec(),
            output,
            output_sample_rate: output.sample_rate()?,
            is_controlling: playback == TappedPlayback::Muted,
        })
    }

    pub fn is_controlling(&self) -> bool {
        self.is_controlling
    }

    /// Has no audible effect on a listening session.
    pub fn set_volume(&self, volume: f32) {
        self.controls
            .target_gain
            .store(volume.to_bits(), Ordering::Relaxed);
    }

    /// Loudest sample the app produced since the previous call, before volume
    /// is applied, so a muted app still reads as playing.
    pub fn take_input_peak(&self) -> f32 {
        f32::from_bits(
            self.controls
                .input_peak
                .swap(0.0_f32.to_bits(), Ordering::Relaxed),
        )
    }

    /// Frames so far that went out as silence because the tap had not
    /// delivered audio in time. A rising count means audible dropouts.
    pub fn starved_frames(&self) -> u64 {
        self.controls.starved_frames.load(Ordering::Relaxed)
    }

    /// Number of IO cycles processed so far. It rises for as long as the
    /// session is healthy, whether or not the app is making sound.
    pub fn completed_cycles(&self) -> u64 {
        self.controls.completed_cycles.load(Ordering::Relaxed)
    }

    /// Whether the session still captures exactly these processes and plays to
    /// the current default output at the rate it was built for. A stale
    /// session must be replaced: its callback may no longer run, which would
    /// leave a controlled app silent.
    pub fn is_current(&self, processes: &[AudioProcess]) -> bool {
        self.processes == processes
            && OutputDevice::system_default().is_ok_and(|output| {
                output == self.output
                    && output
                        .sample_rate()
                        .is_ok_and(|sample_rate| sample_rate == self.output_sample_rate)
            })
    }
}

/// Shared between the UI thread and the realtime thread, so atomics only.
struct Controls {
    target_gain: AtomicU32,
    input_peak: AtomicU32,
    completed_cycles: AtomicU64,
    starved_frames: AtomicU64,
}

struct SessionProcessor {
    controls: Arc<Controls>,
    gain_ramp: GainRamp,
    /// A listening session's app is still audible on its own, so replaying
    /// its audio would double it.
    replays_input: bool,
    cycle_input_peak: f32,
}

impl FrameProcessor for SessionProcessor {
    fn process_frame(&mut self, frame: &mut [f32]) {
        let target_gain = f32::from_bits(self.controls.target_gain.load(Ordering::Relaxed));
        let gain = self.gain_ramp.next_gain(target_gain);
        for sample in frame {
            self.cycle_input_peak = self.cycle_input_peak.max(sample.abs());
            *sample = if self.replays_input {
                *sample * gain
            } else {
                0.0
            };
        }
    }

    fn finish_cycle(&mut self, starved_frame_count: usize) {
        if starved_frame_count > 0 {
            self.controls
                .starved_frames
                .fetch_add(starved_frame_count as u64, Ordering::Relaxed);
        }
        // The reader resets the shared peak to zero between cycles; losing one
        // cycle's peak to that race only delays the reading by a cycle.
        let shared_peak = f32::from_bits(self.controls.input_peak.load(Ordering::Relaxed));
        if self.cycle_input_peak > shared_peak {
            self.controls
                .input_peak
                .store(self.cycle_input_peak.to_bits(), Ordering::Relaxed);
        }
        self.cycle_input_peak = 0.0;
        self.controls
            .completed_cycles
            .fetch_add(1, Ordering::Relaxed);
    }
}
