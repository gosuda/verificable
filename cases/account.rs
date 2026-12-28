pub struct Account { pub balance: u32, pub id: u32 }
#[hax_lib::attributes]
impl Account {
    #[hax_lib::ensures(|r| r == self.balance)]
    pub fn balance(&self) -> u32 { self.balance }

    #[hax_lib::ensures(|r| r == self.balance && future(self).balance == x && future(self).id == self.id)]
    pub fn set(&mut self, x: u32) -> u32 {
        let old = self.balance;
        self.balance = x;
        old
    }

    #[hax_lib::requires(self.balance < 100)]
    #[hax_lib::ensures(|_| future(self).balance == self.balance + 1 && future(self).id == self.id)]
    pub fn increment(&mut self) { self.balance += 1; }
}
