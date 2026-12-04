//! L0–L3 graduated memory/PSI governor state machine with hysteresis and auto-thaw.

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::TelemetrySnapshot;

/// Graduated pressure response level (PRD Section 7, Pillar 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum GovernorLevel {
    #[default]
    L0Healthy,
    L1Advisory,
    L2Containment,
    L3SurgicalEmergency,
}

/// Configurable thresholds and cooldown timings for [`GovernorStateMachine`].
#[derive(Debug, Clone, PartialEq)]
pub struct GovernorThresholds {
    pub enabled: bool,
    pub l1_psi_some_avg10: f64,
    pub l2_psi_some_avg10: f64,
    pub l2_psi_full_avg10: f64,
    pub l3_psi_full_avg10: f64,
    pub l1_mem_used_pct: f64,
    pub l2_mem_used_pct: f64,
    pub l3_mem_used_pct: f64,
    pub thaw_psi_threshold: f64,
    pub thaw_cooldown: Duration,
}

impl Default for GovernorThresholds {
    fn default() -> Self {
        Self {
            enabled: true,
            l1_psi_some_avg10: 5.0,
            l2_psi_some_avg10: 20.0,
            l2_psi_full_avg10: 5.0,
            l3_psi_full_avg10: 30.0,
            l1_mem_used_pct: 80.0,
            l2_mem_used_pct: 90.0,
            l3_mem_used_pct: 96.0,
            thaw_psi_threshold: 10.0,
            thaw_cooldown: Duration::from_secs(30),
        }
    }
}

/// Action emitted by [`GovernorStateMachine::evaluate`] when transitioning states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernorAction {
    None,
    Advisory { reason: String },
    ContainL2 { reason: String },
    EscalateL3 { reason: String },
    ThawToL0 { reason: String },
}

/// Deterministic L0–L3 governor state machine with hysteresis and auto-thaw cooldown.
#[derive(Debug, Clone)]
pub struct GovernorStateMachine {
    thresholds: GovernorThresholds,
    level: GovernorLevel,
    calm_since: Option<Instant>,
}

impl GovernorStateMachine {
    pub fn new(thresholds: GovernorThresholds) -> Self {
        Self {
            thresholds,
            level: GovernorLevel::L0Healthy,
            calm_since: None,
        }
    }

    pub fn level(&self) -> GovernorLevel {
        self.level
    }

    pub fn is_enabled(&self) -> bool {
        self.thresholds.enabled
    }

    /// Evaluates a [`TelemetrySnapshot`] at `now` and returns any state-transition action.
    pub fn evaluate(&mut self, snap: &TelemetrySnapshot, now: Instant) -> GovernorAction {
        if !self.thresholds.enabled {
            return GovernorAction::None;
        }

        let (psi_some, psi_full) = extract_effective_psi(snap);
        let mem_pct = snap.memory.used_percent;

        let target = self.classify_raw_level(psi_some, psi_full, mem_pct);

        // Escalation is immediate.
        if target > self.level {
            self.calm_since = None;
            let prev = self.level;
            self.level = target;
            let reason = format!(
                "psi_some={psi_some:.2}%, psi_full={psi_full:.2}%, mem_used={mem_pct:.1}% ({prev:?} -> {target:?})"
            );
            return match target {
                GovernorLevel::L0Healthy => GovernorAction::None,
                GovernorLevel::L1Advisory => GovernorAction::Advisory { reason },
                GovernorLevel::L2Containment => GovernorAction::ContainL2 { reason },
                GovernorLevel::L3SurgicalEmergency => GovernorAction::EscalateL3 { reason },
            };
        }

        // De-escalation from L2/L3 requires PSI below `thaw_psi_threshold` for `thaw_cooldown`.
        if self.level >= GovernorLevel::L2Containment {
            let is_calm = psi_some < self.thresholds.thaw_psi_threshold
                && mem_pct < self.thresholds.l2_mem_used_pct;
            if is_calm {
                match self.calm_since {
                    None => {
                        self.calm_since = Some(now);
                        GovernorAction::None
                    }
                    Some(since)
                        if now.saturating_duration_since(since)
                            >= self.thresholds.thaw_cooldown =>
                    {
                        self.level = GovernorLevel::L0Healthy;
                        self.calm_since = None;
                        GovernorAction::ThawToL0 {
                            reason: format!(
                                "PSI some={psi_some:.2}% < {:.1}% for {:?}",
                                self.thresholds.thaw_psi_threshold, self.thresholds.thaw_cooldown
                            ),
                        }
                    }
                    Some(_) => GovernorAction::None,
                }
            } else {
                self.calm_since = None;
                GovernorAction::None
            }
        } else if self.level == GovernorLevel::L1Advisory && target == GovernorLevel::L0Healthy {
            self.level = GovernorLevel::L0Healthy;
            self.calm_since = None;
            GovernorAction::None
        } else {
            GovernorAction::None
        }
    }

