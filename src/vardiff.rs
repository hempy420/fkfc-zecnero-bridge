//! FKFC auto-tune: each connection's share difficulty follows its hashrate,
//! so a small rig and a big one both send a few shares a minute.
//!
//! The difficulty is the number of hashes a share takes on average, so a rig's
//! ideal difficulty is its hashrate times the seconds between shares. The
//! measurement window is at least a minute and six share intervals; a rig that
//! is far too fast is retargeted early, and one that sends nothing has its
//! difficulty halved every three intervals until shares arrive.

use std::time::{Duration, Instant};

/// The largest step in one retarget, either way.
const MAX_STEP: f64 = 4.0;

/// Within this factor of the aim, nothing changes.
const DEAD_BAND: f64 = 1.5;

/// The highest difficulty auto-tune sets.
pub const MAX_DIFFICULTY: u64 = 1 << 52;

/// One connection's auto-tune state.
#[derive(Clone, Debug)]
pub struct VarDiff {
    difficulty: u64,
    window_start: Instant,
    shares: u32,
}

impl VarDiff {
    /// Starting at `difficulty`.
    pub fn new(difficulty: u64, now: Instant) -> Self {
        Self {
            difficulty: difficulty.max(1),
            window_start: now,
            shares: 0,
        }
    }

    /// The current difficulty.
    pub fn difficulty(&self) -> u64 {
        self.difficulty
    }

    /// Records an accepted share (`share`) or a timer tick (`!share`) and
    /// returns the new difficulty if it changed.
    pub fn update(
        &mut self,
        now: Instant,
        share: bool,
        shares_per_minute: f64,
        min: u64,
    ) -> Option<u64> {
        if share {
            self.shares += 1;
        }

        let spm = if shares_per_minute.is_finite() && shares_per_minute > 0.0 {
            shares_per_minute.clamp(0.1, 600.0)
        } else {
            6.0
        };
        let interval = 60.0 / spm;
        let elapsed = now.saturating_duration_since(self.window_start).as_secs_f64();
        let window = (6.0 * interval).max(60.0);

        let wanted = if self.shares == 0 {
            // Nothing yet: halve after three intervals, and keep halving.
            (elapsed >= 3.0 * interval).then(|| self.difficulty as f64 / 2.0)
        } else if self.shares >= 8 && elapsed < 2.0 * interval {
            // Far too fast: at least four times the aim. Go up now.
            Some(self.ideal(elapsed.max(0.5), interval))
        } else if elapsed >= window {
            let ideal = self.ideal(elapsed, interval);
            let ratio = ideal / self.difficulty as f64;
            if (1.0 / DEAD_BAND..=DEAD_BAND).contains(&ratio) {
                // Close enough: start a fresh window and leave it.
                self.reset(now);
                return None;
            }
            Some(ideal)
        } else {
            None
        };

        let wanted = wanted?;
        let current = self.difficulty as f64;
        let stepped = wanted.clamp(current / MAX_STEP, current * MAX_STEP);
        let new = round2(stepped).clamp(min.max(1) as f64, MAX_DIFFICULTY as f64) as u64;

        self.reset(now);

        if new == self.difficulty {
            return None;
        }

        self.difficulty = new;
        Some(new)
    }

    /// The difficulty that would have given one share per `interval` over the
    /// window.
    fn ideal(&self, elapsed: f64, interval: f64) -> f64 {
        let hashrate = self.difficulty as f64 * f64::from(self.shares) / elapsed;
        hashrate * interval
    }

    fn reset(&mut self, now: Instant) {
        self.window_start = now;
        self.shares = 0;
    }

    /// How often the session should call [`Self::update`] without a share.
    pub fn tick() -> Duration {
        Duration::from_secs(5)
    }
}

/// Rounds to two significant figures, so difficulties read well on screen.
fn round2(value: f64) -> f64 {
    if value < 100.0 {
        return value.round().max(1.0);
    }
    let magnitude = 10f64.powi(value.log10().floor() as i32 - 1);
    (value / magnitude).round() * magnitude
}

/// The difficulty a miner pinned with a password like `d=50000` (also
/// `x;d=50000`, `d=50000,x`), if any.
pub fn pinned_difficulty(pass: &str) -> Option<u64> {
    pass.split([';', ',', ' '])
        .find_map(|part| part.trim().strip_prefix("d="))
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 1.0)
        .map(|value| value.min(MAX_DIFFICULTY as f64) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rig_at_the_aim_stays_put() {
        let start = Instant::now();
        let mut vd = VarDiff::new(100_000, start);
        // 6 shares a minute, one every 10 s.
        for i in 1..=6 {
            let r = vd.update(start + Duration::from_secs(10 * i), true, 6.0, 1000);
            assert_eq!(r, None, "share {i}");
        }
        assert_eq!(vd.difficulty(), 100_000);
    }

    #[test]
    fn a_fast_rig_goes_up_early_by_at_most_four_times() {
        let start = Instant::now();
        let mut vd = VarDiff::new(1_000, start);
        let mut changed = None;
        for i in 1..=8 {
            changed = vd.update(start + Duration::from_millis(100 * i), true, 6.0, 1000);
        }
        assert_eq!(changed, Some(4_000));
    }

    #[test]
    fn a_silent_rig_is_halved_after_three_intervals() {
        let start = Instant::now();
        let mut vd = VarDiff::new(100_000, start);
        assert_eq!(vd.update(start + Duration::from_secs(20), false, 6.0, 1000), None);
        assert_eq!(
            vd.update(start + Duration::from_secs(31), false, 6.0, 1000),
            Some(50_000)
        );
        // And never below the minimum.
        let mut low = VarDiff::new(1_500, start);
        assert_eq!(
            low.update(start + Duration::from_secs(31), false, 6.0, 1000),
            Some(1_000)
        );
        assert_eq!(low.update(start + Duration::from_secs(62), false, 6.0, 1000), None);
    }

    #[test]
    fn a_slow_rig_comes_down_to_its_rate() {
        let start = Instant::now();
        let mut vd = VarDiff::new(100_000, start);
        // 2 shares in 60 s at 100k = 3.33 kH/s; aim 10 s a share = 33k.
        vd.update(start + Duration::from_secs(25), true, 6.0, 1000);
        let r = vd.update(start + Duration::from_secs(60), true, 6.0, 1000);
        assert_eq!(r, Some(33_000));
    }

    #[test]
    fn passwords_can_pin_a_difficulty() {
        assert_eq!(pinned_difficulty("d=50000"), Some(50_000));
        assert_eq!(pinned_difficulty("x;d=2e5"), Some(200_000));
        assert_eq!(pinned_difficulty("rig1,d=1000"), Some(1_000));
        assert_eq!(pinned_difficulty("x"), None);
        assert_eq!(pinned_difficulty("d=0"), None);
        assert_eq!(pinned_difficulty("d=abc"), None);
    }

    #[test]
    fn rounding_keeps_two_figures() {
        assert_eq!(round2(123_456.0), 120_000.0);
        assert_eq!(round2(98.6), 99.0);
        assert_eq!(round2(0.2), 1.0);
    }
}
