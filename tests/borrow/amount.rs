pub struct Slot {
    pub value: u8,
}

pub struct Batch {
    pub slot: Slot,
    pub other: Slot,
}

#[hax_lib::attributes]
impl Batch {
    #[hax_lib::ensures(|r| r == self.slot.value)]
    pub fn amount(&self) -> u8 {
        self.slot.value
    }

    #[hax_lib::ensures(|r| r == self.slot.value && future(self).slot.value == next
        && future(self).other.value == self.other.value)]
    pub fn replace(&mut self, next: u8) -> u8 {
        let old = self.slot.value;
        self.slot.value = next;
        old
    }
}

#[hax_lib::ensures(|r| r == *src && *future(dst) == *src)]
pub fn copy_amount(dst: &mut u8, src: &u8) -> u8 {
    *dst = *src;
    *dst
}
