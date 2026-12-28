//! Decide what overlapping calls of an `async fn` can show, refuse code
//! whose order cannot be controlled, and write its checker.
use super::{
    Class, Method, MethodStatus,
    analyze::{Kind, Mentions, Node, Plan, Traits},
    contract::{self, Contracts},
    types::{Param, Pass, Types},
};
use std::fmt::Write as _;

/// How the methods for overlapping calls apply to one function.
#[derive(Default)]
pub(super) struct Overlap {
    /// Methods that cannot or need not run, and why.
    pub skipped: Vec<(Method, MethodStatus, String)>,
    /// False when nothing that the function awaits can suspend it.
    pub waits: bool,
    /// Limits of the result that a reader must know.
    pub notes: Vec<String>,
}

/// Std macros that expand to nothing but calls of the function's own tokens.
const MACROS: [&str; 26] = [
    "assert",
    "assert_eq",
    "assert_ne",
    "concat",
    "dbg",
    "debug_assert",
    "debug_assert_eq",
    "debug_assert_ne",
    "eprint",
    "eprintln",
    "format",
    "format_args",
    "line",
    "matches",
    "panic",
    "pin",
    "print",
    "println",
    "ready",
    "stringify",
    "todo",
    "unimplemented",
    "unreachable",
    "vec",
    "write",
    "writeln",
];

const SYNC: [&str; 14] = [
    "Arc",
    "Weak",
    "Mutex",
    "MutexGuard",
    "RwLock",
    "RwLockReadGuard",
    "RwLockWriteGuard",
    "Condvar",
    "WaitTimeoutResult",
    "LockResult",
    "PoisonError",
    "TryLockError",
    "TryLockResult",
    "atomic",
];

/// Only these paths of std::sync and tokio have a replacement.
fn replaced(path: &[String], glob: bool) -> Result<(), String> {
    let names: Vec<_> = path.iter().map(String::as_str).collect();
    let known = match names.as_slice() {
        ["std", "thread", ..] => {
            return Err("uses std::thread, whose order cannot be controlled".into());
        }
        ["std", "fs" | "os", ..]
        | ["std", "net", "TcpListener" | "TcpStream" | "UdpSocket", ..]
        | ["std", "process", "Command", ..] => {
            return Err(format!(
                "uses {}, whose effects outside the arguments are not checked after other calls or a drop",
                path.join("::")
            ));
        }
        ["std", "net" | "process"] => !glob,
        ["std"] | ["std", "sync"] => !glob,
        ["std", "sync", name, ..] => SYNC.contains(name),
        ["tokio", rest @ ..] => {
            let known = matches!(
                rest,
                [] | ["sync"]
                    | ["sync", "Mutex", ..]
                    | ["sync", "MutexGuard"]
                    | ["task"]
                    | ["task", "yield_now"]
            );
            known && !glob
        }
        _ => true,
    };
    match known {
        true => Ok(()),
        false => Err(format!(
            "uses {}{}, which has no replacement that controls the order. Replaced are Arc, Mutex, RwLock, Condvar and atomic from std::sync, tokio::sync::Mutex and tokio::task::yield_now",
            path.join("::"),
            if glob { "::*" } else { "" }
        )),
    }
}

/// Follow imports, so that an alias still names the real item.
fn resolve(path: &[String], types: &Types) -> Vec<String> {
    let mut path = path.to_vec();
    for _ in 0..4 {
        match types.imports.get(&path[0]) {
            Some(full) if full[0] != path[0] => drop(path.splice(..1, full.iter().cloned())),
            Some(full) if full.len() > 1 => {
                path.splice(..1, full.iter().cloned());
                break;
            }
            _ => break,
        }
    }
    if matches!(path[0].as_str(), "core" | "alloc") {
        path[0] = "std".into();
    }
    path
}

