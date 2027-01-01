use super::{Check, Problem};
use std::{ffi::OsString, fs::File, io::Read, path::Path, time::Duration};

pub(super) const HELP: &str = "\
cargo verificable challenge [--function NAME] [--examples FILE.json]
    [--timeout SECONDS] [--json] [--] FILE.rs

Challenge one explicit hax_lib contract on disposable in-memory copies.
Select a closed scalar function with --function when the file has several.
The command uses bounded Rust-side analysis. It never executes the file,
runs Lean or PBT, or changes an implementation mutation score.

Supply reviewed JSON in argument order, for example
{\"parameters\":[\"x\"],\"allowed\":[{\"inputs\":[1],\"expected\":1,\"forbidden\":[0]}],\"rejected\":[[0]]}
Use unsigned integers or booleans. Each allowed input needs an exact result.
Optional forbidden results test whether the contract accepts a wrong answer.
Rejected inputs should fail requires. Keep this oracle independent.
Without examples, semantic checks still run and missing evidence is reported.
--timeout limits the whole analysis in seconds (default 30, max 86400).

Exit 0 when examples distinguish each non-equivalent edit with no findings,
5 for review, 8 for incomplete analysis or a missing oracle, 2 for invalid
input and 124 for timeout. A survivor needs review. No result is a proof.";

pub(super) struct Options {
    pub function: Option<String>,
    pub source: OsString,
    pub examples: Option<OsString>,
    pub timeout: Duration,
}

impl Options {
    pub fn parse(args: Vec<OsString>) -> Check<Self> {
        let (mut source, mut examples, mut function, mut timeout) = (None, None, None, None);
        let mut json = false;
        let mut args = args.into_iter();
        let usage = || Problem::input("Invalid arguments. See cargo verificable challenge --help.");
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--json") if !json => json = true,
                Some("--function") if function.is_none() => {
                    function = Some(crate::function_name(args.next()).ok_or_else(usage)?);
                }
                Some("--examples") if examples.is_none() => {
                    let path = args.next().ok_or_else(usage)?;
                    if path.is_empty() || path.as_encoded_bytes().starts_with(b"-") {
                        return Err(usage());
                    }
                    examples = Some(path);
                }
                Some("--timeout") if timeout.is_none() => {
                    let seconds = args
                        .next()
                        .and_then(|s| s.to_str()?.parse::<u64>().ok())
                        .filter(|n| (1..=86_400).contains(n))
                        .ok_or_else(|| Problem::input("--timeout expects 1 to 86400 seconds."))?;
                    timeout = Some(Duration::from_secs(seconds));
                }
                Some("--") if source.is_none() && args.len() == 1 => {
                    source = args.next();
                    break;
                }
                _ if source.is_none() && !arg.as_encoded_bytes().starts_with(b"-") => {
                    source = Some(arg)
                }
                _ => return Err(usage()),
            }
        }
        Ok(Self {
            function,
            source: source.ok_or_else(usage)?,
            examples,
            timeout: timeout.unwrap_or(Duration::from_secs(30)),
        })
    }
}

pub(super) fn read(path: &OsString, kind: &str) -> Check<String> {
    const LIMIT: u64 = 2 * 1024 * 1024;
    let bad = || {
        Problem::input(format!(
            "Expected a regular UTF-8 {kind} file of at most 2 MiB."
        ))
    };
    if !Path::new(path).is_file() {
        return Err(bad());
    }
    let file = File::open(path).map_err(|_| bad())?;
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
    {
        return Err(bad());
    }
    let mut data = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut data)
        .map_err(|_| bad())?;
    if data.len() as u64 > LIMIT {
        return Err(bad());
    }
    Ok(data)
}
