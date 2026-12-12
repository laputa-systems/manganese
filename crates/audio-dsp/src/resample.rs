// Copyright 2012 The Chromium Authors. See LICENSE.chromium.

use crate::DspError;

const PHASES: usize = 32;

/// One channel of Chromium's streaming Blackman-windowed sinc resampler.
/// The caller fills each requested input block, using zeroes after end of stream.
#[derive(Debug)]
pub struct SincResampler {
    ratio: f64,
    request: usize,
    taps: usize,
    kernel: Vec<f32>,
    input: Vec<f32>,
    position: f64,
    offset: usize,
    primed: bool,
    fused: bool,
}

impl SincResampler {
    /// The ratio is input frames per output frame, within 1/384 to 384.
    /// Requests of 48–95 frames select 32 taps. Larger requests select 64.
    ///
    /// # Errors
    /// Rejects ratios outside this range and request sizes outside 48–65536 frames.
    pub fn new(ratio: f64, request: usize) -> Result<Self, DspError> {
        if !(1.0 / 384.0..=384.0).contains(&ratio) || !(48..=65536).contains(&request) {
            return Err(DspError::ResampleConfiguration);
        }
        let taps = if request < 96 { 32 } else { 64 };
        let scale = 1.0_f64.min(1.0 / ratio) * if taps == 64 { 0.92 } else { 0.90 };
        let mut kernel = Vec::with_capacity(taps * (PHASES + 1));
        for phase in 0..=PHASES {
            let fraction = phase as f32 / PHASES as f32;
            for index in 0..taps {
                let pre_sinc = std::f32::consts::PI * ((index as i32 - taps as i32 / 2) as f32 - fraction);
                let x = f64::from((index as f32 - fraction) / taps as f32);
                let window = (0.42 - 0.5 * (2.0 * std::f64::consts::PI * x).cos()
                    + 0.08 * (4.0 * std::f64::consts::PI * x).cos()) as f32;
                let sinc = if pre_sinc == 0.0 { scale } else {
                    (scale * f64::from(pre_sinc)).sin() / f64::from(pre_sinc)
                };
                kernel.push((f64::from(window) * sinc) as f32);
            }
        }
        Ok(Self {
            ratio, request, taps, kernel,
            input: vec![0.0; request + taps],
            position: 0.0,
            offset: taps / 2,
            primed: false,
            fused: std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma"),
        })
    }

    /// Clear the filter history and start the stream from phase zero.
    pub fn reset(&mut self) {
        self.input.fill(0.0);
        self.position = 0.0;
        self.offset = self.taps / 2;
        self.primed = false;
    }

    /// Render exactly as many frames as fit in `output`. Each call to `read`
    /// must replace every sample of its fixed-size input block.
    pub fn process(&mut self, output: &mut [f32], mut read: impl FnMut(&mut [f32])) {
        if !self.primed && !output.is_empty() {
            read(&mut self.input[self.offset..self.offset + self.request]);
            self.primed = true;
        }
        for dst in output {
            loop {
                let block = self.offset + self.request - self.taps;
                if self.position < block as f64 {
                    break;
                }
                self.position -= block as f64;
                let tail = self.offset + self.request - self.taps;
                self.input.copy_within(tail..tail + self.taps, 0);
                self.offset = self.taps;
                read(&mut self.input[self.offset..self.offset + self.request]);
            }
            let source = self.position as usize;
            let phase = (self.position - source as f64) * PHASES as f64;
            let index = phase as usize;
            let kernel = index * self.taps;
            *dst = self.convolve(
                &self.input[source..source + self.taps],
                &self.kernel[kernel..kernel + self.taps],
                &self.kernel[kernel + self.taps..kernel + 2 * self.taps],
                phase - index as f64,
            );
            self.position += self.ratio;
        }
    }

    fn convolve(&self, input: &[f32], left: &[f32], right: &[f32], fraction: f64) -> f32 {
        let mut a = [0.0_f32; 8];
        let mut b = [0.0_f32; 8];
        if self.fused {
            for (index, ((&sample, &k1), &k2)) in input.iter().zip(left).zip(right).enumerate() {
                let lane = index % 8;
                let sample = flush_subnormal(sample);
                a[lane] = flush_subnormal(sample.mul_add(k1, a[lane]));
                b[lane] = flush_subnormal(sample.mul_add(k2, b[lane]));
            }
            for lane in 0..4 {
                a[lane] = flush_subnormal(a[lane] + a[lane + 4]);
                b[lane] = flush_subnormal(b[lane] + b[lane + 4]);
            }
        } else {
            for (index, ((&sample, &k1), &k2)) in input.iter().zip(left).zip(right).enumerate() {
                let lane = index % 4;
                let sample = flush_subnormal(sample);
                a[lane] = flush_subnormal(a[lane] + flush_subnormal(sample * k1));
                b[lane] = flush_subnormal(b[lane] + flush_subnormal(sample * k2));
            }
        }
        let mut mix = [0.0_f32; 4];
        for lane in 0..4 {
            let left = flush_subnormal(a[lane] * (1.0 - fraction) as f32);
            let right = flush_subnormal(b[lane] * fraction as f32);
            mix[lane] = flush_subnormal(left + right);
        }
        let even = flush_subnormal(mix[2] + mix[0]);
        let odd = flush_subnormal(mix[3] + mix[1]);
        flush_subnormal(even + odd)
    }
}

fn flush_subnormal(value: f32) -> f32 {
    if value.is_subnormal() {
        0.0_f32.copysign(value)
    } else {
        value
    }
}
