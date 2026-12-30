//! The order of the tabs of open channels.

/// The order of the tabs, as their old positions, with the live ones first.
/// `tabs` says of each tab whether it is live and whether that just changed.
/// The changed ones go to the end of the live ones; otherwise the order stays.
pub fn regrouped(tabs: &[(bool, bool)]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tabs.len()).collect();
    order.sort_by_key(|&i| match tabs[i] {
        (true, false) => 0,
        (true, true) => 1,
        (false, true) => 2,
        (false, false) => 3,
    });
    order
}

#[cfg(test)]
mod tests {
    use super::regrouped;

    const ON: (bool, bool) = (true, false);
    const OFF: (bool, bool) = (false, false);
    const WENT_ON: (bool, bool) = (true, true);
    const WENT_OFF: (bool, bool) = (false, true);

    #[test]
    fn a_changed_tab_goes_to_the_end_of_the_online_ones() {
        assert_eq!(regrouped(&[ON, ON, OFF, WENT_ON]), [0, 1, 3, 2]);
        assert_eq!(regrouped(&[WENT_OFF, ON, ON, OFF]), [1, 2, 0, 3]);
        // Without other online tabs, that is the start.
        assert_eq!(regrouped(&[OFF, OFF, WENT_ON]), [2, 0, 1]);
        assert_eq!(regrouped(&[WENT_OFF, OFF]), [0, 1]);
    }

    #[test]
    fn tabs_that_changed_together_keep_their_order() {
        // The first check after the start.
        assert_eq!(regrouped(&[OFF, WENT_ON, OFF, WENT_ON]), [1, 3, 0, 2]);
        assert_eq!(regrouped(&[WENT_OFF, ON, OFF, WENT_ON]), [1, 3, 0, 2]);
    }

    #[test]
    fn online_tabs_come_first_whatever_the_order_was() {
        assert_eq!(regrouped(&[OFF, ON, OFF, ON]), [1, 3, 0, 2]);
        // A channel opened while an online one is behind an offline one.
        assert_eq!(regrouped(&[ON, OFF, ON, WENT_ON]), [0, 2, 3, 1]);
        assert!(regrouped(&[]).is_empty());
    }
}