/// Why the order of this code cannot be controlled. The test program also
/// replaces std and tokio as a whole, so anything overlooked here does not
/// compile there. It never runs with the original types.
pub(super) fn refuse(kept: &[&Node], types: &Types) -> Result<(), String> {
    let local: Vec<_> = kept
        .iter()
        .filter_map(|node| match &node.kind {
            Kind::MacroRules(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    for node in kept {
        match &node.kind {
            Kind::ExternCrate => {
                return Err("uses `extern crate`, which can bring in unreplaced types".into());
            }
            Kind::State(name) => {
                return Err(format!(
                    "uses the static {name}, whose value would carry over from one input to the next"
                ));
            }
            Kind::Use(paths, globs) => {
                for path in paths {
                    replaced(&resolve(path, types), false)?;
                }
                for path in globs {
                    replaced(&resolve(path, types), true)?;
                }
                continue;
            }
            _ => {}
        }
        let mentions = &node.mentions;
        if mentions.names.contains("use") {
            return Err("has a `use` inside another item, which cannot be followed".into());
        }
        if mentions.names.contains("thread_local") {
            return Err("uses thread_local!, which has no replacement".into());
        }
        for name in &mentions.macros {
            if !MACROS.contains(&name.as_str()) && !local.contains(&name.as_str()) {
                return Err(format!(
                    "calls {name}!, which cannot be expanded here and could hide an .await or a lock"
                ));
            }
        }
        let mut paths: Vec<_> = mentions.paths.iter().collect();
        paths.sort_unstable();
        for path in paths {
            replaced(&resolve(path, types), false)?;
        }
    }
    let tokio = tokio(kept);
    for name in [
        "blocking_lock",
        "lock_owned",
        "try_lock_owned",
        "blocking_lock_owned",
    ] {
        if tokio && kept.iter().any(|node| node.mentions.names.contains(name)) {
            return Err(format!(
                "uses {name} of a tokio Mutex, which has no replacement"
            ));
        }
    }
    Ok(())
}

pub(super) fn tokio(kept: &[&Node]) -> bool {
    kept.iter()
        .any(|node| node.mentions.names.contains("tokio"))
}

impl Overlap {
    pub fn new(
        kept: &[&Node],
        types: &Types,
        params: &[Param],
        contracts: &Contracts,
        own: &Mentions,
        reached: Traits,
    ) -> Self {
        let changes = params
            .iter()
            .any(|p| p.shared() && types.changes(&p.storage));
        let mentions = |name: &str| kept.iter().any(|node| node.mentions.names.contains(name));
        // Only these can return Pending. A hand-written future names Poll.
        let waits = tokio(kept) || ["Poll", "poll_fn", "pending"].iter().any(|n| mentions(n));
        let hidden = kept
            .iter()
            .any(|node| matches!(&node.kind, Kind::MacroRules(name) if own.macros.contains(name)));
        let awaits = own.traits.awaits || hidden && reached.awaits;
        let mut skipped = Vec::new();
        let mut skip = |method, status, reason: &str| skipped.push((method, status, reason.into()));
        // The caller can keep a copy of an Arc inside such an argument.
        let hands_over = |p: &&Param| !p.shared() && types.shares(&p.storage);
        let handed = params.iter().find(hands_over);
        let lost = |param: &Param| {
            format!(
                "other calls can share the Arc inside {}, but each call got its own here. Take it as &T or Arc<T>",
                param.name
            )
        };
        if let Some(param) = handed {
            skip(Method::Schedules, MethodStatus::Missing, &lost(param));
        } else if !changes {
            skip(
                Method::Schedules,
                MethodStatus::NotApplicable,
                "no argument is shared state that a call can change",
            );
        }
        let taken = params
            .iter()
            .find(|p| hands_over(p) && p.pass == Pass::Value);
        if let Some(param) = taken.filter(|_| awaits && waits) {
            skip(Method::Cancellation, MethodStatus::Missing, &lost(param));
        } else if !changes && !params.iter().any(Param::mutable) {
            skip(
                Method::Cancellation,
                MethodStatus::NotApplicable,
                "no argument that a call can change outlives it",
            );
        } else if !awaits {
            skip(
                Method::Cancellation,
                MethodStatus::NotApplicable,
                "it has no .await, so it cannot stop midway",
            );
        } else if !waits {
            skip(
                Method::Cancellation,
                MethodStatus::NotApplicable,
                "nothing that it awaits can wait, so it cannot stop midway",
            );
        } else if contracts.invariant.is_none() {
            skip(
                Method::Cancellation,
                MethodStatus::Missing,
                "add #[cfg_attr(any(), verificable::cancel_invariant(CONDITION))] with what must hold after a call is dropped",
            );
        }
        let mut notes = Vec::new();
        if reached.weak
            && kept
                .iter()
                .any(|n| n.mentions.names.iter().any(|n| n.starts_with("Atomic")))
        {
            notes.push("weaker memory orderings were tested as SeqCst".into());
        }
        if params.iter().any(|p| types.tokio_lock(&p.storage)) {
            notes.push("every tokio lock().await can wait, although tokio only does that for a free lock when the task used up its budget".into());
        }
        Self {
            skipped,
            waits,
            notes,
        }
    }
}

/// Positions of the arguments in the generated tuples: shared, by value and
/// by mutable reference.
fn places(params: &[Param]) -> Vec<(char, usize, &Param)> {
    let mut counts = [0; 3];
    params
        .iter()
        .map(|param| {
            let group = match param.pass {
                Pass::Shared | Pass::Counted => 0,
                Pass::Value => 1,
                Pass::Mutable => 2,
            };
            counts[group] += 1;
            (['s', 'v', 'm'][group], counts[group] - 1, param)
        })
        .collect()
}

fn local(param: &Param) -> &str {
    match param.name.as_str() {
        "self" => "verificable_self",
        name => name,
    }
}

/// Bind the names in a contract. As in hax, an argument stands for the state
/// before the call. Shared state is always the current one.
fn bindings(params: &[Param], post: bool) -> String {
    let mut out = String::new();
    for (group, i, param) in places(params) {
        let view = param.view;
        let value = match (group, param.pass) {
            (_, Pass::Counted) => format!("verificable_shared.{i}.clone()"),
            ('s', _) => format!("&verificable_shared.{i}{view}"),
            ('v', _) => format!("verificable_own.0.{i}"),
            _ => format!("&verificable_own.1.{i}{view}"),
        };
        let _ = writeln!(out, "let {} = {value};", local(param));
        if post && param.mutable() {
            let _ = writeln!(
                out,
                "let verificable_final_{} = &verificable_mutable.{i}{view};",
                param.name
            );
        }
    }
    out
}

/// In an invariant, names stand for the final state. `old(...)` evaluates
/// its argument on the state before the calls.
fn invariant_bindings(params: &[Param], old: bool) -> String {
    let mut out = String::new();
    let (shared, mutable) = match old {
        true => ("verificable_before", "verificable_own.1"),
        false => ("verificable_shared", "verificable_mutable"),
    };
    for (group, i, param) in places(params) {
        let place = if group == 's' { shared } else { mutable };
        if group != 'v' {
            let _ = writeln!(out, "let {} = &{place}.{i}{};", local(param), param.view);
        }
    }
    out
}

pub(super) fn checker(index: usize, name: &str, plan: &Plan) -> Result<String, String> {
    let owner = plan.owner.as_deref();
    let places = places(&plan.params);
    let list = |wanted: char, item: &dyn Fn(usize, usize, &Param) -> String| -> String {
        let all = places.iter().enumerate();
        all.filter(|(_, (group, ..))| *group == wanted)
            .map(|(at, (_, i, param))| item(at, *i, param) + ", ")
            .collect()
    };
    let storage = |_: usize, _: usize, p: &Param| p.storage.clone();
    let built = |at: usize, _: usize, _: &Param| format!("verificable_{at}");
    let build = |_: usize, _: usize, _: &Param| "crate::rt::Arb::arb(s)".to_owned();
    let show = |prefix: &str, wanted| {
        list(wanted, &|_, i, p| {
            format!(
                "({:?}.into(), crate::rt::Arb::show(&mut {prefix}.{i}))",
                p.name
            )
        })
    };
    let own: String = places
        .iter()
        .enumerate()
        .filter(|(_, (group, ..))| *group != 's')
        .map(|(at, _)| format!("let verificable_{at} = crate::rt::Arb::arb(s); "))
        .collect();
    let mut out = format!(
        "type Shared{index} = ({});\ntype Value{index} = ({});\ntype Mutable{index} = ({});\n\
         fn shared_{index}(s: &mut crate::choices::Source) -> Shared{index} {{ ({}) }}\n\
         fn own_{index}(s: &mut crate::choices::Source) -> (Value{index}, Mutable{index}) {{ {own}(({}), ({})) }}\n\
         fn show_shared_{index}(verificable_args: &mut Shared{index}) -> crate::rt::Input {{ ::std::vec![{}] }}\n\
         fn show_own_{index}(verificable_args: &mut (Value{index}, Mutable{index})) -> crate::rt::Input {{ ::std::vec![{}{}] }}\n",
        list('s', &storage),
        list('v', &storage),
        list('m', &storage),
        list('s', &build),
        list('v', &built),
        list('m', &built),
        show("verificable_args", 's'),
        show("verificable_args.0", 'v'),
        show("verificable_args.1", 'm'),
    );
    let arguments: Vec<_> = places
        .iter()
        .map(|(group, i, param)| match (group, param.pass) {
            (_, Pass::Counted) => format!("verificable_shared.{i}.clone()"),
            ('s', _) => format!("&verificable_shared.{i}{}", param.view),
            ('v', _) => format!("verificable_value.{i}"),
            _ => format!("&mut verificable_mutable.{i}{}", param.view),
        })
        .collect();
    let mut call = format!("super::{name}({})", arguments.join(", "));
    if plan.unsafe_call {
        call = format!("unsafe {{ {call} }}");
    }
    if !plan.classes.contains(&Class::Async) {
        call = format!("async {{ {call} }}");
    }
    let mut check = String::new();
    if let Some((pattern, body)) = &plan.contracts.ensures {
        let condition = contract::rewrite(body.clone(), &plan.params, owner, true)?;
        let _ = write!(
            check,
            "let verificable_shown = crate::rt::guard(|| crate::rt::Shown(&verificable_result).text())\
             .unwrap_or(::std::option::Option::None);\n\
             let verificable_own = verificable_call.again();\n\
             verificable_call.ensures(verificable_shown, || -> bool {{\n{}let {pattern} = verificable_result;\n{condition}\n}});\n",
            bindings(&plan.params, true),
        );
    }
    let _ = write!(
        out,
        "fn call_{index}(verificable_call: crate::tasks::Call<(Value{index}, Mutable{index})>, verificable_shared: &'static Shared{index}, \
         verificable_value: Value{index}, verificable_mutable: &'static mut Mutable{index}) -> crate::tasks::Running {{\n\
         ::std::boxed::Box::pin(async move {{\n\
         use crate::{{rt::NoDebug as _, tasks::Local as _}};\n\
         let verificable_future = {call};\n\
         verificable_call.start(crate::tasks::Sent(&verificable_future).sent());\n\
         let verificable_result = verificable_future.await;\n{check}}})\n}}\n",
    );
    let mut requires = "::std::option::Option::None".to_owned();
    if let Some(body) = &plan.contracts.requires {
        let condition = contract::rewrite(body.clone(), &plan.params, owner, false)?;
        let _ = write!(
            out,
            "fn requires_{index}(verificable_shared: &Shared{index}, verificable_own: (Value{index}, Mutable{index})) -> bool {{\n{}{condition}\n}}\n",
            bindings(&plan.params, false),
        );
        requires = format!("::std::option::Option::Some(requires_{index})");
    }
    let mut invariant = "::std::option::Option::None".to_owned();
    if let Some(body) = &plan.contracts.invariant {
        let old = invariant_bindings(&plan.params, true);
        let condition = contract::rewrite_invariant(body.clone(), &plan.params, owner, &old)?;
        let _ = write!(
            out,
            "fn invariant_{index}(verificable_shared: &Shared{index}, verificable_mutable: &Mutable{index}, \
             verificable_before: &Shared{index}, verificable_own: (Value{index}, Mutable{index})) -> bool {{\n{}{condition}\n}}\n",
            invariant_bindings(&plan.params, false),
        );
        invariant = format!("::std::option::Option::Some(invariant_{index})");
    }
    let _ = write!(
        out,
        "const FUNCTION_{index}: crate::tasks::Function<Shared{index}, Value{index}, Mutable{index}> = crate::tasks::Function {{\n\
         shared: shared_{index}, own: own_{index}, show_shared: show_shared_{index}, show_own: show_own_{index},\n\
         requires: {requires}, call: call_{index}, invariant: {invariant} }};\n\
         pub fn input_{index}(s: &mut crate::choices::Source) -> crate::rt::Input {{ crate::tasks::input(s, &FUNCTION_{index}) }}\n\
         pub fn run_{index}(s: &mut crate::choices::Source) -> crate::rt::Verdict {{ crate::tasks::run(s, &FUNCTION_{index}) }}\n",
    );
    Ok(out)
}
