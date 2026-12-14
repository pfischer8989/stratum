//! A small fast Fourier transform: the textbook radix-2 algorithm, written
//! here so wavetables need no FFT crate.

#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use std::f64::consts::TAU;

/// The longest transform. Wavetables need half of it, and the tests all of it.
pub const MAX_LEN: usize = 16_384;

pub struct Fft {
    /// `(cos, sin)` of the first half of `MAX_LEN` even steps backwards round
    /// the circle. Shorter transforms skip through them.
    twiddles: Vec<(f32, f32)>,
}

impl Fft {
    #[must_use]
    pub fn new() -> Self {
        let twiddles = (0..MAX_LEN / 2)
            .map(|i| {
                let (sin, cos) = (-TAU * i as f64 / MAX_LEN as f64).sin_cos();
                (cos as f32, sin as f32)
            })
            .collect();
        Self { twiddles }
    }

    /// Transforms `re + i im` in place. The length must be a power of two from
    /// 2 to [`MAX_LEN`]. Allocates nothing.
    pub fn forward(&self, re: &mut [f32], im: &mut [f32]) {
        let len = re.len();
        assert!(len.is_power_of_two() && (2..=MAX_LEN).contains(&len), "cannot transform {len} samples");
        assert_eq!(im.len(), len);

        let unused_bits = usize::BITS - len.ilog2();
        for i in 0..len {
            let j = i.reverse_bits() >> unused_bits;
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut half = 1;
        while half < len {
            let stride = MAX_LEN / (2 * half);
            for start in (0..len).step_by(2 * half) {
                for k in 0..half {
                    let (cos, sin) = self.twiddles[k * stride];
                    let (a, b) = (start + k, start + k + half);
                    let (x, y) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                    (re[b], im[b]) = (re[a] - x, im[a] - y);
                    (re[a], im[a]) = (re[a] + x, im[a] + y);
                }
            }
            half *= 2;
        }
    }

    /// The inverse of [`Self::forward`], except that the result is not divided
    /// by the length.
    pub fn inverse(&self, re: &mut [f32], im: &mut [f32]) {
        // Swapping the real and imaginary parts going in and coming out turns
        // a forward transform into an inverse one.
        self.forward(im, re);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A signal with something at every frequency, real and imaginary.
    fn signal(len: usize) -> (Vec<f32>, Vec<f32>) {
        let wave = |k: f64| move |i: u32| (k * f64::from(i) * f64::from(i)).sin() as f32;
        let len = u32::try_from(len).unwrap();
        ((0..len).map(wave(0.7)).collect(), (0..len).map(wave(0.3)).collect())
    }

    #[test]
    fn it_matches_the_definition_of_the_transform() {
        for len in [2, 4, 16, 128, 512] {
            let (x, y) = signal(len);
            let (mut re, mut im) = (x.clone(), y.clone());
            Fft::new().forward(&mut re, &mut im);
            for (bin, (&re, &im)) in re.iter().zip(&im).enumerate() {
                let (mut want_re, mut want_im) = (0.0, 0.0);
                for (i, (&x, &y)) in x.iter().zip(&y).enumerate() {
                    let (sin, cos) = (-TAU * (bin * i) as f64 / len as f64).sin_cos();
                    want_re += f64::from(x) * cos - f64::from(y) * sin;
                    want_im += f64::from(x) * sin + f64::from(y) * cos;
                }
                let error = (f64::from(re) - want_re).hypot(f64::from(im) - want_im);
                assert!(error < 1e-3, "length {len}, bin {bin}: off by {error}");
            }
        }
    }

    #[test]
    fn the_inverse_undoes_it() {
        let fft = Fft::new();
        for len in [2, 64, MAX_LEN] {
            let (x, y) = signal(len);
            let (mut re, mut im) = (x.clone(), y.clone());
            fft.forward(&mut re, &mut im);
            fft.inverse(&mut re, &mut im);
            for (got, want) in re.iter().chain(&im).zip(x.iter().chain(&y)) {
                let got = got / len as f32;
                assert!((got - want).abs() < 1e-5, "length {len}: {got}, not {want}");
            }
        }
    }
}
