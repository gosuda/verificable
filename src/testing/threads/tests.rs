use super::*;
use schedule::{Mismatch, Outcome};

mod batch;

pub(crate) const STORE: &str = r"
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

fn refund(seller: &AtomicU64, amount: u64) -> bool {
    let balance = seller.load(SeqCst);
    if balance < amount { return false; }
    seller.store(balance - amount, SeqCst);
    true
}

fn main() {
    let seller = AtomicU64::new(10_000);
    std::thread::scope(|s| {
        let a = s.spawn(|| refund(&seller, 7_000));
        let b = s.spawn(|| refund(&seller, 7_000));
        (a.join().unwrap(), b.join().unwrap())
    });
}
";

pub(crate) const CAS: &str = r"
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

fn withdraw(balance: &AtomicU64, amount: u64) -> bool {
    loop {
        let seen = balance.load(Ordering::SeqCst);
        if seen < amount { return false; }
        if balance.compare_exchange(seen, seen - amount, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            return true;
        }
    }
}

fn scenario() {
    let available = AtomicU64::new(10_000);
    thread::scope(|group| {
        group.spawn(|| withdraw(&available, 7_000));
        group.spawn(|| withdraw(&available, 7_000));
    });
}
";

pub(crate) const MUTEX: &str = r"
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
";

fn order(program: &Program, example: &Example) -> Vec<(usize, Operation)> {
    example
        .run
        .trace
        .iter()
        .map(|d| (d.chosen.thread, program.sites[d.chosen.site].operation))
        .collect()
}

#[test]
fn two_successful_calls_can_leave_the_balance_looking_correct() {
    use Operation::*;
    let mut program = compile(STORE).unwrap();
    assert_eq!(
        &STORE[program.sites[0].range.clone()],
        "seller.load(SeqCst)"
    );
    assert_eq!(
        &STORE[program.sites[1].range.clone()],
        "seller.store(balance - amount, SeqCst)"
    );
    let found = program.explore().unwrap();
    assert!(found.exhaustive);
    assert_eq!((found.paths, found.samples, found.seed), (6, 0, 0));
    assert!(
        found
            .examples
            .iter()
            .all(|e| e.value == 3_000 && e.run.outcome == Outcome::Complete)
    );
    let bad = found
        .examples
        .iter()
        .find(|e| e.returns == [Some(true); 2])
        .unwrap();
    assert_eq!(bad.count, 4);
    let serial = program.run(2).unwrap();
    assert_eq!(order(&program, &serial), [(0, Load), (0, Store), (1, Load)]);
    assert_eq!(serial.returns, [Some(true), Some(false)]);
    assert_eq!(serial.value, 3_000);
    let raced = program.run(6).unwrap();
    assert_eq!(raced.run.seed, Some(6));
    assert_eq!(
        order(&program, &raced),
        [(0, Load), (1, Load), (0, Store), (1, Store)]
    );
    assert_eq!(raced.returns, [Some(true); 2]);
    assert_eq!(raced.value, 3_000);
    assert_eq!(program.run(6).unwrap(), raced);
    let again = program.replay(&bad.run.trace).unwrap();
    assert_eq!(again.run.seed, None);
    assert_eq!(again.run.trace, raced.run.trace);
    assert_eq!(again.run.outcome, raced.run.outcome);
    assert_eq!((again.value, again.returns), (raced.value, raced.returns));
    let truncated = program.replay(&bad.run.trace[..3]).unwrap();
    assert_eq!(
        truncated.run.outcome,
        Outcome::Diverged(Mismatch::Truncated)
    );
    assert_eq!(truncated.returns, [Some(true), None]);
    let mut changed = bad.run.trace.clone();
    changed[1].runnable[0].site = 0;
    let mut invalid = bad.run.trace.clone();
    invalid[3].chosen.thread = 0;
    let mut extra = bad.run.trace.clone();
    extra.push(extra[0].clone());
    for (edited, stop, reason) in [
        (changed, 1, Mismatch::RunnableChanged),
        (invalid, 3, Mismatch::NotRunnable),
        (extra, 4, Mismatch::Trailing),
    ] {
        let rejected = program.replay(&edited).unwrap();
        assert_eq!(rejected.run.outcome, Outcome::Diverged(reason));
        assert_eq!(rejected.run.trace, bad.run.trace[..stop]);
    }
}

