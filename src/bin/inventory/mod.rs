//! Trusted, single-target Cargo inventory. Ordinary scan stays file-only.
//!
//! `inventory_complete` concerns discovery of module functions and methods.
//! `verified` requires a nonempty, complete set of proved active declarations
//! and every reviewed requirement. `project_verified` is always false.
//! A review pins one member and target across build configurations. Each run
//! derives its own cfg, source membership and audited theorems.
mod build;
mod cfg;
mod fingerprint;
mod options;
mod proof;
mod report;
mod snapshot;
mod source;

use build::Build;
use options::Options;
use report::Review;
use std::ffi::OsString;

type Failure = (u8, String);

fn input(reason: &str) -> Failure {
    (2, reason.to_owned())
}

fn tool(reason: &str) -> Failure {
    (3, reason.to_owned())
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("-h" | "--help")) {
        println!("{}", options::HELP);
        return Ok(());
    }
    let json = args.iter().any(|a| a == "--json");
    let mut required = None;
    let result = (|| {
        let opts = Options::parse(args).map_err(input)?;
        required = opts.required.as_deref().map(Review::read).transpose()?;
        let mut build = Build::run(&opts, required.as_ref().map(|r| &r.build))?;
        let mut inventory = source::discover(&mut build);
        if !build.cfg.publishable() {
            return Err(tool(
                "Cannot report custom cfg values absent from the inspected source predicates.",
            ));
        }
        if opts.prove {
            if verificable::incremental::active() {
                if inventory.unresolved.is_empty() {
                    let ids =
                        fingerprint::Fingerprints::new(&inventory.sources, &build.context.settings);
                    verificable::incremental::bind(ids.build_sha256.as_bytes());
                } else {
                    verificable::incremental::bypass();
                }
            }
            proof::prove(
                &mut inventory,
                &build.context.settings.identity.edition,
                &opts,
            );
        }
        build.snapshot.confirm()?;
        Ok((opts, build, inventory))
    })();
    let (opts, build, inventory) = result.inspect_err(|failure| {
        if json {
            report::failure(required.as_ref(), failure);
        }
    })?;
    report::print(
        &build.context,
        &inventory,
        required.as_ref(),
        opts.prove,
        json,
    )
}
