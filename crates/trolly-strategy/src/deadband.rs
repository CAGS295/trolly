//! Gym-free sticky signed-target filter for live/demo turnover control.

/// Sticky signed target in `(-1, 1)`.
///
/// If `|new - last| < min_delta`, keep `last`. A non-positive `min_delta`
/// disables the guard: every sample passes through and becomes the new last.
#[derive(Debug, Clone)]
pub struct SignedTargetDeadband {
    min_delta: f32,
    last: Option<f32>,
}

impl SignedTargetDeadband {
    pub fn new(min_delta: f32) -> Self {
        Self {
            min_delta,
            last: None,
        }
    }

    /// Filter `target`. The first sample after construction or [`reset`](Self::reset)
    /// is always accepted.
    pub fn filter(&mut self, target: f32) -> f32 {
        if self.min_delta <= 0.0 {
            self.last = Some(target);
            return target;
        }
        match self.last {
            Some(last) if (target - last).abs() < self.min_delta => last,
            _ => {
                self.last = Some(target);
                target
            }
        }
    }

    pub fn reset(&mut self) {
        self.last = None;
    }

    pub fn last(&self) -> Option<f32> {
        self.last
    }

    pub fn min_delta(&self) -> f32 {
        self.min_delta
    }
}

#[cfg(test)]
mod tests {
    use super::SignedTargetDeadband;

    #[test]
    fn small_delta_stays_on_last() {
        let mut guard = SignedTargetDeadband::new(0.10);
        assert_eq!(guard.filter(0.80), 0.80);
        assert_eq!(guard.filter(0.82), 0.80);
        assert_eq!(guard.last(), Some(0.80));
    }

    #[test]
    fn large_sign_flip_passes() {
        let mut guard = SignedTargetDeadband::new(0.10);
        assert_eq!(guard.filter(0.80), 0.80);
        assert_eq!(guard.filter(-0.80), -0.80);
        assert_eq!(guard.last(), Some(-0.80));
    }

    #[test]
    fn reset_accepts_small_post_reset_move() {
        let mut guard = SignedTargetDeadband::new(0.10);
        assert_eq!(guard.filter(0.80), 0.80);
        assert_eq!(guard.filter(0.82), 0.80);
        guard.reset();
        assert_eq!(guard.last(), None);
        assert_eq!(guard.filter(0.82), 0.82);
        assert_eq!(guard.last(), Some(0.82));
    }

    #[test]
    fn non_positive_min_delta_always_passes() {
        let mut guard = SignedTargetDeadband::new(0.0);
        assert_eq!(guard.filter(0.80), 0.80);
        assert_eq!(guard.filter(0.81), 0.81);
        let mut disabled = SignedTargetDeadband::new(-1.0);
        assert_eq!(disabled.filter(0.10), 0.10);
        assert_eq!(disabled.filter(0.11), 0.11);
    }

    #[test]
    fn exact_min_delta_passes() {
        let mut guard = SignedTargetDeadband::new(0.10);
        assert_eq!(guard.filter(0.0), 0.0);
        // `|Δa| == min_delta` is not sticky (`<`, not `<=`).
        assert_eq!(guard.filter(0.10), 0.10);
    }
}
