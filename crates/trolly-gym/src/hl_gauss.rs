//! Torch-free Histogram-Loss Gaussian (HL-Gauss) math for the categorical critic.
//!
//! Maps scalar returns through `symlog` onto a uniform support on `[-8, 8]`,
//! places a Gaussian CDF mass on each bin (`sigma = 0.75 * delta`,
//! arXiv:2608.02181 / 2310.17805), and decodes with `symexp(E[z])`.
//! Always compiled (no `tch`) so unit tests run without libtorch.

/// Default number of HL-Gauss bins (odd, inclusive of endpoints).
pub const DEFAULT_HL_GAUSS_BINS: usize = 51;
/// Default transformed-space lower edge (inclusive).
pub const DEFAULT_HL_GAUSS_V_MIN: f64 = -8.0;
/// Default transformed-space upper edge (inclusive).
pub const DEFAULT_HL_GAUSS_V_MAX: f64 = 8.0;
/// Default Gaussian smoothing width as a multiple of the bin spacing.
pub const DEFAULT_HL_GAUSS_SIGMA_SCALE: f64 = 0.75;

/// Uniform HL-Gauss support in `symlog` space.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HlGaussSpec {
    /// Number of bins `m` (odd; inclusive of `v_min` and `v_max`).
    pub bins: usize,
    /// Inclusive lower edge of the transformed support.
    pub v_min: f64,
    /// Inclusive upper edge of the transformed support.
    pub v_max: f64,
    /// `sigma = sigma_scale * delta`.
    pub sigma_scale: f64,
}

impl Default for HlGaussSpec {
    fn default() -> Self {
        Self {
            bins: DEFAULT_HL_GAUSS_BINS,
            v_min: DEFAULT_HL_GAUSS_V_MIN,
            v_max: DEFAULT_HL_GAUSS_V_MAX,
            sigma_scale: DEFAULT_HL_GAUSS_SIGMA_SCALE,
        }
    }
}

impl HlGaussSpec {
    /// Bin spacing `delta = (v_max - v_min) / (m - 1)`.
    pub fn delta(&self) -> f64 {
        let span = self.v_max - self.v_min;
        let denom = self.bins.saturating_sub(1).max(1) as f64;
        span / denom
    }

    /// Gaussian width `sigma = sigma_scale * delta`.
    pub fn sigma(&self) -> f64 {
        self.sigma_scale * self.delta()
    }

    /// Center of bin `i` (`z_i = v_min + i * delta`).
    pub fn bin_center(&self, i: usize) -> f64 {
        self.v_min + (i as f64) * self.delta()
    }

    /// All `m` bin centers.
    pub fn bin_centers(&self) -> Vec<f64> {
        (0..self.bins.max(1)).map(|i| self.bin_center(i)).collect()
    }

    /// HL-Gauss target probabilities for scalar `y` (length `m`, sum to 1).
    pub fn target_probs(&self, y: f64) -> Vec<f64> {
        let m = self.bins.max(1);
        let mut out = vec![0.0; m];
        fill_hl_gauss_target_probs(self, y, &mut out);
        out
    }

    /// Decode a categorical distribution over bin centers: `symexp(sum(p_i z_i))`.
    pub fn decode(&self, probs: &[f64]) -> f64 {
        decode_hl_gauss(probs, self)
    }

    /// Expected transformed coordinate `sum(p_i z_i)`.
    pub fn expected_z(&self, probs: &[f64]) -> f64 {
        expected_z(probs, self)
    }
}

/// `symlog(y) = sign(y) * ln(|y| + 1)`.
#[inline]
pub fn symlog(y: f64) -> f64 {
    if !y.is_finite() {
        return 0.0;
    }
    y.signum() * (y.abs() + 1.0).ln()
}

/// `symexp(z) = sign(z) * (exp(|z|) - 1)`.
#[inline]
pub fn symexp(z: f64) -> f64 {
    if !z.is_finite() {
        return 0.0;
    }
    z.signum() * (z.abs().exp() - 1.0)
}

/// `f32` `symlog`.
#[inline]
pub fn symlog_f32(y: f32) -> f32 {
    if !y.is_finite() {
        return 0.0;
    }
    y.signum() * (y.abs() + 1.0).ln()
}

/// `f32` `symexp`.
#[inline]
pub fn symexp_f32(z: f32) -> f32 {
    if !z.is_finite() {
        return 0.0;
    }
    z.signum() * (z.abs().exp() - 1.0)
}

/// HL-Gauss target probabilities for `y` under `spec`.
pub fn hl_gauss_target_probs(y: f64, spec: &HlGaussSpec) -> Vec<f64> {
    spec.target_probs(y)
}

/// Write HL-Gauss target probabilities for `y` into `out` (length must be `spec.bins`).
pub fn fill_hl_gauss_target_probs(spec: &HlGaussSpec, y: f64, out: &mut [f64]) {
    let m = spec.bins.max(1);
    debug_assert!(out.len() >= m);
    let mu = symlog(if y.is_finite() { y } else { 0.0 });
    let sigma = spec.sigma().max(1e-12);
    let delta = spec.delta();
    // Outer bins dump Gaussian tails so the CDF masses sum to 1:
    //   bin 0:       (-inf, z_0 + delta/2]
    //   bin i:       (z_i - delta/2, z_i + delta/2]
    //   bin m-1:     (z_{m-1} - delta/2, +inf)
    let mut prev_cdf = 0.0;
    for i in 0..m {
        let right = if i + 1 == m {
            1.0
        } else {
            norm_cdf((spec.bin_center(i) + 0.5 * delta - mu) / sigma)
        };
        out[i] = (right - prev_cdf).max(0.0);
        prev_cdf = right;
    }
    for p in out.iter_mut().take(m) {
        if !p.is_finite() {
            *p = 0.0;
        }
    }
    let sum: f64 = out.iter().take(m).sum();
    if sum > 0.0 {
        for p in out.iter_mut().take(m) {
            *p /= sum;
        }
    } else if m > 0 {
        out[..m].fill(0.0);
        out[m / 2] = 1.0;
    }
}

