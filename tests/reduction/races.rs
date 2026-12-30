use super::*;
use Access::{Read, Unknown, Write};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Memory {
    code: [[Access<usize>; 2]; 2],
    last_declaration: Option<Access<usize>>,
    pc: [usize; 2],
    writers: [Vec<usize>; 2],
    read_versions: [[usize; 2]; 2],
}

impl schedule::Model for Memory {
    type Id = usize;
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<usize>> {
        if self.pc == [2; 2] {
            return (self.read_versions[0][0] > 0).then(|| vec![2]);
        }
        Some((0..2).filter(|&i| self.pc[i] < 2).collect())
    }

    fn step(&mut self, id: usize) -> Result<(), Self::Failure> {
        if id == 2 {
            return Err("first read saw the other worker's write");
        }
        let pc = self.pc[id];
        match self.code[id][pc] {
            Read(k) => self.read_versions[id][pc] = self.writers[k].len(),
            Write(k) => self.writers[k].push(id),
            Unknown => unreachable!(),
        }
        self.pc[id] += 1;
        Ok(())
    }
}

impl Model for Memory {
    type Key = usize;

    fn access(&self, id: usize) -> Access<usize> {
        match id {
            2 => Unknown,
            1 if self.pc[1] == 1 => self.last_declaration.unwrap_or(self.code[1][1]),
            _ => self.code[id][self.pc[id]],
        }
    }
}

#[test]
fn every_pair_of_two_instruction_programs() {
    for mut n in 0..256 {
        let mut code = [[Unknown; 2]; 2];
        for op in code.iter_mut().flatten() {
            *op = [Read(0), Read(1), Write(0), Write(1)][n % 4];
            n /= 4;
        }
        let (raw, report, seen) = compare(Memory {
            code,
            ..Memory::default()
        });
        assert_eq!(raw, 6);
        let orders: BTreeSet<_> = seen
            .iter()
            .map(|(m, _)| (&m.writers, m.read_versions))
            .collect();
        assert_eq!(report.paths, orders.len(), "{code:?}");
        if code == [[Read(0); 2]; 2] {
            assert_eq!(report.paths, 1);
        } else if code == [[Write(0); 2]; 2] {
            assert_eq!(report.paths, 6);
        }
    }
}

#[test]
fn a_late_conflict_wakes_the_reader_unless_the_write_is_misdeclared() {
    let program = |last_declaration| Memory {
        code: [[Read(0); 2], [Write(1), Write(0)]],
        last_declaration,
        ..Memory::default()
    };
    let (_, correct, seen) = compare(program(None));
    assert_eq!(correct.paths, 3);
    let values: Vec<_> = seen.iter().map(|(m, _)| m.read_versions[0]).collect();
    assert_eq!(values, [[0, 0], [0, 1], [1, 1]]);
    assert!(matches!(seen[2].1, Outcome::Failed(_)));

    let (raw, unknown, _) = compare(program(Some(Unknown)));
    assert!(unknown.fallback);
    assert_eq!(unknown.paths, raw);

    let lie = program(Some(Write(1)));
    assert!(
        oracle(lie.clone())
            .iter()
            .any(|(_, end)| matches!(end, Outcome::Failed(_)))
    );
    let (report, seen) = reduced(lie, Limits::default());
    assert!(report.exhaustive);
    assert_eq!(report.paths, 1);
    assert_eq!(seen[0].1, Outcome::Complete);
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Request {
    delivered: bool,
    lost: bool,
    timer_cancelled: bool,
    retried: bool,
}

impl schedule::Model for Request {
    type Id = usize;
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<usize>> {
        if self.delivered {
            return None;
        }
        let mut ready = Vec::new();
        if !self.lost {
            ready.extend([0, 1]);
        }
        if !self.timer_cancelled {
            ready.extend([2, 3]);
        }
        Some(ready)
    }

    fn step(&mut self, id: usize) -> Result<(), Self::Failure> {
        match id {
            0 => self.delivered = true,
            1 => self.lost = true,
            2 => self.timer_cancelled = true,
            3 => {
                self.retried = true;
                return Err("timer retried a committed debit");
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

impl Model for Request {
    type Key = ();
}

#[test]
fn lost_response_can_block_after_cancellation_or_fail_on_timeout() {
    let (raw, report, seen) = compare(Request::default());
    assert!(report.fallback);
    assert_eq!((raw, report.paths, report.pruned), (6, 6, 0));
    let exact = Limits {
        steps: 2,
        ..Limits::default()
    };
    assert_eq!(reduced(Request::default(), exact).0, report);
    for outcome in [
        Outcome::Complete,
        Outcome::Failed("timer retried a committed debit"),
        Outcome::Blocked,
    ] {
        assert_eq!(seen.iter().filter(|(_, end)| *end == outcome).count(), 2);
    }
}