#[test]
fn strong_cas_retries_and_the_mutex_serializes() {
    use Operation::*;
    for (source, paths) in [(CAS, 6), (MUTEX, 2)] {
        let mut program = compile(source).unwrap();
        let found = program.explore().unwrap();
        assert!(found.exhaustive);
        assert_eq!(found.paths, paths);
        assert_eq!(found.examples.len(), 2);
        for e in &found.examples {
            assert_eq!(e.count, paths / 2);
            assert_eq!(e.value, 3_000);
            assert_eq!(e.run.outcome, Outcome::Complete);
            assert!(e.returns.contains(&Some(true)) && e.returns.contains(&Some(false)));
        }
        let result = program.run(6).unwrap();
        let expected = if source == CAS {
            vec![
                (0, Load),
                (1, Load),
                (0, CompareExchange),
                (1, CompareExchange),
                (1, Load),
            ]
        } else {
            vec![(0, Lock), (1, Lock)]
        };
        assert_eq!(order(&program, &result), expected);
        assert_eq!(result.returns, [Some(true), Some(false)]);
    }
}

#[test]
fn a_failed_cas_can_supply_the_next_expected_value() {
    let source = r"
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
fn spend(total: &AtomicU64, n: u64) -> bool {
    let mut old = total.load(SeqCst);
    loop {
        if old < n { return false; }
        match total.compare_exchange(old, old - n, SeqCst, SeqCst) {
            Ok(_) => return true,
            Err(now) => old = now,
        }
    }
}
fn main() {
    let funds = AtomicU64::new(27);
    std::thread::scope(|s| {
        s.spawn(|| { spend(&funds, 5) });
        s.spawn(|| { spend(&funds, 9) });
    });
}";
    let mut program = compile(source).unwrap();
    let retried = program.run(6).unwrap();
    use Operation::*;
    assert_eq!(
        order(&program, &retried),
        [
            (0, Load),
            (1, Load),
            (0, CompareExchange),
            (1, CompareExchange),
            (1, CompareExchange)
        ]
    );
    assert_eq!(retried.value, 13);
    assert_eq!(retried.returns, [Some(true); 2]);
    let bypass = source.replace("return false", "continue");
    assert!(matches!(transform::convert(&bypass), Err(Error::Input(_))));
}

#[test]
fn the_original_worker_and_each_call_argument_determine_the_result() {
    let changed = STORE
        .replace("refund", "credit")
        .replace("10_000", "100")
        .replacen("7_000", "11", 1)
        .replace("7_000", "23")
        .replace("balance - amount", "balance + 2 * amount");
    let mut program = compile(&changed).unwrap();
    let serial = program.run(2).unwrap();
    assert_eq!(serial.returns, [Some(true); 2]);
    assert_eq!(serial.value, 168);
    assert_eq!(program.run(6).unwrap().value, 146);
    let report = program.explore_seeded(Seed::Random).unwrap();
    assert_eq!(program.explore_seeded(report.seed).unwrap(), report);
    assert!(report.exhaustive);
    let mut values: Vec<_> = report.examples.iter().map(|e| (e.value, e.count)).collect();
    values.sort_unstable();
    assert_eq!(values, [(122, 2), (146, 2), (168, 2)]);
}

fn single_call(body: &str) -> Program {
    compile(&format!(
        "use std::sync::atomic::{{AtomicU64, Ordering::SeqCst}};
         fn enough(a: &AtomicU64, n: u64) -> bool {{ {body} }}
         fn main() {{
             let a = AtomicU64::new(10);
             std::thread::scope(|s| {{ s.spawn(|| enough(&a, 2)); }});
         }}"
    ))
    .unwrap()
}