/// Write `f32` HL-Gauss targets for `y` into `out`.
pub fn fill_hl_gauss_target_probs_f32(spec: &HlGaussSpec, y: f64, out: &mut [f32]) {
    let m = spec.bins.max(1);
    let mut tmp = vec![0.0_f64; m];
    fill_hl_gauss_target_probs(spec, y, &mut tmp);
    for (dst, src) in out.iter_mut().zip(tmp.iter()) {
        *dst = *src as f32;
    }
}

/// `sum_i p_i z_i`.
pub fn expected_z(probs: &[f64], spec: &HlGaussSpec) -> f64 {
    let m = spec.bins.min(probs.len());
    let mut acc = 0.0;
    for i in 0..m {
        acc += probs[i] * spec.bin_center(i);
    }
    acc
}

/// Decode `symexp(sum(p_i * z_i))`.
pub fn decode_hl_gauss(probs: &[f64], spec: &HlGaussSpec) -> f64 {
    symexp(expected_z(probs, spec))
}

/// Standard-normal CDF via an Abramowitz–Stegun erf approximation (max err ~1.5e-7).
fn norm_cdf(x: f64) -> f64 {
    if !x.is_finite() {
        return if x.is_sign_positive() { 1.0 } else { 0.0 };
    }
    0.5 * (1.0 + erf_approx(x / std::f64::consts::SQRT_2))
}

fn erf_approx(x: f64) -> f64 {
    // Abramowitz & Stegun 7.1.26
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let poly = t
        * (0.254829592
            + t * (-0.284496736 + t * (1.421413741 + t * (-1.453152027 + t * 1.061405429))));
    sign * (1.0 - poly * (-x * x).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_invert(y: f64) {
        let y2 = symexp(symlog(y));
        let abs_err = (y2 - y).abs();
        let rel_err = abs_err / y.abs().max(1.0);
        assert!(
            abs_err < 1e-4 || rel_err < 1e-5,
            "symlog/symexp invert failed at {y}: got {y2} abs={abs_err} rel={rel_err}"
        );
        let y2f = f64::from(symexp_f32(symlog_f32(y as f32)));
        let abs_f = (y2f - y).abs();
        let rel_f = abs_f / y.abs().max(1.0);
        assert!(
            abs_f < 1e-4 || rel_f < 1e-5,
            "f32 symlog/symexp invert failed at {y}: got {y2f} abs={abs_f} rel={rel_f}"
        );
    }

    #[test]
    fn symlog_symexp_invert_at_bps_scale_values() {
        for y in [2.0, -2.0, 800.0, -800.0, 0.0] {
            assert_invert(y);
        }
        let spec = HlGaussSpec::default();
        assert_eq!(spec.bins, 51);
        assert_eq!(spec.bins % 2, 1, "default m must be odd (includes 0)");
        assert!((spec.delta() - 16.0 / 50.0).abs() < 1e-12);
        assert!((spec.bin_center(0) - spec.v_min).abs() < 1e-12);
        assert!((spec.bin_center(spec.bins - 1) - spec.v_max).abs() < 1e-12);
    }

    #[test]
    fn hl_gauss_targets_sum_to_one_and_decode_near_y() {
        let spec = HlGaussSpec::default();
        for y in [2.0, -2.0, 800.0, -800.0, 0.0] {
            let probs = spec.target_probs(y);
            assert_eq!(probs.len(), spec.bins);
            let sum: f64 = probs.iter().sum();
            assert!(
                (sum - 1.0).abs() < 1e-6,
                "HL-Gauss target probs must sum to 1 at y={y}: sum={sum}"
            );
            let ez = spec.expected_z(&probs);
            let z_y = symlog(y);
            assert!(
                (ez - z_y).abs() < 0.05,
                "E[z] must track symlog(y) at y={y}: E[z]={ez} symlog={z_y}"
            );
            let decoded = spec.decode(&probs);
            let y_roundtrip = symexp(z_y);
            let abs_err = (decoded - y).abs();
            let vs_sym = (decoded - y_roundtrip).abs();
            let rel_err = abs_err / y.abs().max(1.0);
            assert!(
                abs_err < 0.05 || rel_err < 1e-2 || vs_sym < 0.05,
                "decode of HL-Gauss target must be near y={y}: decoded={decoded} \
                 symexp(symlog(y))={y_roundtrip} abs={abs_err} rel={rel_err}"
            );
            let mut f32_probs = vec![0.0_f32; spec.bins];
            fill_hl_gauss_target_probs_f32(&spec, y, &mut f32_probs);
            let f32_sum: f32 = f32_probs.iter().sum();
            assert!(
                (f32_sum - 1.0).abs() < 1e-5,
                "f32 HL-Gauss targets must sum to 1 at y={y}: sum={f32_sum}"
            );
        }
    }
}
