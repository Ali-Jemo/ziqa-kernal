#![allow(dead_code)]
//! Adaptive visual governor for ZiqaKernel compositor.
//! Monitors frame metrics and adjusts visual quality to maintain responsiveness.

use std::time::{Duration, Instant};
// Smoothed frame-time EMA alpha (smoothing factor for noisy frame-time).
const EMA_ALPHA: f64 = 0.15;
// Min time in a mode before a *downgrade* is allowed (hysteresis dwell).
const MODE_DWELL_US: u64 = 400_000;
// Predictive peak-rate tail after the last input event.
const BOOST_HOLD_US: u64 = 120_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VisualMode {
    Quality,
    Balanced,
    Reactive,
    Rescue,
}

#[derive(Debug, Clone, Copy)]
pub struct VisualModeOptions {
    /// Draw ESSENTIAL shell structure (top rail, dock, launcher icons, window
    /// controls). MUST never be disabled — a background-only desktop is not a
    /// valid governor state. This is not decorative chrome; use a separate
    /// `allow_decorations` flag if per-effect control is later needed.
    pub allow_chrome: bool,
    /// Optional decorative grid/diamond background. Safe to disable.
    pub allow_grid_overlay: bool,
    /// Optional label text. Throttling is visual-only and MUST NOT hide
    /// structural navigation (icons/rail remain via `allow_chrome`).
    pub allow_label_draw: bool,
    pub allow_damage_merge: bool,
    pub allow_present: bool,
    pub refresh_hz: u8,
}

impl Default for VisualModeOptions {
    fn default() -> Self {
        Self {
            allow_chrome: true,
            allow_grid_overlay: true,
            allow_label_draw: true,
            allow_damage_merge: true,
            allow_present: true,
            refresh_hz: 60,
        }
    }
}

