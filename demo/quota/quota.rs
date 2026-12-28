pub struct Quota {
    pub remaining: u32,
    pub reserved: u32,
    pub generation: u32,
}

#[hax_lib::attributes]
impl Quota {
    #[hax_lib::ensures(|ok|
        if amount > 0 && amount <= self.remaining
            && self.reserved == 0 && self.generation < 0xffff_ffff
        {
            ok && future(self).remaining == self.remaining - amount
                && future(self).reserved == amount
                && future(self).generation == self.generation + 1
        } else {
            !ok && future(self).remaining == self.remaining
                && future(self).reserved == self.reserved
                && future(self).generation == self.generation
        }
    )]
    pub fn try_reserve(&mut self, amount: u32) -> bool {
        if amount > 0
            && amount <= self.remaining
            && self.reserved == 0
            && self.generation < 0xffff_ffff
        {
            self.remaining -= amount;
            self.reserved = amount;
            self.generation += 1;
            true
        } else {
            false
        }
    }

    #[hax_lib::ensures(|ok|
        if ticket == self.generation && self.reserved > 0
            && self.reserved <= 0xffff_ffff - self.remaining
        {
            ok && future(self).remaining == self.remaining + self.reserved
                && future(self).reserved == 0
                && future(self).generation == self.generation
        } else {
            !ok && future(self).remaining == self.remaining
                && future(self).reserved == self.reserved
                && future(self).generation == self.generation
        }
    )]
    pub fn cancel(&mut self, ticket: u32) -> bool {
        let releasable = self.reserved > 0 && self.reserved <= 0xffff_ffff - self.remaining;
        let accepted = ticket == self.generation && releasable;
        if accepted {
            self.remaining += self.reserved;
            self.reserved = 0;
        }
        accepted
    }
}

#[cfg(test)]
mod tests {
    use super::Quota;

    fn state(q: &Quota) -> (u32, u32, u32) {
        (q.remaining, q.reserved, q.generation)
    }

    fn reserve_a_then_b() -> (Quota, u32) {
        let mut q = Quota {
            remaining: 5,
            reserved: 0,
            generation: 0,
        };
        assert!(q.try_reserve(3));
        let a = q.generation;
        assert!(q.cancel(a));
        assert!(q.try_reserve(3));
        (q, a)
    }

    #[test]
    fn ordinary_checks() {
        let (mut q, a) = reserve_a_then_b();
        let accepted = q.cancel(a);
        let total = q.remaining + q.reserved;
        println!("Retry cancel A returned {accepted}, total = {total}");
        assert!(!accepted);
        assert_eq!(total, 5);
    }

    #[test]
    fn stale_cancel_preserves_b() {
        let (mut q, a) = reserve_a_then_b();
        let before = state(&q);
        assert_eq!(a, 1);
        assert_eq!(before, (2, 3, 2));
        let accepted = q.cancel(a);
        let after = state(&q);
        println!("Retry cancel A returned {accepted}");
        println!("Expected {before:?}, actual {after:?}");
        assert!(!accepted);
        assert_eq!(after, before);
        assert!(q.cancel(2));
        assert_eq!(state(&q), (5, 0, 2));
    }

    #[test]
    fn rejected_requests_leave_the_slot_unchanged() {
        let mut q = Quota {
            remaining: 5,
            reserved: 0,
            generation: 0,
        };
        assert!(!q.try_reserve(0));
        assert!(!q.try_reserve(6));
        assert!(!q.cancel(0));
        assert_eq!(state(&q), (5, 0, 0));
        assert!(q.try_reserve(3));
        assert!(!q.try_reserve(4));
        assert_eq!(state(&q), (2, 3, 1));
        assert!(!q.try_reserve(1));
        assert_eq!(state(&q), (2, 3, 1));
    }

    #[test]
    fn the_last_ticket_never_wraps_or_gets_reused() {
        let mut q = Quota {
            remaining: u32::MAX,
            reserved: 0,
            generation: u32::MAX - 1,
        };
        assert!(q.try_reserve(u32::MAX));
        assert_eq!(state(&q), (0, u32::MAX, u32::MAX));
        assert!(q.cancel(u32::MAX));
        assert!(!q.try_reserve(1));
        assert_eq!(state(&q), (u32::MAX, 0, u32::MAX));
    }

    #[test]
    fn cancel_rejects_an_overflowing_refund() {
        let mut q = Quota {
            remaining: u32::MAX,
            reserved: 1,
            generation: 7,
        };
        assert!(!q.cancel(7));
        assert_eq!(state(&q), (u32::MAX, 1, 7));
    }
}
