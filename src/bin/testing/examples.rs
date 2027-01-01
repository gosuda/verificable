//! Connect eligible file commands to the private examples database. The
//! command parser chooses the policy for CI, cache controls and replay.
use std::path::Path;
use verificable::{
    Error,
    testing::{TestReport, Tester, corpus::examples::Database},
};

pub(super) use verificable::testing::corpus::examples::Summary;

pub(super) fn run(
    tester: &Tester,
    source: &str,
    file: &Path,
    function: Option<&str>,
    pbt: bool,
    directory: Option<&Path>,
) -> Result<(TestReport, Summary), Error> {
    if let Some(database) = Database::open(file, tester.edition, directory)? {
        return database.run(tester, source, function, pbt);
    }
    let report = match (pbt, function) {
        (true, Some(name)) => tester.sample(source, name),
        _ => tester.test(source, function),
    }?;
    Ok((report, Summary::default()))
}
