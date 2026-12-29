// Channel mixing derived from Chromium, copyright (C) 2010 Google Inc.
// IIR filtering derived from Chromium, copyright 2016 The Chromium Authors.
// See LICENSE.audio-bus and LICENSE.chromium for redistribution terms.

//! Render kernels for planar Web Audio PCM.
//!
//! Build stateful processors before rendering. The gain, channel mixing, IIR,
//! FFT, and resampling kernels write into caller-owned buffers.
//!
//! ```
//! use audio_dsp::{DspError, IirFilter};
//!
//! let mut filter = IirFilter::new(&[0.5], &[1.0, -0.5])?;
//! let mut output = [0.0; 3];
//! filter.process(&[1.0, 0.0, 0.0], &mut output)?;
//! assert_eq!(output, [0.5, 0.25, 0.125]);
//! # Ok::<(), DspError>(())
//! ```

mod fft;
mod resample;

use std::fmt;

#[doc(inline)]
pub use fft::RealFft;
#[doc(inline)]
pub use resample::SincResampler;

impl SincResampler {
    /// The ratio is input frames per output frame, within 1/384 to 384.
    /// Requests of 48–95 frames select 32 taps. Larger requests select 64.
    ///
    /// # Errors
    /// Rejects ratios outside this range and request sizes outside 48–65536 frames.
    pub fn new(ratio: f64, request: usize) -> Result<Self, DspError> {
        Self::try_create(ratio, request).ok_or(DspError::ResampleConfiguration)
    }
}

/// A DSP configuration or buffer validation failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DspError {
    BufferLength,
    ChannelCount,
    FilterCoefficients,
    TransformSize,
    ResampleConfiguration,
}

impl fmt::Display for DspError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::BufferLength => "incompatible audio buffer lengths",
            Self::ChannelCount => "channel count outside 1 through 32",
            Self::FilterCoefficients => "invalid IIR filter coefficients",
            Self::TransformSize => "FFT size outside 2 through 1048576",
            Self::ResampleConfiguration => "sample-rate ratio or request size out of range",
        })
    }
}

impl std::error::Error for DspError {}

/// Gain at the render block's constant or per-frame rate.
#[derive(Clone, Copy, Debug)]
pub enum Gain<'a> {
    Constant(f32),
    PerFrame(&'a [f32]),
}

/// Apply gain to a single plane of unclipped floating-point PCM.
///
/// # Errors
/// Returns [`DspError::BufferLength`] if any supplied plane or envelope length differs.
pub fn apply_gain(input: &[f32], output: &mut [f32], gain: Gain<'_>) -> Result<(), DspError> {
    if input.len() != output.len() {
        return Err(DspError::BufferLength);
    }
    match gain {
        Gain::Constant(0.0) => output.fill(0.0),
        Gain::Constant(1.0) => output.copy_from_slice(input),
        Gain::Constant(value) => {
            for (dst, &src) in output.iter_mut().zip(input) {
                *dst = src * value;
            }
        }
        Gain::PerFrame(values) => {
            if values.len() != input.len() {
                return Err(DspError::BufferLength);
            }
            for ((dst, &src), &value) in output.iter_mut().zip(input).zip(values) {
                *dst = src * value;
            }
        }
    }
    Ok(())
}

/// Web Audio's speaker or index-based channel interpretation.
#[derive(Clone, Copy, Debug)]
pub enum ChannelInterpretation {
    Speakers,
    Discrete,
}

const ROOT_HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// Copy planar PCM with Chromium's speaker layouts (M, LR, LRSS, and LRC/LFE/SS)
/// or discrete channel mapping. All planes must have the same frame count.
///
/// # Errors
/// Returns an error for invalid channel counts or unequal plane lengths.
pub fn mix_channels(
    input: &[&[f32]],
    output: &mut [&mut [f32]],
    interpretation: ChannelInterpretation,
) -> Result<(), DspError> {
    if !(1..=32).contains(&input.len()) || !(1..=32).contains(&output.len()) {
        return Err(DspError::ChannelCount);
    }
    let frames = input[0].len();
    if input.iter().any(|channel| channel.len() != frames)
        || output.iter().any(|channel| channel.len() != frames)
    {
        return Err(DspError::BufferLength);
    }
    for channel in output.iter_mut() {
        channel.fill(0.0);
    }
    if matches!(interpretation, ChannelInterpretation::Discrete) {
        for (dst, src) in output.iter_mut().zip(input) {
            dst.copy_from_slice(src);
        }
        return Ok(());
    }
    match (input, output) {
        ([mono], [left, right] | [left, right, _, _]) => {
            left.copy_from_slice(mono);
            right.copy_from_slice(mono);
        }
        ([mono], [_, _, center, _, _, _]) => center.copy_from_slice(mono),
        ([left, right, sl, sr], [dst_l, dst_r, _, _, dst_sl, dst_sr]) => {
            dst_l.copy_from_slice(left);
            dst_r.copy_from_slice(right);
            dst_sl.copy_from_slice(sl);
            dst_sr.copy_from_slice(sr);
        }
        ([_, _], [mono]) => {
            for source in input {
                add_scaled(mono, source, 0.5);
            }
        }
        ([_, _, _, _], [mono]) => {
            for source in input {
                add_scaled(mono, source, 0.25);
            }
        }
        ([left, right, sl, sr], [dst_l, dst_r]) => {
            add_scaled(dst_l, left, 0.5);
            add_scaled(dst_l, sl, 0.5);
            add_scaled(dst_r, right, 0.5);
            add_scaled(dst_r, sr, 0.5);
        }
        ([left, right, center, _, sl, sr], [mono]) => {
            add_scaled(mono, left, ROOT_HALF);
            add_scaled(mono, right, ROOT_HALF);
            add(mono, center);
            add_scaled(mono, sl, 0.5);
            add_scaled(mono, sr, 0.5);
        }
        ([left, right, center, _, sl, sr], [dst_l, dst_r]) => {
            add(dst_l, left);
            add_scaled(dst_l, center, ROOT_HALF);
            add_scaled(dst_l, sl, ROOT_HALF);
            add(dst_r, right);
            add_scaled(dst_r, center, ROOT_HALF);
            add_scaled(dst_r, sr, ROOT_HALF);
        }
        ([left, right, center, _, sl, sr], [dst_l, dst_r, dst_sl, dst_sr]) => {
            add(dst_l, left);
            add_scaled(dst_l, center, ROOT_HALF);
            add(dst_r, right);
            add_scaled(dst_r, center, ROOT_HALF);
            dst_sl.copy_from_slice(sl);
            dst_sr.copy_from_slice(sr);
        }
        (input, output) => {
            for (dst, src) in output.iter_mut().zip(input) {
                dst.copy_from_slice(src);
            }
        }
    }
    Ok(())
}

