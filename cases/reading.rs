pub struct Reading { pub value: u32 }
impl Reading {
    pub fn get(&self) -> u32 { self.value }
}
