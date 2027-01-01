// The payout and its optional request ID are rows in the same local
// transaction. This example does not cover an external payment service.
use verificable::testing::{
    history::{History, Verdict},
    sim,
    transaction::{Commit, CommitAction, Isolation, Store},
};

pub type Request = (u32, u32); // request ID and cents
pub type Ledger = (u64, Option<u64>); // paid and receipt for the request

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Row {
    Paid,
    Receipt(u32),
}

async fn pay(
    store: &Store<Row, u64>,
    (id, cents): Request,
    save_id: bool,
    actions: &[CommitAction],
) -> Result<Commit, String> {
    let cents = u64::from(cents);
    let mut tx = store.begin();
    if save_id {
        if let Some(previous) = tx.read(&Row::Receipt(id)) {
            if previous != cents {
                tx.rollback();
                return Err("request amount changed".into());
            }
            return Ok(tx.commit_with(actions).await);
        }
        tx.write(Row::Receipt(id), cents);
    }
    let paid = tx.read(&Row::Paid).unwrap();
    tx.write(Row::Paid, paid + cents);
    Ok(tx.commit_with(actions).await)
}

pub async fn simulate(
    request: Request,
    save_id: bool,
    first: &[CommitAction],
) -> Result<Ledger, String> {
    let store = Store::new(Isolation::Serializable, [(Row::Paid, 0)]);
    let mut client = History::simulated();
    client.invoke(1, request);
    if pay(&store, request, save_id, first).await? != Commit::Unknown {
        return Err("expected an unknown result".into());
    }
    client.unknown(1);
    client.invoke(2, request);
    if pay(&store, request, save_id, &[CommitAction::Apply]).await? != Commit::Committed {
        return Err("retry failed".into());
    }
    client.respond(2, ());

    // The store knows exactly which transactions committed. The client
    // can only ask for an explanation consistent with its observations.
    let audit = store.check_serializable(2);
    if !matches!(audit.verdict, Verdict::Witness(_)) {
        return Err(format!("store history {audit:?}"));
    }
    let rows = store.snapshot();
    let observed = (
        rows[&Row::Paid],
        rows.get(&Row::Receipt(request.0)).copied(),
    );
    let report = client.check((0, None), observed, 3, |(paid, receipt), &(_, cents)| {
        if receipt.is_none() {
            *paid += u64::from(cents);
            if save_id {
                *receipt = Some(u64::from(cents));
            }
        }
        Ok(())
    });
    let Some(resolutions) = client.resolutions(&report.verdict) else {
        return Err(format!("client history {report:?}"));
    };
    sim::observe(format!(
        "client {report:?} {resolutions:?} ledger={observed:?}"
    ));
    Ok(observed)
}
