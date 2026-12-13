/*Copyright (c) 2003-2004, Mark Borgerding
  Lots of modifications by Jean-Marc Valin
  Copyright (c) 2005-2007, Xiph.Org Foundation
  Copyright (c) 2008,      Xiph.Org Foundation, CSIRO

  All rights reserved.

  Redistribution and use in source and binary forms, with or without
   modification, are permitted provided that the following conditions are met:

    * Redistributions of source code must retain the above copyright notice,
       this list of conditions and the following disclaimer.
    * Redistributions in binary form must reproduce the above copyright notice,
       this list of conditions and the following disclaimer in the
       documentation and/or other materials provided with the distribution.

  THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
  AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
  IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
  ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE
  LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
  CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
  SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
  INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
  CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
  ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
  POSSIBILITY OF SUCH DAMAGE.*/

use super::rotations::FFT;

type Pair = (f32, f32);

fn add(a: Pair, b: Pair) -> Pair {
    (a.0 + b.0, a.1 + b.1)
}

fn sub(a: Pair, b: Pair) -> Pair {
    (a.0 - b.0, a.1 - b.1)
}

fn scale(a: Pair, factor: f32) -> Pair {
    (a.0 * factor, a.1 * factor)
}

fn quarter_turn(a: Pair) -> Pair {
    (a.1, -a.0)
}

fn rotate(a: Pair, index: usize) -> Pair {
    let (c, s) = FFT[index];
    (a.0 * c - a.1 * s, a.0 * s + a.1 * c)
}

pub(super) fn transform(input: &[Pair], output: &mut [Pair]) {
    stage(input, 1, output);
    for pair in output {
        *pair = (pair.1, pair.0);
    }
}

fn stage(input: &[Pair], stride: usize, output: &mut [Pair]) {
    let n = output.len();
    let radix = match n {
        60 | 120 | 240 | 480 => 5,
        12 | 24 | 48 | 96 => 3,
        8 => 2,
        4 | 16 | 32 => 4,
        _ => unreachable!(),
    };
    let m = n / radix;
    for (i, block) in output.chunks_exact_mut(m).enumerate() {
        let samples = &input[i * stride..];
        if m == 1 {
            block[0] = (samples[0].1, samples[0].0);
        } else {
            stage(samples, stride * radix, block);
        }
    }
    for k in 0..m {
        let row = &mut output[k..];
        let step = k * (FFT.len() / n);
        let a = row[0];
        if radix == 2 {
            let b = row[m];
            let tw = core::f32::consts::FRAC_1_SQRT_2;
            let t = match k {
                0 => b,
                1 => scale((b.0 + b.1, b.1 - b.0), tw),
                2 => quarter_turn(b),
                _ => scale((b.1 - b.0, -(b.0 + b.1)), tw),
            };
            row[0] = add(a, t);
            row[m] = sub(a, t);
            continue;
        }
        let b = rotate(row[m], step);
        let c = rotate(row[2 * m], 2 * step);
        if radix == 3 {
            let sum = add(b, c);
            let base = sub(a, scale(sum, 0.5));
            let delta = quarter_turn(scale(sub(b, c), FFT[160].1));
            row[0] = add(a, sum);
            row[m] = sub(base, delta);
            row[2 * m] = add(base, delta);
            continue;
        }
        let d = rotate(row[3 * m], 3 * step);
        if radix == 4 {
            let even = add(a, c);
            let odd = add(b, d);
            let delta = quarter_turn(sub(b, d));
            row[0] = add(even, odd);
            row[m] = add(sub(a, c), delta);
            row[2 * m] = sub(even, odd);
            row[3 * m] = sub(sub(a, c), delta);
            continue;
        }
        let e = rotate(row[4 * m], 4 * step);
        let (u, v) = (FFT[96], FFT[192]);
        let (p, q) = (add(b, e), add(c, d));
        let (r, s) = (sub(b, e), sub(c, d));
        let first = add(a, add(scale(p, u.0), scale(q, v.0)));
        let second = add(a, add(scale(p, v.0), scale(q, u.0)));
        let x = quarter_turn(add(scale(r, u.1), scale(s, v.1)));
        let y = quarter_turn(sub(scale(s, u.1), scale(r, v.1)));
        row[0] = add(a, add(p, q));
        row[m] = sub(first, x);
        row[2 * m] = add(second, y);
        row[3 * m] = sub(second, y);
        row[4 * m] = add(first, x);
    }
}