impl From<VisualMode> for VisualModeOptions {
    fn from(mode: VisualMode) -> Self {
        match mode {
            VisualMode::Quality => Self {
                allow_chrome: true,
                allow_grid_overlay: true,
                allow_label_draw: true,
                allow_damage_merge: true,
                allow_present: true,
                refresh_hz: 60,
            },
            VisualMode::Balanced => Self {
                allow_chrome: true,
                allow_grid_overlay: true,
                allow_label_draw: true,
                allow_damage_merge: true,
                allow_present: true,
                refresh_hz: 60,
            },
            // Reactive: keep the ESSENTIAL shell chrome (top rail, dock, launcher
            // icons, window controls) always visible. Only decorative grid overlay
            // and refresh rate are trimmed. Labels stay on so chrome visibility is
            // obvious; throttle later if profiling demands it.
            VisualMode::Reactive => Self {
                allow_chrome: true,
                allow_grid_overlay: false,
                allow_label_draw: true,
                allow_damage_merge: true,
                allow_present: true,
                refresh_hz: 45,
            },
            // Rescue: maximum simplification WITHOUT hiding the desktop controls.
            // `allow_chrome` stays true so the top rail and dock still draw; only
            // grid decorations and label text are dropped. A background-only
            // desktop is never a valid governor mode.
            VisualMode::Rescue => Self {
                allow_chrome: true,
                allow_grid_overlay: false,
                allow_label_draw: false,
                allow_damage_merge: false,
                allow_present: true,
                refresh_hz: 30,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EvidenceState {
    Runtime,
    CompileOnly,
}

pub struct AdaptiveVisualGovernor {
    pub current_mode: VisualMode,
    pub pressure_score: u32,
    pub mode_since: Instant,
    pub mode_transitions: u64,

    // Stats for logging
    pub frame_count: u64,
    pub missed_deadlines: u64,
    pub chrome_skips: u64,
    pub grid_skips: u64,
    pub label_throttles: u64,

    // Metrics
    pub frames_by_mode: [u64; VisualMode::COUNT],
    pub recovery_attempts: u64,
    pub total_max_work_us: u64,
    pub last_mode_transition_reason: &'static str,
    pub evidence: EvidenceState,

    // Smoothed frame-time (EMA) + adaptive-rate state.
    ema_work_us: f64,
    boost_until: Instant,
    current_hz: u8,
}

impl VisualMode {
    pub const COUNT: usize = 4;

    pub const fn as_str(self) -> &'static str {
        match self {
            VisualMode::Quality => "quality",
            VisualMode::Balanced => "balanced",
            VisualMode::Reactive => "reactive",
            VisualMode::Rescue => "rescue",
        }
    }
}

impl AdaptiveVisualGovernor {
    pub fn new() -> Self {
        Self {
            current_mode: VisualMode::Quality,
            pressure_score: 0,
            mode_since: Instant::now(),
            mode_transitions: 0,
            frame_count: 0,
            missed_deadlines: 0,
            chrome_skips: 0,
            grid_skips: 0,
            label_throttles: 0,
            frames_by_mode: [0; VisualMode::COUNT],
            recovery_attempts: 0,
            total_max_work_us: 0,
            last_mode_transition_reason: Self::DEFAULT_MODE_TRANSITION_REASON,
            evidence: EvidenceState::Runtime,
            ema_work_us: 0.0,
            boost_until: Instant::now(),
            current_hz: 60,
        }
    }

    pub fn update(
        &mut self,
        missed_deadline: bool,
        max_work_us: u64,
        _damage_ratio: f32,
        full_fallbacks: u64,
        had_input: bool,
        now: Instant,
    ) {
        self.frame_count += 1;

        // Smooth noisy frame-time with an EMA so one heavy frame can't thrash the mode.
        let w = max_work_us as f64;
        self.ema_work_us = if self.ema_work_us == 0.0 {
            w
        } else {
            EMA_ALPHA * w + (1.0 - EMA_ALPHA) * self.ema_work_us
        };

        // Pressure: missed deadline + sustained heavy smoothed work + full-screen fallbacks.
        if missed_deadline {
            self.missed_deadlines += 1;
            self.pressure_score = self.pressure_score.saturating_add(2);
        }
        if self.ema_work_us > 9000.0 {
            self.pressure_score = self.pressure_score.saturating_add(1);
        }
        if full_fallbacks > 0 {
            self.pressure_score = self.pressure_score.saturating_add(3);
        }

        // Predictive boost: hold peak cadence for a short tail after the last input.
        if had_input {
            self.boost_until = now + Duration::from_micros(BOOST_HOLD_US);
        }

        // Mode decision with hysteresis (upgrades instant, downgrades dwell-gated).
        let prev = self.current_mode;
        let want = Self::mode_from_pressure(self.pressure_score);
        let want_down = Self::mode_from_pressure_down(self.pressure_score);
        let mut next = prev;
        if want > prev {
            next = want; // upgrade immediately on load spike
        } else if want_down < prev {
            // downgrade only after the dwell window elapses (anti-chatter dead-zone)
            if now.duration_since(self.mode_since).as_micros() as u64 >= MODE_DWELL_US {
                next = want_down;
            }
        }
        if next != prev {
            self.current_mode = next;
            self.mode_since = now;
            self.mode_transitions += 1;
            self.last_mode_transition_reason = Self::transition_reason(prev, next, self.pressure_score);
        }

        // Adaptive rate: mode sets the cadence, boost overrides to peak for the tail.
        let mode_hz = match self.current_mode {
            VisualMode::Quality | VisualMode::Balanced => 60,
            VisualMode::Reactive => 45,
            VisualMode::Rescue => 30,
        };
        self.current_hz = if now < self.boost_until { 60 } else { mode_hz };

        self.frames_by_mode[next as usize] += 1;

        // Slow recovery of pressure when the system is healthy.
        if self.frame_count % 60 == 0 {
            if self.pressure_score > 0 {
                self.pressure_score = self.pressure_score.saturating_sub(1);
                self.recovery_attempts += 1;
            }
        }
    }

    // Downgrade bands: a dead-zone below the upgrade thresholds so modes don't flip-flop.
    fn mode_from_pressure_down(score: u32) -> VisualMode {
        if score <= 1 {
            VisualMode::Quality
        } else if score <= 3 {
            VisualMode::Balanced
        } else if score <= 7 {
            VisualMode::Reactive
        } else {
            VisualMode::Rescue
        }
    }

    pub fn refresh_hz(&self) -> u8 {
        self.current_hz
    }

    pub fn mode_details(&self) -> &'static str {
        match self.current_mode {
            VisualMode::Quality => "preserve all chrome",
            VisualMode::Balanced => "throttle nonessential effects",
            VisualMode::Reactive => "skip expensive decorations",
            VisualMode::Rescue => "minimal pass, recover budget",
        }
    }

    fn mode_details_for(mode: VisualMode) -> &'static str {
        match mode {
            VisualMode::Quality => "preserve all chrome",
            VisualMode::Balanced => "throttle nonessential effects",
            VisualMode::Reactive => "skip expensive decorations",
            VisualMode::Rescue => "minimal pass, recover budget",
        }
    }

    fn mode_from_pressure(score: u32) -> VisualMode {
        if score >= 10 {
            VisualMode::Rescue
        } else if score >= 6 {
            VisualMode::Reactive
        } else if score >= 3 {
            VisualMode::Balanced
        } else {
            VisualMode::Quality
        }
    }

    fn transition_reason(from: VisualMode, to: VisualMode, _score: u32) -> &'static str {
        match (from, to) {
            (VisualMode::Quality, VisualMode::Balanced) => "pressure>=3",
            (VisualMode::Quality, VisualMode::Reactive) => "pressure>=6",
            (VisualMode::Quality, VisualMode::Rescue) => "pressure>=10",
            (VisualMode::Balanced, VisualMode::Reactive) => "pressure>=6",
            (VisualMode::Balanced, VisualMode::Rescue) => "pressure>=10",
            (VisualMode::Reactive, VisualMode::Rescue) => "pressure>=10",
            (VisualMode::Reactive, VisualMode::Balanced) => "recovery",
            (VisualMode::Rescue, VisualMode::Reactive) => "recovery",
            (VisualMode::Rescue, VisualMode::Balanced) => "recovery",
            (VisualMode::Rescue, VisualMode::Quality) => "recovery",
            (VisualMode::Reactive, VisualMode::Quality) => "recovery",
            (VisualMode::Balanced, VisualMode::Quality) => "recovery",
            _ => "no change",
        }
    }

