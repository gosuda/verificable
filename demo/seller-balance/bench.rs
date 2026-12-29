use std::sync::atomic::AtomicU64;
use std::sync::{Barrier, Mutex};
use std::thread;
use std::time::Instant;
use subject::{cas, locked};

const DEPOSITS: usize = 1 << 22;
const WARMUPS: usize = 2;
const SAMPLES: usize = 12;

fn measure(buyers: usize, deposit: impl Fn() -> bool + Sync) -> f64 {
    let barrier = Barrier::new(buyers);
    let per_buyer = DEPOSITS / buyers;
    let runs = thread::scope(|scope| {
        let work = || {
            barrier.wait();
            let start = Instant::now();
            let accepted = (0..per_buyer).filter(|_| deposit()).count();
            let end = Instant::now();
            barrier.wait(); // Keep every worker alive until all clocks have stopped.
            (start, end, accepted)
        };
        let handles: Vec<_> = (0..buyers).map(|_| scope.spawn(work)).collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    let start = runs.iter().map(|r| r.0).min().unwrap();
    let end = runs.iter().map(|r| r.1).max().unwrap();
    assert_eq!(runs.iter().map(|r| r.2).sum::<usize>(), DEPOSITS);
    DEPOSITS as f64 / (end - start).as_secs_f64() / 1e6
}

fn mutex_sample(buyers: usize) -> f64 {
    let seller = Mutex::new(0);
    let rate = measure(buyers, || locked(&seller, 1, false));
    assert_eq!(seller.into_inner().unwrap(), DEPOSITS as u64);
    rate
}

fn cas_sample(buyers: usize) -> f64 {
    let seller = AtomicU64::new(0);
    let rate = measure(buyers, || cas(&seller, 1, false));
    assert_eq!(seller.into_inner(), DEPOSITS as u64);
    rate
}

fn summary(mut rates: [f64; SAMPLES]) -> String {
    rates.sort_by(f64::total_cmp);
    let mid = |i: usize| (rates[i - 1] + rates[i]) / 2.0;
    let q = SAMPLES / 4;
    format!("{:.2} [{:.2}, {:.2}]", mid(2 * q), mid(q), mid(3 * q))
}

fn main() {
    println!("{DEPOSITS} deposits per run, {WARMUPS} warm-up pairs, {SAMPLES} measured pairs.");
    println!("Million deposits/s, median [Q1, Q3]");
    println!("| Buyers | Mutex | CAS |");
    println!("| ---: | ---: | ---: |");
    for buyers in [1, 2, 4, 8, 16] {
        let mut mutex = [0.0; SAMPLES];
        let mut atomic = [0.0; SAMPLES];
        for round in 0..WARMUPS + SAMPLES {
            let (m, a) = if round % 2 == 0 {
                (mutex_sample(buyers), cas_sample(buyers))
            } else {
                let a = cas_sample(buyers);
                (mutex_sample(buyers), a)
            };
            if round >= WARMUPS {
                mutex[round - WARMUPS] = m;
                atomic[round - WARMUPS] = a;
            }
        }
        println!("| {buyers} | {} | {} |", summary(mutex), summary(atomic));
    }
}
