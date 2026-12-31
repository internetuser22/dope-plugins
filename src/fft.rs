//! In-place complex FFT for power-of-two sizes.

use std::f64::consts::TAU;

pub type Complex = [f32; 2];

pub struct Fft {
    n: usize,
    twiddles: Vec<Complex>,
}

impl Fft {
    pub fn new(n: usize) -> Self {
        assert!(n.is_power_of_two() && n >= 4);
        let twiddle = |k: usize| {
            let a = -TAU * k as f64 / n as f64;
            [a.cos() as f32, a.sin() as f32]
        };
        Self { n, twiddles: (0..n / 2).map(twiddle).collect() }
    }
    pub fn forward(&self, x: &mut [Complex]) {
        let n = self.n;
        assert_eq!(x.len(), n);
        let shift = usize::BITS - n.trailing_zeros();
        for i in 0..n {
            let j = i.reverse_bits() >> shift;
            if i < j {
                x.swap(i, j);
            }
        }
        let mut half = 1;
        while half < n {
            let stride = n / (2 * half);
            for block in x.chunks_exact_mut(2 * half) {
                let (low, high) = block.split_at_mut(half);
                for (k, (a, b)) in low.iter_mut().zip(high).enumerate() {
                    let w = self.twiddles[k * stride];
                    let t = [b[0] * w[0] - b[1] * w[1], b[0] * w[1] + b[1] * w[0]];
                    *b = [a[0] - t[0], a[1] - t[1]];
                    *a = [a[0] + t[0], a[1] + t[1]];
                }
            }
            half *= 2;
        }
    }
    /// Unscaled: a round trip multiplies by the size.
    pub fn inverse(&self, x: &mut [Complex]) {
        self.forward(x);
        x[1..].reverse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_a_tone_and_round_trips() {
        let fft = Fft::new(64);
        let input: Vec<Complex> = (0..64).map(|i| {
            let a = TAU * 5.0 * i as f64 / 64.0;
            [a.cos() as f32, a.sin() as f32]
        }).collect();
        let mut x = input.clone();
        fft.forward(&mut x);
        for (k, v) in x.iter().enumerate() {
            let want = if k == 5 { 64.0 } else { 0.0 };
            assert!((v[0] - want).abs() < 1e-3 && v[1].abs() < 1e-3, "{k}: {v:?}");
        }
        fft.inverse(&mut x);
        for (a, b) in x.iter().zip(&input) {
            assert!((a[0] / 64.0 - b[0]).abs() < 1e-5 && (a[1] / 64.0 - b[1]).abs() < 1e-5);
        }
    }
}