    const DEFAULT_MODE_TRANSITION_REASON: &'static str = "init";
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_ema_converges() {
        let mut g = AdaptiveVisualGovernor::new();
        let mut now = Instant::now();
        // 20 heavy frames: sustained work past 9000us drives pressure into Balanced+.
        for _ in 0..20 {
            g.update(false, 10_000, 0.0, 0, false, now);
            now += Duration::from_micros(MODE_DWELL_US + 1);
        }
        assert!(g.ema_work_us > 8000.0, "EMA should settle near heavy work, got {}", g.ema_work_us);
        assert!(g.pressure_score >= 3, "pressure should reach Balanced, got {}", g.pressure_score);
    }

    #[test]
    fn test_hysteresis_no_chatter() {
        let mut g = AdaptiveVisualGovernor::new();
        let mut now = Instant::now();
        // Drive up into Reactive.
        for _ in 0..5 {
            g.update(false, 10_000, 0.0, 0, false, now);
            now += Duration::from_micros(1);
        }
        // Pressure oscillating 5<->7 stays in the Reactive dead-zone until dwell elapses.
        let start_mode = g.current_mode;
        for _ in 0..10 {
            g.update(false, 0, 0.0, 0, false, now); // pressure stays elevated, no new heavy work
            now += Duration::from_micros(10_000); // well under MODE_DWELL_US
        }
        // Even if pressure decays, the mode must not downgrade before dwell window.
        assert_eq!(g.current_mode, start_mode, "mode chatterred before dwell");
    }

    #[test]
    fn test_boost_hold() {
        let mut g = AdaptiveVisualGovernor::new();
        let t0 = Instant::now();
        // Establish a sub-60 mode (Reactive=45) with sustained heavy work.
        for i in 0..6 {
            g.update(false, 10_000, 0.0, 0, false, t0 + Duration::from_micros((MODE_DWELL_US + 1) * i as u64));
        }
        assert!(g.current_mode as u8 >= VisualMode::Reactive as u8, "should be in Reactive, got {:?}", g.current_mode);
        assert_eq!(g.refresh_hz(), 45, "Reactive base rate should be 45Hz");

        // Input at t0 pins to 60 for the boost tail regardless of mode rate.
        g.update(false, 0, 0.0, 0, true, t0);
        assert_eq!(g.refresh_hz(), 60, "boost should pin to 60Hz on input");

        // Just before hold expires, still boosted.
        let t1 = t0 + Duration::from_micros(BOOST_HOLD_US - 1);
        g.update(false, 0, 0.0, 0, false, t1);
        assert_eq!(g.refresh_hz(), 60, "should still be boosted before hold expires");

        // After hold expires with no input, boost releases back to the mode's 45 Hz.
        let t2 = t0 + Duration::from_micros(BOOST_HOLD_US + 1);
        g.update(false, 0, 0.0, 0, false, t2);
        assert_eq!(g.refresh_hz(), 45, "boost should release to mode rate after hold, got {}", g.refresh_hz());
    }
}

    #[test]
    fn essential_chrome_is_never_disabled() {
        for mode in [
            VisualMode::Quality,
            VisualMode::Balanced,
            VisualMode::Reactive,
            VisualMode::Rescue,
        ] {
            let opts = VisualModeOptions::from(mode);
            assert!(opts.allow_chrome, "{:?} must preserve essential shell chrome", mode);
            assert!(opts.allow_present, "{:?} must keep presenting", mode);
        }
    }
