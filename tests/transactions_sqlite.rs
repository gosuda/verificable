//! Compare the same four retry cases on both engines against one table of
//! expected payouts and receipts. Each SQLite run has a private database.
//! Only the input repeats. The simulator cannot schedule SQLite or the OS.
#![cfg(all(feature = "tokio", target_os = "macos"))]

#[path = "../examples/transactions/retry.rs"]
mod retry;

use std::{path::Path, process::Command};
use verificable::testing::{
    cases::Cases,
    dst::tokio,
    fault::{Action, Error, Plan, PlanError},
    transaction::CommitAction,
};

type Case = (retry::Request, bool, Action, retry::Ledger);

fn cases() -> Cases<'static, Case> {
    Cases::fixed([
        ((7, 70), false, Action::Fail, (70, None)),
        ((7, 70), false, Action::LoseResponse, (140, None)),
        ((7, 70), true, Action::Fail, (70, Some(70))),
        ((7, 70), true, Action::LoseResponse, (70, Some(70))),
    ])
}

async fn controlled((request, save_id, fault, expected): Case) -> Result<(), String> {
    let action = match fault {
        Action::Fail => CommitAction::Disconnect,
        Action::LoseResponse => CommitAction::LoseResponse,
        Action::PartialWrite(_) => return Err("invalid commit fault".into()),
    };
    let actual = retry::simulate(request, save_id, &[action]).await?;
    assert_eq!(actual, expected);
    println!("sim save_id={save_id} {fault:?} ledger={actual:?}");
    Ok(())
}

// Keep the adapter's own error type across the explicit Plan boundary.
#[derive(Debug, thiserror::Error)]
enum DatabaseError {
    #[error(transparent)]
    Launch(#[from] std::io::Error),
    #[error(transparent)]
    Task(#[from] tokio::task::JoinError),
    #[error("sqlite3 failed: {0}")]
    Sql(String),
}

async fn sql(file: &Path, statement: String) -> Result<String, DatabaseError> {
    let file = file.to_owned();
    let output = tokio::task::spawn_blocking(move || {
        Command::new("/usr/bin/sqlite3")
            .args([
                "-init",
                "/dev/null",
                "-batch",
                "-bail",
                "-noheader",
                "-list",
            ])
            .arg(file)
            .arg(statement)
            .output()
    })
    .await??;
    if !output.status.success() {
        return Err(DatabaseError::Sql(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

async fn database(
    ((id, cents), save_id, fault, expected): Case,
) -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let file = directory.path().join("order.db");
    sql(
        &file,
        "CREATE TABLE ledger(paid INTEGER NOT NULL); \
         INSERT INTO ledger VALUES(0); \
         CREATE TABLE receipts(id INTEGER PRIMARY KEY, cents INTEGER NOT NULL);"
            .into(),
    )
    .await?;

    // Only typed unsigned numbers enter the statements. changes() reflects
    // whether this transaction just inserted the unique request ID.
    let statement = if save_id {
        format!(
            "BEGIN; \
             INSERT INTO receipts VALUES({id}, {cents}) ON CONFLICT(id) DO NOTHING; \
             UPDATE ledger SET paid = paid + {cents} WHERE changes() = 1; \
             COMMIT;"
        )
    } else {
        format!("BEGIN; UPDATE ledger SET paid = paid + {cents}; COMMIT;")
    };
    let commit = || sql(&file, statement.clone());
    let plan = Plan::new().on("refund.commit", 1, fault);
    let mut injector = plan.injector()?;
    match injector.call_async("refund.commit", commit).await {
        Err(Error::Injected | Error::ResponseLost) => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("expected an unknown commit".into()),
    }
    injector.call_async("refund.commit", commit).await?;
    injector.finish()?;

    let query = format!(
        "SELECT paid, (SELECT cents FROM receipts WHERE id = {id}), \
         (SELECT count(*) FROM receipts) FROM ledger;"
    );
    let result = sql(&file, query).await?;
    let columns: Vec<_> = result.split('|').collect();
    let [paid, receipt, count] = columns.as_slice() else {
        return Err(format!("unexpected ledger {result:?}").into());
    };
    let actual: retry::Ledger = (
        paid.parse()?,
        (!receipt.is_empty()).then(|| receipt.parse()).transpose()?,
    );
    assert_eq!(count.parse::<usize>()?, usize::from(save_id));
    assert_eq!(actual, expected);
    println!("SQLite input-only retry save_id={save_id} {fault:?} ledger={actual:?}");
    Ok(())
}

verificable::dst_test!(controlled_retry, sim, cases(), controlled);
verificable::dst_test!(sqlite_input_only, tokio, cases(), |case| async move {
    database(case).await.map_err(|e| e.to_string())
});

#[tokio::test]
async fn a_database_error_is_preserved_when_there_is_no_success_to_hide() {
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("empty.db");
    let plan = Plan::new().on("refund.commit", 1, Action::LoseResponse);
    let mut injector = plan.injector().unwrap();
    let result = injector
        .call_async("refund.commit", || {
            sql(&file, "INSERT INTO missing VALUES (70);".into())
        })
        .await;
    assert!(matches!(
        result,
        Err(Error::Operation(DatabaseError::Sql(_)))
    ));
    assert!(matches!(
        injector.finish(),
        Err(PlanError::NotApplied { .. })
    ));
}
