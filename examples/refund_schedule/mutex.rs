use std::sync::Mutex;
use std::thread::scope;

fn pay(wallet: &Mutex<u64>, n: u64) -> bool {
    let mut current = wallet.lock().unwrap();
    if *current >= n {
        *current -= n;
        true
    } else {
        false
    }
}

fn main() {
    let budget = Mutex::new(10_000);
    scope(|s| {
        s.spawn(|| pay(&budget, 7_000));
        s.spawn(|| pay(&budget, 7_000));
    });
}
