// Copyright 2026 The Chromium Authors. See LICENSE.chromium.

use std::{fmt, sync::Arc};

use rustfft::{Fft, FftPlanner};
use rustfft::num_complex::Complex;

use crate::DspError;

/// A reusable real FFT plan and scratch buffer. Even-sized spectra pack the
/// real Nyquist component into `imag[0]`; odd-sized spectra keep `imag[0]` zero.
pub struct RealFft {
    size: usize,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    data: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    twiddles: Vec<Complex<f32>>,
    scale: f32,
}

impl fmt::Debug for RealFft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RealFft").field("size", &self.size).finish_non_exhaustive()
    }
}

impl RealFft {
    /// Plan a transform for one real input length.
    ///
    /// # Errors
    /// Returns [`DspError::TransformSize`] for sizes outside 2 through 1048576.
    pub fn new(size: usize) -> Result<Self, DspError> {
        if !(2..=1 << 20).contains(&size) {
            return Err(DspError::TransformSize);
        }
        let even = size.is_multiple_of(2);
        let complex_size = if even { size / 2 } else { size };
        let mut planner = FftPlanner::new();
        let forward = planner.plan_fft_forward(complex_size);
        let inverse = planner.plan_fft_inverse(complex_size);
        let scratch_len = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        let twiddles = if even {
            (0..complex_size).map(|k| {
                let (sin, cos) = (-2.0 * std::f64::consts::PI * k as f64 / size as f64).sin_cos();
                Complex::new((0.5 * cos) as f32, (0.5 * sin) as f32)
            }).collect()
        } else {
            Vec::new()
        };
        Ok(Self {
            size, forward, inverse,
            data: vec![Complex::new(0.0, 0.0); complex_size],
            scratch: vec![Complex::new(0.0, 0.0); scratch_len],
            twiddles,
            scale: 1.0 / complex_size as f32,
        })
    }

    /// The exact length of each plane of the packed spectrum.
    pub fn packed_len(&self) -> usize {
        self.size.div_ceil(2)
    }

    /// Transform real PCM into separate real and imaginary frequency planes.
    ///
    /// # Errors
    /// Returns [`DspError::BufferLength`] unless the planes use [Self::packed_len]
    /// and the input has the size used to create the plan.
    pub fn forward(&mut self, input: &[f32], real: &mut [f32], imag: &mut [f32]) -> Result<(), DspError> {
        self.check_lengths(input.len(), real.len(), imag.len())?;
        if self.size.is_multiple_of(2) {
            for (z, pair) in self.data.iter_mut().zip(input.chunks_exact(2)) {
                *z = Complex::new(pair[0], pair[1]);
            }
        } else {
            for (z, &sample) in self.data.iter_mut().zip(input) {
                *z = Complex::new(sample, 0.0);
            }
        }
        self.forward.process_with_scratch(&mut self.data, &mut self.scratch);
        if self.size.is_multiple_of(2) {
            self.unpack_even(real, imag);
        } else {
            for ((r, i), z) in real.iter_mut().zip(imag.iter_mut()).zip(&self.data) {
                *r = z.re;
                *i = z.im;
            }
            imag[0] = 0.0;
        }
        Ok(())
    }

    /// Transform a packed spectrum into a normalized real time-domain signal.
    ///
    /// # Errors
    /// Returns [`DspError::BufferLength`] unless the planes use [Self::packed_len]
    /// and the output has the size used to create the plan.
    pub fn inverse(&mut self, real: &[f32], imag: &[f32], output: &mut [f32]) -> Result<(), DspError> {
        self.check_lengths(output.len(), real.len(), imag.len())?;
        if self.size.is_multiple_of(2) {
            self.pack_even(real, imag);
        } else {
            self.data[0] = Complex::new(real[0], 0.0);
            for index in 1..self.packed_len() {
                self.data[index] = Complex::new(real[index], imag[index]);
                self.data[self.size - index] = Complex::new(real[index], -imag[index]);
            }
        }
        self.inverse.process_with_scratch(&mut self.data, &mut self.scratch);
        if self.size.is_multiple_of(2) {
            for (pair, z) in output.chunks_exact_mut(2).zip(&self.data) {
                pair[0] = z.re * self.scale;
                pair[1] = z.im * self.scale;
            }
        } else {
            for (dst, z) in output.iter_mut().zip(&self.data) {
                *dst = z.re * self.scale;
            }
        }
        Ok(())
    }

    fn check_lengths(&self, samples: usize, real: usize, imag: usize) -> Result<(), DspError> {
        if samples != self.size || real != self.packed_len() || imag != self.packed_len() {
            return Err(DspError::BufferLength);
        }
        Ok(())
    }

    fn unpack_even(&self, real: &mut [f32], imag: &mut [f32]) {
        let half = self.data.len();
        real[0] = self.data[0].re + self.data[0].im;
        imag[0] = self.data[0].re - self.data[0].im;
        for k in 1..=(half - 1) / 2 {
            let a = self.data[k];
            let b = self.data[half - k];
            let even = Complex::new(0.5 * (a.re + b.re), 0.5 * (a.im - b.im));
            let odd = self.twiddles[k] * Complex::new(a.im + b.im, -(a.re - b.re));
            let x = even + odd;
            let sym = even - odd;
            real[k] = x.re;
            imag[k] = x.im;
            real[half - k] = sym.re;
            imag[half - k] = -sym.im;
        }
        if half.is_multiple_of(2) {
            let middle = half / 2;
            real[middle] = self.data[middle].re;
            imag[middle] = -self.data[middle].im;
        }
    }

    fn pack_even(&mut self, real: &[f32], imag: &[f32]) {
        let half = self.data.len();
        self.data[0] = Complex::new(0.5 * (real[0] + imag[0]), 0.5 * (real[0] - imag[0]));
        for k in 1..=(half - 1) / 2 {
            let a = Complex::new(real[k], imag[k]);
            let b = Complex::new(real[half - k], -imag[half - k]);
            let even = (a + b) * 0.5;
            let odd = self.twiddles[k].conj() * (a - b);
            let odd = Complex::new(-odd.im, odd.re);
            self.data[k] = even + odd;
            self.data[half - k] = (even - odd).conj();
        }
        if half.is_multiple_of(2) {
            let middle = half / 2;
            self.data[middle] = Complex::new(real[middle], -imag[middle]);
        }
    }
}