/// Convert signed 16-bit PCM to float, mapping the integer endpoints to -1 and 1.
///
/// # Errors
/// Returns [`DspError::BufferLength`] if the input and output lengths differ.
pub fn pcm16_to_float(input: &[i16], output: &mut [f32]) -> Result<(), DspError> {
    if input.len() != output.len() {
        return Err(DspError::BufferLength);
    }
    for (dst, &sample) in output.iter_mut().zip(input) {
        let scale = if sample < 0 { 1.0 / 32768.0 } else { 1.0 / 32767.0 };
        *dst = f32::from(sample) * scale;
    }
    Ok(())
}

fn add(output: &mut [f32], input: &[f32]) {
    for (dst, &src) in output.iter_mut().zip(input) {
        *dst = src + *dst;
    }
}

fn add_scaled(output: &mut [f32], input: &[f32], scale: f32) {
    for (dst, &src) in output.iter_mut().zip(input) {
        *dst += src * scale;
    }
}

/// Stateful direct-form I filter for one channel, with double-precision history.
#[derive(Debug)]
pub struct IirFilter {
    feedforward: Vec<f64>,
    feedback: Vec<f64>,
    inputs: [f64; 32],
    outputs: [f64; 32],
    position: usize,
}

impl IirFilter {
    /// Set up the filter with the numerator and denominator in delay order.
    ///
    /// # Errors
    /// Rejects coefficients outside Web Audio's length, finite-value, and leading
    /// feedback requirements, or an all-zero feedforward vector.
    pub fn new(feedforward: &[f64], feedback: &[f64]) -> Result<Self, DspError> {
        if !(1..=20).contains(&feedforward.len()) || !(1..=20).contains(&feedback.len())
            || feedforward.iter().all(|&value| value == 0.0)
            || feedback[0] == 0.0
            || !feedforward.iter().chain(feedback).all(|value| value.is_finite())
        {
            return Err(DspError::FilterCoefficients);
        }
        let leading = feedback[0];
        let normalize = |coefficients: &[f64]| -> Vec<f64> {
            coefficients.iter().map(|value| value / leading).collect()
        };
        Ok(Self {
            feedforward: normalize(feedforward),
            feedback: normalize(feedback),
            inputs: [0.0; 32],
            outputs: [0.0; 32],
            position: 0,
        })
    }

    /// Clear the filter's input and output history.
    pub fn reset(&mut self) {
        self.inputs.fill(0.0);
        self.outputs.fill(0.0);
        self.position = 0;
    }

    /// Process the next block, preserving history for the following call.
    ///
    /// # Errors
    /// Returns [`DspError::BufferLength`] if the input and output lengths differ.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) -> Result<(), DspError> {
        if input.len() != output.len() {
            return Err(DspError::BufferLength);
        }
        let common = self.feedback.len().min(self.feedforward.len());
        for (&sample, dst) in input.iter().zip(output) {
            let sample = f64::from(sample);
            let mut value = self.feedforward[0] * sample;
            for delay in 1..common {
                let index = self.history_index(delay);
                value += self.feedforward[delay] * self.inputs[index];
                value -= self.feedback[delay] * self.outputs[index];
            }
            for delay in common..self.feedforward.len() {
                value += self.feedforward[delay] * self.inputs[self.history_index(delay)];
            }
            for delay in common..self.feedback.len() {
                value -= self.feedback[delay] * self.outputs[self.history_index(delay)];
            }
            self.inputs[self.position] = sample;
            self.outputs[self.position] = value;
            self.position = (self.position + 1) & 31;
            *dst = value as f32;
        }
        Ok(())
    }

    fn history_index(&self, delay: usize) -> usize {
        self.position.wrapping_sub(delay) & 31
    }
}