#[test]
fn a_load_keeps_its_position_in_the_surrounding_expression() {
    for (body, expected, steps) in [
        ("a.load(SeqCst) >= n", true, 1),
        ("return a.load(SeqCst) >= n;", true, 1),
        ("a.load(SeqCst) + n * 2 == 14", true, 1),
        ("a.load(SeqCst) < n && n < a.load(SeqCst)", false, 1),
        ("n + a.load(SeqCst) > a.load(SeqCst)", true, 2),
    ] {
        let result = single_call(body).run(0).unwrap();
        assert_eq!(result.run.outcome, Outcome::Complete, "{body}");
        assert_eq!(result.returns, [Some(expected)], "{body}");
        assert_eq!(result.run.trace.len(), steps, "{body}");
    }
}

#[test]
fn let_else_can_branch_on_a_compare_exchange() {
    let source = STORE.replace(
        "seller.store(balance - amount, SeqCst);",
        "let Ok(_) = seller.compare_exchange(balance, balance - amount, SeqCst, SeqCst)
             else { return false; };",
    );
    let mut program = compile(&source).unwrap();
    let raced = program.run(6).unwrap();
    assert_eq!(raced.run.outcome, Outcome::Complete);
    assert_eq!(raced.run.trace.len(), 4);
    assert_eq!(raced.returns, [Some(true), Some(false)]);
    assert_eq!(raced.value, 3_000);
}

#[test]
fn worker_panics_before_and_after_the_first_choice_replay_exactly() {
    for (body, steps) in [
        ("let v = 1 / (n - 2); v == a.load(SeqCst)", 0),
        (
            "let value = a.load(SeqCst); let v = 1 / (n - 2); v == value",
            1,
        ),
    ] {
        let mut program = single_call(body);
        let mut failed = program.run(42).unwrap();
        assert_eq!(failed.run.seed.take(), Some(42));
        assert_eq!(failed.run.outcome, Outcome::Failed(()));
        assert_eq!(failed.run.trace.len(), steps);
        assert_eq!(failed.returns, [None]);
        assert_eq!(failed.value, 10);
        let search = program.explore().unwrap();
        assert!(search.exhaustive);
        assert_eq!((search.paths, search.samples), (1, 0));
        assert_eq!(search.examples, std::slice::from_ref(&failed));
        assert_eq!(program.replay(&failed.run.trace).unwrap(), failed);
        let id = Step { thread: 0, site: 0 };
        failed.run.trace.push(Decision {
            runnable: vec![id],
            chosen: id,
        });
        let extra = program.replay(&failed.run.trace).unwrap();
        assert_eq!(extra.run.outcome, Outcome::Diverged(Mismatch::Trailing));
        assert_eq!(extra.run.trace.len(), steps);
    }
}

#[test]
fn a_missing_replay_file_is_a_tool_error_with_a_diagnostic() {
    let mut program = single_call("n <= a.load(SeqCst)");
    assert!(matches!(
        program.execute(&["replay"]),
        Err(Error::Tool { stage: "threads", diagnostic, .. }) if !diagnostic.is_empty()
    ));
}

