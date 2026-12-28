#[hax_lib::ensures(|accepted| if accepted {
    audited > 0 && audited == closed && closed == counts && counts == targets
} else {
    targets == 0 || counts != targets || closed != targets || audited != targets
})]
pub fn complete_records(targets: u64, counts: u64, closed: u64, audited: u64) -> bool {
    targets != 0 && counts == targets && closed == targets && audited == targets
}

#[hax_lib::requires(additional <= 0xffff_ffff_ffff_ffff - accumulated)]
#[hax_lib::ensures(|total| total >= accumulated && total - accumulated == additional)]
pub fn accumulate_goals(accumulated: u64, additional: u64) -> u64 {
    accumulated + additional
}

#[hax_lib::ensures(|accepted| if invalid_tactic || traces < goals || traces > goals {
    !accepted
} else {
    accepted
})]
pub fn complete_trace(goals: u64, traces: u64, invalid_tactic: bool) -> bool {
    goals == traces && !invalid_tactic
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_totals_match_wider_arithmetic_up_to_the_limit() {
        let sizes = [0, 1, 2, u32::MAX as u64, u64::MAX - 1, u64::MAX];
        for previous in sizes {
            for additional in sizes {
                let expected = u128::from(previous) + u128::from(additional);
                if let Ok(total) = u64::try_from(expected) {
                    assert_eq!(accumulate_goals(previous, additional), total);
                }
            }
        }
    }

    #[test]
    fn every_target_needs_one_record_of_each_kind() {
        let sizes = [0, 1, 2, u64::MAX - 1, u64::MAX];
        for targets in sizes {
            for counts in sizes {
                for closed in sizes {
                    for audits in sizes {
                        let mut all = [targets, counts, closed, audits];
                        all.sort_unstable();
                        let expected = all[0] != 0 && all[0] == all[3];
                        assert_eq!(
                            complete_records(targets, counts, closed, audits),
                            expected,
                            "targets={targets}, counts={counts}, closed={closed}, audits={audits}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn normalization_needs_no_tactics_but_every_residual_goal_needs_one() {
        assert!(complete_trace(0, 0, false));
        assert!(!complete_trace(0, 1, false));
        assert!(!complete_trace(1, 0, false));
        assert!(!complete_trace(1, 1, true));
        assert!(complete_trace(1, 1, false));
        assert!(!complete_trace(2, 1, false));
        assert!(!complete_trace(2, 3, false));
        assert!(complete_trace(u64::MAX, u64::MAX, false));
        assert!(!complete_trace(u64::MAX, u64::MAX - 1, false));
        assert!(!complete_trace(u64::MAX, u64::MAX, true));
    }
}
