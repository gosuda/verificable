//! Locate directly declared fallible operations in one Rust source file.
//! Support public free functions, public inherent methods and `std::io::Write`
//! impls returning an I/O result or a `Result` with `String` or `&'static str`.
//! Only a `write` of one named `&[u8]` returning an I/O byte count takes a prefix.
//! Names include inline modules and the impl type. No macro expansion,
//! cross-file resolution, call-site rewriting or execution happens here.

mod instrument;
mod names;
mod signature;
#[cfg(test)]
mod tests;

use names::{Names, ident};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use signature::attribute_hold;
use std::{collections::BTreeMap, fmt::Write, ops::Range};
use syn::{
    Attribute, Block, ImplItem, Item, ItemImpl, Signature, TraitItem, Type, Visibility,
    spanned::Spanned,
};

/// A location is only eligible when `reason` is absent. Offsets used for
/// editing stay private and refer to exactly the bytes hashed at discovery.
/// A deserialized site can be reported but has no edit to apply.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Site {
    pub id: String,
    pub file: String,
    pub function: String,
    pub line: usize,
    pub end_line: usize,
    pub write: bool,
    pub reason: Option<String>,
    #[serde(skip)]
    edit: Option<Edit>,
}

#[derive(Clone, Debug)]
struct Edit {
    block: Range<usize>,
    output: Range<usize>,
    asynchronous: bool,
    error: Error,
    buffer: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Error {
    Io,
    String,
    StaticStr,
}

fn identity(file: &str, name: &str, start: usize, digest: &[u8; 32]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"verificable-fault-site-v1\0");
    hash.update(file);
    hash.update([0]);
    hash.update(name);
    hash.update([0]);
    hash.update((start as u64).to_le_bytes());
    hash.update(digest);
    let mut id = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(id, "{byte:02x}").unwrap();
    }
    id
}

type Hold = Option<&'static str>;

struct Discovery<'a> {
    file: &'a str,
    digest: [u8; 32],
    offset: usize,
    counts: BTreeMap<String, usize>,
    sites: Vec<Site>,
}

struct Scope<'a> {
    prefix: String,
    names: &'a Names,
    owner: Option<&'a ItemImpl>,
    hold: Hold,
}

/// Inspect a project-relative file. A parse failure cannot establish that
/// the file contains no operations.
pub(super) fn discover(file: &str, source: &str) -> Result<Vec<Site>, String> {
    verificable::check_source_limits(source).map_err(|e| e.to_string())?;
    let syntax = syn::parse_file(source).map_err(|e| format!("cannot parse {file}: {e}"))?;
    // syn strips both prefixes before assigning spans, retaining the newline.
    let offset = usize::from(source.starts_with('\u{feff}')) * '\u{feff}'.len_utf8()
        + syntax.shebang.as_ref().map_or(0, String::len);
    let mut scan = Discovery {
        file,
        digest: Sha256::digest(source).into(),
        offset,
        counts: BTreeMap::new(),
        sites: Vec::new(),
    };
    let test = file
        .split(['/', '\\'])
        .any(|s| matches!(s, "tests" | "tests.rs" | "benches"));
    let hold = test
        .then_some("test or benchmark source")
        .or_else(|| attribute_hold(&syntax.attrs));
    scan.items(&syntax.items, String::new(), hold);
    for site in &mut scan.sites {
        if scan.counts[&site.function] > 1 {
            site.reason = Some("ambiguous qualified function name".into());
            site.edit = None;
            site.write = false;
        }
    }
    Ok(scan.sites)
}

impl Discovery<'_> {
    fn items(&mut self, items: &[Item], prefix: String, hold: Hold) {
        let scope = Scope {
            prefix,
            names: &Names::collect(items),
            owner: None,
            hold,
        };
        for item in items {
            match item {
                Item::Fn(f) => self.function(&scope, &f.attrs, &f.vis, &f.sig, &f.block),
                Item::Mod(m) => {
                    let Some((_, children)) = &m.content else {
                        continue;
                    };
                    let name = ident(&m.ident);
                    let hold = hold
                        .or_else(|| (name == "tests").then_some("test module"))
                        .or_else(|| m.unsafety.is_some().then_some("unsafe module"))
                        .or_else(|| attribute_hold(&m.attrs));
                    self.items(children, format!("{}{name}::", scope.prefix), hold);
                }
                Item::Impl(owner) => {
                    let mut hold = hold.or_else(|| attribute_hold(&owner.attrs));
                    let ty = match &*owner.self_ty {
                        Type::Path(p) if p.qself.is_none() && p.path.segments.len() == 1 => {
                            ident(&p.path.segments[0].ident)
                        }
                        _ => {
                            hold = Some("unsupported or ambiguous impl type");
                            "<impl>".into()
                        }
                    };
                    let methods = Scope {
                        prefix: format!("{}{ty}::", scope.prefix),
                        names: scope.names,
                        owner: Some(owner),
                        hold,
                    };
                    for member in &owner.items {
                        if let ImplItem::Fn(f) = member {
                            self.function(&methods, &f.attrs, &f.vis, &f.sig, &f.block);
                        }
                    }
                }
                Item::Trait(t) => {
                    let methods = Scope {
                        prefix: format!("{}{}::", scope.prefix, ident(&t.ident)),
                        hold: Some("default trait method needs a concrete implementation"),
                        ..scope
                    };
                    for member in &t.items {
                        if let TraitItem::Fn(f) = member
                            && let Some(block) = &f.default
                        {
                            self.function(
                                &methods,
                                &f.attrs,
                                &Visibility::Inherited,
                                &f.sig,
                                block,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn function(
        &mut self,
        scope: &Scope<'_>,
        attrs: &[Attribute],
        vis: &Visibility,
        sig: &Signature,
        block: &Block,
    ) {
        let function = format!("{}{}", scope.prefix, ident(&sig.ident));
        *self.counts.entry(function.clone()).or_default() += 1;
        if !scope.names.candidate(sig) {
            return;
        }
        let braces = block.brace_token.span;
        let start = self.offset + braces.open().byte_range().start;
        let end = self.offset + braces.close().byte_range().end;
        let hold = scope.hold.or_else(|| attribute_hold(attrs)).or_else(|| {
            attrs
                .iter()
                .any(|a| matches!(a.style, syn::AttrStyle::Inner(_)))
                .then_some("inner function attribute would change scope")
        });
        let result = match hold {
            Some(reason) => Err(reason),
            None => scope.check(vis, sig, block).map(|(ty, error, buffer)| {
                let output = ty.span().byte_range();
                Edit {
                    block: start..end,
                    output: self.offset + output.start..self.offset + output.end,
                    asynchronous: sig.asyncness.is_some(),
                    error,
                    buffer,
                }
            }),
        };
        self.sites.push(Site {
            id: identity(self.file, &function, start, &self.digest),
            file: self.file.to_owned(),
            function,
            line: sig.fn_token.span.start().line,
            end_line: braces.close().end().line,
            write: result.as_ref().is_ok_and(|e| e.buffer.is_some()),
            reason: result.as_ref().err().map(|s| (*s).to_owned()),
            edit: result.ok(),
        });
    }
}