#[test]
fn a_failing_operation_and_a_spinning_cas_keep_their_traces() {
    let mut panic = compile(&STORE.replace("balance - amount", "balance - amount * 2")).unwrap();
    let failed = panic.run(2).unwrap();
    assert_eq!(failed.run.outcome, Outcome::Failed(()));
    assert_eq!(failed.run.trace.len(), 2);
    assert_eq!(failed.value, 10_000);
    assert_eq!(
        panic.replay(&failed.run.trace).unwrap().run.outcome,
        Outcome::Failed(())
    );

    let mut spin =
        compile(&CAS.replace("compare_exchange(seen,", "compare_exchange(seen + 1,")).unwrap();
    let report = spin.explore().unwrap();
    assert!(!report.exhaustive);
    assert_eq!((report.paths, report.samples), (0, 0));
    assert_eq!(report.examples[0].run.outcome, Outcome::StepLimit);
    let path = spin.run(Seed::Random).unwrap();
    assert_eq!(path.run.outcome, Outcome::StepLimit);
    assert_eq!(path.run.trace.len(), schedule::STEPS);
    assert_eq!(path.returns, [None, None]);
    assert_eq!(spin.run(path.run.seed.unwrap()).unwrap(), path);
}

#[test]
fn the_generated_program_samples_the_all_read_order() {
    let source = STORE
        .replace(
            "let a = s.spawn(|| refund(&seller, 7_000));",
            &"s.spawn(|| refund(&seller, 1));".repeat(8),
        )
        .replace("let b = s.spawn(|| refund(&seller, 7_000));", "")
        .replace("(a.join().unwrap(), b.join().unwrap())", "");
    let mut program = compile(&source).unwrap();
    let report = program.explore_seeded(Seed::Random).unwrap();
    assert!(!report.exhaustive);
    assert_eq!((report.paths, report.samples), (4224, 128));
    let stale = report.examples.iter().find(|e| e.value == 9_999).unwrap();
    assert_eq!(stale.returns, [Some(true); 8]);
    assert!(stale.count >= 2);
    assert!(
        order(&program, stale)[..8]
            .iter()
            .all(|&(_, op)| op == Operation::Load)
    );
    assert_eq!(program.replay(&stale.run.trace).unwrap().value, 9_999);
    assert_eq!(program.explore_seeded(report.seed).unwrap(), report);
}

#[test]
fn reject_unsupported_code_even_in_an_untaken_branch() {
    let at_load = |text: &str| STORE.replace("seller.load(SeqCst)", text);
    for input in [
        STORE
            .replace("AtomicU64", "Account")
            .replacen("Account,", "AtomicU64 as Account,", 1),
        STORE.replace("&AtomicU64", "&Account"),
        STORE.replace("let balance", "let alias = seller; let balance"),
        STORE.replace("let balance", "let seller = amount; let balance"),
        STORE.replace(
            "let balance",
            "if false { std::thread::yield_now(); } let balance",
        ),
        STORE.replace(
            "let balance",
            "if false { std::fs::read(\"x\"); } let balance",
        ),
        STORE.replace("let balance", "loop {} let balance"),
        STORE.replace("let balance", "while amount > 0 {} let balance"),
        STORE.replace("let balance", "#[cfg(any())] let balance"),
        STORE.replace("true\n}", "println!(\"paid\"); true\n}"),
        STORE.replace("let b = s.spawn", "a.join().unwrap(); let b = s.spawn"),
        STORE.replace("s.spawn", "std::thread::spawn"),
        STORE.replace("|| refund", "|| helper"),
        at_load("seller.load(std::sync::atomic::Ordering::Relaxed)"),
        at_load("unknown.load(SeqCst)"),
        at_load("seller.fetch_add(1, SeqCst)"),
        STORE.replace("balance - amount", "seller.load(SeqCst) - amount"),
        CAS.replace("compare_exchange(", "compare_exchange_weak("),
        MUTEX.replace(
            "if *current",
            "let second = wallet.lock().unwrap(); if *current",
        ),
    ] {
        assert!(
            matches!(transform::convert(&input), Err(Error::Input(_))),
            "{input}"
        );
    }
}

#[test]
fn rustc_must_accept_the_unmodified_input_too() {
    // The harness replaces the scenario, so compiling only it would hide this.
    let bad = STORE.replace("fn main()", "fn main() -> bool");
    assert!(matches!(
        compile(&bad),
        Err(Error::Tool {
            stage: "thread-source",
            ..
        })
    ));
}