    fn classify_raw_level(&self, psi_some: f64, psi_full: f64, mem_pct: f64) -> GovernorLevel {
        if psi_full >= self.thresholds.l3_psi_full_avg10
            || mem_pct >= self.thresholds.l3_mem_used_pct
        {
            GovernorLevel::L3SurgicalEmergency
        } else if psi_some >= self.thresholds.l2_psi_some_avg10
            || psi_full >= self.thresholds.l2_psi_full_avg10
            || mem_pct >= self.thresholds.l2_mem_used_pct
        {
            GovernorLevel::L2Containment
        } else if psi_some >= self.thresholds.l1_psi_some_avg10
            || mem_pct >= self.thresholds.l1_mem_used_pct
        {
            GovernorLevel::L1Advisory
        } else {
            GovernorLevel::L0Healthy
        }
    }
}

fn extract_effective_psi(snap: &TelemetrySnapshot) -> (f64, f64) {
    let host_some = snap.psi.memory.map(|p| p.some.avg10).unwrap_or(0.0);
    let host_full = snap
        .psi
        .memory
        .and_then(|p| p.full)
        .map(|f| f.avg10)
        .unwrap_or(0.0);
    let cg_some = snap.psi.cgroup_memory.map(|p| p.some.avg10).unwrap_or(0.0);
    let cg_full = snap
        .psi
        .cgroup_memory
        .and_then(|p| p.full)
        .map(|f| f.avg10)
        .unwrap_or(0.0);
    (host_some.max(cg_some), host_full.max(cg_full))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemoryTelemetry, PsiMetric, PsiStall, PsiTelemetry};

    fn make_snap(psi_some: f64, psi_full: f64, mem_pct: f64) -> TelemetrySnapshot {
        TelemetrySnapshot {
            timestamp_unix_ms: 1000,
            memory: MemoryTelemetry {
                used_percent: mem_pct,
                ..MemoryTelemetry::default()
            },
            psi: PsiTelemetry {
                memory: Some(PsiStall {
                    some: PsiMetric {
                        avg10: psi_some,
                        ..PsiMetric::default()
                    },
                    full: Some(PsiMetric {
                        avg10: psi_full,
                        ..PsiMetric::default()
                    }),
                }),
                ..PsiTelemetry::default()
            },
            ..TelemetrySnapshot::default()
        }
    }

    #[test]
    fn transitions_l0_l1_l2_l3_and_auto_thaws_after_cooldown() {
        let thresholds = GovernorThresholds {
            thaw_cooldown: Duration::from_millis(50),
            ..GovernorThresholds::default()
        };
        let mut gov = GovernorStateMachine::new(thresholds);
        let t0 = Instant::now();

        assert_eq!(gov.level(), GovernorLevel::L0Healthy);
        assert_eq!(
            gov.evaluate(&make_snap(1.0, 0.0, 40.0), t0),
            GovernorAction::None
        );

        // L0 -> L1
        let a1 = gov.evaluate(&make_snap(7.0, 0.0, 50.0), t0 + Duration::from_millis(10));
        assert!(matches!(a1, GovernorAction::Advisory { .. }));
        assert_eq!(gov.level(), GovernorLevel::L1Advisory);

        // L1 -> L2
        let a2 = gov.evaluate(&make_snap(25.0, 2.0, 85.0), t0 + Duration::from_millis(20));
        assert!(matches!(a2, GovernorAction::ContainL2 { .. }));
        assert_eq!(gov.level(), GovernorLevel::L2Containment);

        // L2 -> L3
        let a3 = gov.evaluate(&make_snap(40.0, 35.0, 92.0), t0 + Duration::from_millis(30));
        assert!(matches!(a3, GovernorAction::EscalateL3 { .. }));
        assert_eq!(gov.level(), GovernorLevel::L3SurgicalEmergency);

        // Drop below thaw threshold: does not thaw immediately
        let calm_start = t0 + Duration::from_millis(40);
        assert_eq!(
            gov.evaluate(&make_snap(2.0, 0.0, 50.0), calm_start),
            GovernorAction::None
        );
        assert_eq!(gov.level(), GovernorLevel::L3SurgicalEmergency);

        // After cooldown elapses: thaws back to L0
        let a_thaw = gov.evaluate(
            &make_snap(2.0, 0.0, 50.0),
            calm_start + Duration::from_millis(60),
        );
        assert!(matches!(a_thaw, GovernorAction::ThawToL0 { .. }));
        assert_eq!(gov.level(), GovernorLevel::L0Healthy);
    }

    #[test]
    fn disabled_governor_emits_no_containment_actions() {
        let thresholds = GovernorThresholds {
            enabled: false,
            ..GovernorThresholds::default()
        };
        let mut gov = GovernorStateMachine::new(thresholds);
        let t0 = Instant::now();
        assert_eq!(
            gov.evaluate(&make_snap(80.0, 60.0, 99.0), t0),
            GovernorAction::None
        );
        assert_eq!(gov.level(), GovernorLevel::L0Healthy);
    }
}
