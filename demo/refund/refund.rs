// Store just the count returned so the running refund cannot drift from it.
pub struct OrderLine {
    pub paid: u32,
    pub purchased: u32,
    pub returned: u32,
}

// The caller widens two u32 factors before multiplying. Even their largest
// product fits in u64. Zero and excess quantities are still in scope.
#[hax_lib::requires(paid <= 0xffff_ffff && returned <= 0xffff_ffff)]
#[hax_lib::ensures(|total|
    if purchased == 0 || returned > purchased {
        total == 0
    } else if returned == purchased {
        total == paid
    } else {
        total == paid * returned / purchased
    }
)]
fn cumulative(paid: u64, purchased: u64, returned: u64) -> u64 {
    if returned > 0 && returned <= purchased {
        paid * returned / purchased
    } else {
        0
    }
}

#[hax_lib::attributes]
impl OrderLine {
    #[hax_lib::ensures(|accepted|
        future(self).purchased == self.purchased && future(self).paid == self.paid &&
        if units == 0 || units > self.purchased || self.returned > self.purchased - units {
            !accepted && future(self).returned == self.returned
        } else {
            accepted && future(self).returned > self.returned
                && future(self).returned <= self.purchased
                && future(self).returned - self.returned == units
        }
    )]
    fn record_return(&mut self, units: u32) -> bool {
        if self.returned < self.purchased && units > 0 && units <= self.purchased - self.returned {
            self.returned += units;
            true
        } else {
            false
        }
    }

    // Check both bounds of the floor independently of cumulative. Even
    // a bad u64 payout fits in the u128 arithmetic used for this check.
    #[hax_lib::ensures(|refund| {
        let paid = u128::from(self.paid);
        let count = u128::from(self.purchased);
        let before = u128::from(self.returned);
        let after = before + u128::from(units);
        future(self).paid == self.paid && future(self).purchased == self.purchased &&
        if units == 0 || after > count {
            refund.is_none() && future(self).returned == self.returned
        } else if let Some(amount) = refund {
            let total = paid * before / count + u128::from(amount);
            u128::from(future(self).returned) == after
                && total * count <= paid * after
                && paid * after < (total + 1) * count
                && (after != count || total == paid)
        } else {
            false
        }
    })]
    pub fn refund(&mut self, units: u32) -> Option<u64> {
        let before = self.returned;
        if !self.record_return(units) {
            return None;
        }
        let paid = u64::from(self.paid);
        let count = u64::from(self.purchased);
        let previous = cumulative(paid, count, u64::from(before));
        let total = cumulative(paid, count, u64::from(self.returned));
        Some(total - previous)
    }
}

#[cfg(test)]
mod tests {
    use super::OrderLine;

    fn order(paid: u32, purchased: u32) -> OrderLine {
        OrderLine {
            paid,
            purchased,
            returned: 0,
        }
    }

    fn state(line: &OrderLine) -> (u32, u32, u32) {
        (line.paid, line.purchased, line.returned)
    }

    fn check_split(requests: &[u32], expected: &[u64]) {
        let mut line = order(10_000, 3);
        let amounts: Vec<_> = requests.iter().map(|&n| line.refund(n).unwrap()).collect();
        let total: u64 = amounts.iter().sum();
        println!("Returned {requests:?}, refunded {amounts:?}, total {total} won");
        assert_eq!(amounts, expected);
        assert_eq!(total, 10_000);
        assert_eq!(state(&line), (10_000, 3, 3));
    }

    #[test]
    fn one_at_a_time() {
        check_split(&[1, 1, 1], &[3_333, 3_333, 3_334]);
    }

    #[test]
    fn two_then_one() {
        check_split(&[2, 1], &[6_666, 3_334]);
    }

    #[test]
    fn one_then_two() {
        check_split(&[1, 2], &[3_333, 6_667]);
    }

    #[test]
    fn all_at_once() {
        check_split(&[3], &[10_000]);
    }

    fn reject(line: &mut OrderLine, units: u32) {
        let before = state(line);
        assert_eq!(line.refund(units), None);
        assert_eq!(state(line), before);
    }

    #[test]
    fn rejected_requests_preserve_the_next_refund() {
        let mut line = order(10_000, 3);
        reject(&mut line, 0);
        reject(&mut line, 4);
        assert_eq!(line.refund(1), Some(3_333));
        assert_eq!(state(&line), (10_000, 3, 1));
        reject(&mut line, 0);
        reject(&mut line, 3);
        reject(&mut line, u32::MAX);
        assert_eq!(line.refund(2), Some(6_667));
        assert_eq!(state(&line), (10_000, 3, 3));
        reject(&mut line, 1);
    }

    #[test]
    fn a_zero_won_refund_still_counts_as_a_return() {
        let mut line = order(2, 3);
        assert_eq!(line.refund(1), Some(0));
        assert_eq!(state(&line), (2, 3, 1));
        assert_eq!(line.refund(1), Some(1));
        assert_eq!(line.refund(1), Some(1));
        reject(&mut line, 1);
        assert_eq!(order(2, 3).refund(2), Some(1));
        assert_eq!(order(0, 1).refund(1), Some(0));
    }

    #[test]
    fn empty_and_inconsistent_orders_reject_requests() {
        reject(&mut order(10_000, 0), 1);
        let mut line = order(10_000, 3);
        line.returned = 4;
        reject(&mut line, 1);
    }

    #[test]
    fn large_quantities_and_amounts_do_not_wrap() {
        let mut line = order(u32::MAX, u32::MAX);
        assert_eq!(line.refund(u32::MAX - 1), Some(4_294_967_294));
        reject(&mut line, 2);
        assert_eq!(line.refund(1), Some(1));
        assert_eq!(state(&line), (u32::MAX, u32::MAX, u32::MAX));
    }
}
