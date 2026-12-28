pub struct Reading { pub value: u32 }
impl Reading { pub fn get(&self) -> u32 { self.value } }

pub struct Account {
    pub balance: u32,
    pub id: u32,
}

impl Account {
    pub fn set(&mut self, x: u32) -> u32 {
        let previous = self.balance;
        self.balance = x;
        previous
    }
}

#[hax_lib::ensures(|verificable_out| true)]
pub fn verificable_method_52656164696e67_get(verificable_field0: u32) -> u32 {
    let reading = Reading { value: verificable_field0 };
    Reading::get(&reading)
}

#[hax_lib::ensures(|verificable_out| verificable_out == verificable_field0)]
pub fn reading_contract(verificable_field0: u32) -> u32 {
    let verificable_self = Reading { value: verificable_field0 };
    verificable_self.get()
}

#[hax_lib::ensures(|verificable_out|
    verificable_out.0 == verificable_field0 &&
    verificable_out.1 == x &&
    verificable_out.2 == verificable_field1)]
pub fn verificable_method_4163636f756e74_set(
    verificable_field0: u32,
    verificable_field1: u32,
    x: u32,
) -> (u32, u32, u32) {
    let mut verificable_self = Account {
        balance: verificable_field0,
        id: verificable_field1,
    };
    let verificable_result = verificable_self.set(x);
    (verificable_result, verificable_self.balance, verificable_self.id)
}
