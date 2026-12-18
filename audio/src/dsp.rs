//! Realtime-safe audio primitives.
//!
//! Everything here runs inside a CoreAudio IO callback, so nothing may
//! allocate, lock, log, or panic.

use std::time::Duration;

/// Smooths gain changes so a volume jump does not produce a click.
#[derive(Clone, Copy, Debug)]
pub struct GainRamp {
    current_gain: f32,
    smoothing_coefficient: f32,
}

impl GainRamp {
    pub fn new(sample_rate: f32, time_constant: Duration, initial_gain: f32) -> Self {
        let samples_per_time_constant = (sample_rate * time_constant.as_secs_f32()).max(1.0);
        Self {
            current_gain: initial_gain,
            smoothing_coefficient: 1.0 - (-1.0 / samples_per_time_constant).exp(),
        }
    }

    /// Moves one step toward `target_gain` and returns the gain for the next frame.
    /// Call once per frame so every channel of a frame gets the same gain.
    pub fn next_gain(&mut self, target_gain: f32) -> f32 {
        self.current_gain += (target_gain - self.current_gain) * self.smoothing_coefficient;
        self.current_gain
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: f32 = 48_000.0;
    const RAMP_TIME: Duration = Duration::from_millis(30);

    #[test]
    fn gain_ramp_converges_on_target() {
        let mut ramp = GainRamp::new(SAMPLE_RATE, RAMP_TIME, 1.0);
        let mut gain = 1.0;
        for _ in 0..SAMPLE_RATE as usize {
            gain = ramp.next_gain(0.25);
        }
        assert!((gain - 0.25).abs() < 1e-4);
    }

    #[test]
    fn gain_ramp_never_jumps_between_frames() {
        let mut ramp = GainRamp::new(SAMPLE_RATE, RAMP_TIME, 1.0);
        let mut previous_gain = 1.0_f32;
        let mut largest_step = 0.0_f32;
        for _ in 0..2_400 {
            let gain = ramp.next_gain(0.0);
            largest_step = largest_step.max((previous_gain - gain).abs());
            previous_gain = gain;
        }
        assert!(largest_step < 0.001, "largest step was {largest_step}");
    }
}
