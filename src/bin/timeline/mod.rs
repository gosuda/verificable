//! A local view of saved evidence. This command never opens a project,
//! decodes a token, executes a scenario or infers a schedule from a seed.
mod evidence;
mod fault;
mod render;
mod trace;

use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read, Write},
};

const HELP: &str =
    "cargo verificable timeline [--scenario [PACKAGE::]NAME] [--format text|html] [--] FILE

Read a saved cargo verificable test --json project report. Show registered
dst_test! scenarios in report order, each with its own logical steps.
Use - for stdin. The input limit is 16 MiB. Output goes to stdout.

In a trusted project with a registered scenario named refund, save a private
report and check the test exit code (6 tested, 7 failing input, 8 incomplete).
  cargo verificable test --json > results.json
  cargo verificable timeline results.json
  cargo verificable timeline --scenario refund --format html results.json > refund.html

Project reports retain only the first failing path. Totals cover the whole
scenario. The viewer reads protocol 1 Debug previews for sim, model and
threads. Unknown formats or clipped data can leave gaps. Point and value
numbers are local aliases. A registration line identifies the declaration.
On real Tokio a retry runs only the input. No schedule is available.
For call order on a successful retry, save serde_json::to_writer(file,
injector.trace()) in your own test and use that JSON array as FILE.
A call trace alone does not establish the result of the enclosing test.

The viewer reads local evidence without running code or checking replay.
It hides input values, messages, observation text, fault point names and
tokens. Review scenario labels before sharing. A gap marks unavailable
evidence. Exit 0 means rendered, 2 invalid input or usage, 3 output error.";

const MAX_INPUT: u64 = 16 * 1024 * 1024;
type Error = (u8, String);

fn invalid(reason: &str) -> Error {
    (2, reason.to_owned())
}

fn read(source: impl Read) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    source
        .take(MAX_INPUT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid("cannot read timeline evidence"))?;
    if bytes.len() as u64 > MAX_INPUT {
        return Err(invalid("timeline evidence exceeds 16 MiB"));
    }
    Ok(bytes)
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    let output_error = |_| (3, "cannot write timeline".to_owned());
    if args.len() == 1 && matches!(args[0].to_str(), Some("--help" | "-h")) {
        writeln!(out, "{HELP}").map_err(output_error)?;
        return out.flush().map_err(output_error);
    }

    let usage = || invalid("invalid timeline arguments. See cargo verificable timeline --help");
    let mut args = args.into_iter();
    let (mut file, mut scenario, mut html) = (None, None, None);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--") if file.is_none() && args.len() == 1 => {
                file = args.next();
                break;
            }
            Some("--scenario") if scenario.is_none() => {
                let name = args
                    .next()
                    .and_then(|s| s.into_string().ok())
                    .ok_or_else(usage)?;
                if name.is_empty() || name.starts_with('-') {
                    return Err(usage());
                }
                scenario = Some(name);
            }
            Some("--format") if html.is_none() => {
                html = Some(match args.next().as_deref().and_then(|s| s.to_str()) {
                    Some("text") => false,
                    Some("html") => true,
                    _ => return Err(usage()),
                });
            }
            _ if file.is_none() && (arg == "-" || !arg.as_encoded_bytes().starts_with(b"-")) => {
                file = Some(arg);
            }
            _ => return Err(usage()),
        }
    }
    let file = file.ok_or_else(usage)?;
    let bytes = if file == "-" {
        read(io::stdin().lock())?
    } else {
        read(File::open(file).map_err(|_| invalid("cannot open timeline evidence"))?)?
    };
    let views = evidence::load(&bytes, scenario.as_deref()).map_err(invalid)?;
    render::write(&mut out, &views, html.unwrap_or(false)).map_err(output_error)?;
    out.flush().map_err(output_error)
}
