// The oracle uses a fixed history for each legal winner. It never calls
// decide or uses a returned version to construct an expected receipt.
use super::{Input, Mode, controller::*, service::Service};
use std::{collections::BTreeMap, rc::Rc};
use verificable::testing::sim;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observed {
    pub replies: Vec<Reply>,
    pub versions: Vec<u8>,
    pub owners: Vec<Option<&'static str>>,
    pub conflicts: usize,
    pub lost: bool,
    pub attempts: Vec<usize>,
}

pub async fn check(input: Input, mode: Mode, controlled: bool) -> Result<Observed, String> {
    use Op::{Claim, Release};
    use Reply::{Busy, Conflict, Granted, Released, Stale};
    let service = Rc::new(
        Service::new(input, mode, controlled)
            .await
            .map_err(|e| e.to_string())?,
    );
    let client = &*service;
    let [a, b] = input.workers;
    let first = Request {
        id: 1,
        worker: a,
        op: Claim,
    };
    let second = Request {
        id: 2,
        worker: b,
        op: Claim,
    };
    let other = service.clone();
    let work = async move { execute(&*other, first).await };
    let (left, right) = if controlled {
        let child = sim::spawn(work);
        let right = execute(client, second).await;
        let left = child.await.map_err(|e| e.to_string())?;
        (
            left.map_err(|e| e.to_string())?,
            right.map_err(|e| e.to_string())?,
        )
    } else {
        tokio::try_join!(biased; work, execute(client, second)).map_err(|e| e.to_string())?
    };
    // Count successful writes independently of the final single-slot row.
    // The last writer can hide a grant even when only one client got a reply.
    if client.log.borrow().commits.len() > 1 {
        return Err("two grants without a release".into());
    }
    let (won, lost, mut replies) = match (left, right) {
        (Granted(1), Busy) => (first, second, vec![left, right]),
        (Busy, Granted(1)) => (second, first, vec![right, left]),
        _ => return Err(format!("expected one owner, received {left:?}, {right:?}")),
    };
    let release = Request {
        id: 3,
        worker: won.worker,
        op: Release(1),
    };
    let take = Request {
        id: 4,
        worker: lost.worker,
        op: Claim,
    };
    let give_back = Request {
        id: 7,
        worker: lost.worker,
        op: Release(3),
    };
    let renew = Request {
        id: 8,
        worker: won.worker,
        op: Claim,
    };

    let mut attempts = BTreeMap::<_, Vec<_>>::new();
    if input.lose {
        attempts.entry(won.id).or_default().push((won, None));
    }
    attempts
        .entry(won.id)
        .or_default()
        .push((won, Some(Granted(1))));
    attempts.insert(lost.id, vec![(lost, Some(Conflict)), (lost, Some(Busy))]);

    for (request, expected) in [
        (release, Released),
        (take, Granted(3)),
        (Request { id: 5, ..release }, Stale), // old owner and old version
        (
            Request {
                id: 6,
                op: Release(3),
                ..release
            },
            Stale,
        ), // wrong owner
        (won, Granted(1)),                     // a historical receipt cannot reacquire the slot
        (release, Released),
        (give_back, Released),
        (renew, Granted(5)),
        (Request { id: 9, ..release }, Stale), // same owner, old version
    ] {
        let reply = execute(client, request).await.map_err(|e| e.to_string())?;
        if reply != expected {
            return Err(format!(
                "{request:?} returned {reply:?}, expected {expected:?}"
            ));
        }
        replies.push(reply);
        attempts
            .entry(request.id)
            .or_default()
            .push((request, Some(expected)));
    }

    let final_state = client.snapshot().await;
    let log = client.log.borrow();
    if log.initial_reads != 2
        || log.conflicts != 1
        || log.lost != input.lose.then_some(won)
        || log.attempts != attempts
    {
        return Err(format!("unexpected attempts {log:?}"));
    }

    let mut receipts = BTreeMap::new();
    let mut commits = Vec::new();
    for (version, owner, request, receipt) in [
        (1, Some(won.worker), won, Granted(1)),
        (2, None, release, Released),
        (3, Some(lost.worker), take, Granted(3)),
        (4, None, give_back, Released),
        (5, Some(won.worker), renew, Granted(5)),
    ] {
        receipts.insert(request.id, (request, receipt));
        commits.push(State {
            version,
            owner,
            receipts: receipts.clone(),
        });
    }
    if log.commits != commits || commits.last() != Some(&final_state) {
        return Err(format!(
            "unexpected commits {:?}, final {final_state:?}",
            log.commits
        ));
    }

    // Compare by role. The runtimes may schedule different workers first.
    Ok(Observed {
        replies,
        versions: log.commits.iter().map(|row| row.version).collect(),
        owners: log
            .commits
            .iter()
            .map(|row| {
                row.owner.map(|w| {
                    if w == won.worker {
                        "winner"
                    } else {
                        "challenger"
                    }
                })
            })
            .collect(),
        conflicts: log.conflicts,
        lost: log.lost.is_some(),
        attempts: [won.id, lost.id, 3, 4, 5, 6, 7, 8, 9]
            .map(|id| log.attempts[&id].len())
            .to_vec(),
    })
}
