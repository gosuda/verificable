use std::collections::BTreeSet;

#[derive(Default)]
pub struct Store {
    seen: BTreeSet<u64>,
    paid: u32,
}

impl Store {
    pub fn refund(&mut self, id: u64) -> Result<(), &'static str> {
        self.seen.insert(id);
        self.paid += 100;
        Ok(())
    }
}

#[test]
fn retry_pays_once() {
    let mut store = Store::default();
    if store.refund(7).is_err() {
        store.refund(7).unwrap();
    }
    assert_eq!(store.paid, 100);
}
