//! Decide what overlapping calls of an `async fn` can show, and write its
//! checker.
use super::{
    Class, Method, MethodStatus,
    analyze::Plan,
    contract::{self, Contracts},
    mentions::Mentions,
    objects::Objects,
    types::{Param, Pass, Types},
};
use std::{collections::HashSet, fmt::Write as _};

/// How the methods for overlapping calls apply to one function.
#[derive(Default)]
pub(super) struct Overlap {
    /// Run only the input on a fresh Tokio runtime, outside the scheduler.
    pub real_tokio: bool,
    /// Methods that cannot or need not run, and why.
    pub skipped: Vec<(Method, MethodStatus, String)>,
    /// False when nothing that the function awaits can suspend it.
    pub waits: bool,
    /// Limits of the result that a reader must know.
    pub notes: Vec<String>,
}

impl Overlap {
    pub fn tokio(operation: &str, invariant: bool) -> Self {
        let mut notes = vec![
            "PBT uses a fresh current-thread Tokio 1.55.1 runtime per input. Replay repeats only the input. Task order and timing can change".into(),
            "the check covers the returned future and propagated panics. Outstanding tasks are dropped when the runtime shuts down".into(),
        ];
        if invariant {
            notes.push("cancel_invariant is checked only after a completed call".into());
        }
        Self {
            real_tokio: true,
            skipped: vec![
                (
                    Method::Schedules,
                    MethodStatus::NotApplicable,
                    format!(
                        "{operation} is outside the controlled model. No schedules were tested"
                    ),
                ),
                (
                    Method::Cancellation,
                    MethodStatus::NotApplicable,
                    format!(
                        "{operation} is outside the controlled model. No cancellation points were tested"
                    ),
                ),
                (
                    Method::Miri,
                    MethodStatus::Missing,
                    "the isolated Miri checker cannot run the real Tokio runtime".into(),
                ),
            ],
            notes,
            ..Default::default()
        }
    }

    pub fn new(
        reached: &Mentions,
        macros: &HashSet<String>,
        types: &Types,
        params: &[Param],
        contracts: &Contracts,
        own: &Mentions,
    ) -> Self {
        let changes = params.iter().any(|p| p.shared() && p.changes);
        // Only these can return Pending. A hand-written future names Poll.
        let waits = ["tokio", "Poll", "poll_fn", "pending"]
            .iter()
            .any(|name| reached.names.contains(*name));
        let hidden = macros.iter().any(|name| own.names.contains(name));
        let awaits = own.traits.awaits || hidden && reached.traits.awaits;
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
        if reached.traits.weak && reached.names.iter().any(|n| n.starts_with("Atomic")) {
            notes.push("weaker memory orderings were tested as SeqCst".into());
        }
        if params.iter().any(|p| types.tokio_lock(&p.storage)) {
            notes.push("every tokio lock().await can wait, although tokio only does that for a free lock when the task used up its budget".into());
        }
        Self {
            real_tokio: false,
            skipped,
            waits,
            notes,
        }
    }
}

/// Keep the original reason, including the argument or dependency at fault.
pub(super) fn advise(reason: String) -> String {
    format!(
        "{reason}. For a separate PBT with your own inputs and dependencies, enable the `tokio` feature and register verificable::dst_test!(name, tokio, ...) in tests/verificable_dst.rs"
    )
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

/// The arguments in the generated tuples. The selection of the objects is the
/// last value of each call.
struct Stored<'a> {
    params: &'a [Param],
    objects: Objects,
}

impl Stored<'_> {
    /// Where the values of one call keep their selection.
    fn selection(&self, values: &str) -> String {
        let by_value = self.params.iter().filter(|p| p.pass == Pass::Value);
        format!("{values}.{}", by_value.count())
    }

    /// The object of the shared argument `at` in a tuple of all objects.
    fn place(&self, at: usize, tuple: &str, values: &str) -> String {
        let places = places(self.params);
        let object = |at: usize| format!("{tuple}.{}", places[at].1);
        self.objects.place(at, &self.selection(values), &object)
    }
}

/// Bind the names in a contract. As in hax, an argument stands for the state
/// before the call. For shared state that changes, that is the state when
/// this call started. `copies` holds it in `ensures`.
fn bindings(stored: &Stored<'_>, copies: Option<&[usize]>) -> String {
    let mut out = String::new();
    let live = |at| stored.place(at, "verificable_shared", "verificable_own.0");
    for (at, (group, i, param)) in places(stored.params).into_iter().enumerate() {
        let view = param.view;
        let copy = copies.and_then(|copies| copies.iter().position(|copy| *copy == at));
        let value = match (group, param.pass, copy) {
            (_, Pass::Counted, Some(i)) => format!("verificable_before.{i}.clone()"),
            (_, Pass::Counted, None) => format!("{}.clone()", live(at)),
            ('s', _, Some(i)) => format!("&verificable_before.{i}{view}"),
            ('s', _, None) => format!("&{}{view}", live(at)),
            ('v', ..) => format!("verificable_own.0.{i}"),
            _ => format!("&verificable_own.1.{i}{view}"),
        };
        let unused = group == 's' && param.changes && copies.is_some() && copy.is_none();
        if !unused {
            let _ = writeln!(out, "let {} = {value};", local(param));
        }
        if copies.is_some() && param.settles() {
            let place = match group {
                's' => live(at),
                _ => format!("verificable_mutable.{i}"),
            };
            let _ = writeln!(
                out,
                "let verificable_final_{} = &{place}{view};",
                param.name
            );
        }
    }
    out
}

/// In an invariant, names stand for the final state. `old(...)` evaluates
/// its argument on the state before the calls.
fn invariant_bindings(stored: &Stored<'_>, old: bool) -> String {
    let mut out = String::new();
    let (shared, mutable) = match old {
        true => ("verificable_before", "verificable_own.1"),
        false => ("verificable_shared", "verificable_mutable"),
    };
    for (at, (group, i, param)) in places(stored.params).into_iter().enumerate() {
        let place = match group {
            's' => stored.place(at, shared, "verificable_own.0"),
            _ => format!("{mutable}.{i}"),
        };
        if group != 'v' {
            let _ = writeln!(out, "let {} = &{place}{};", local(param), param.view);
        }
    }
    out
}

pub(super) fn checker(index: usize, name: &str, plan: &Plan) -> Result<String, String> {
    if !plan.bindings.is_empty() {
        return Err("async generic calls require the real Tokio PBT runner".into());
    }
    let owner = plan.owner.as_deref();
    let stored = Stored {
        params: &plan.params,
        objects: Objects::new(&plan.params, false),
    };
    let objects = &stored.objects;
    let places = places(&plan.params);
    let list = |wanted: char, item: &dyn Fn(usize, usize, &Param) -> String| -> String {
        let all = places.iter().enumerate();
        all.filter(|(_, (group, ..))| *group == wanted)
            .map(|(at, (_, i, param))| item(at, *i, param) + ", ")
            .collect()
    };
    let storage = |_: usize, _: usize, p: &Param| p.storage.clone();
    let built = |at: usize, _: usize, _: &Param| format!("verificable_{at}");
    let build = |at: usize, _: usize, _: &Param| format!("crate::rt::Arb::arb(s.argument({at}))");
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
        .map(|(at, _)| format!("let verificable_{at} = crate::rt::Arb::arb(s.argument({at})); "))
        .collect();
    let mut out = format!(
        "type Shared{index} = ({});\ntype Value{index} = ({}{});\ntype Mutable{index} = ({});\n\
         fn shared_{index}(s: &mut crate::choices::Source) -> Shared{index} {{ ({}) }}\n\
         fn own_{index}(s: &mut crate::choices::Source) -> (Value{index}, Mutable{index}) {{ {own}(({}{}), ({})) }}\n\
         fn show_shared_{index}(verificable_args: &mut Shared{index}) -> crate::rt::Input {{ ::std::vec![{}] }}\n\
         fn show_own_{index}(verificable_args: &mut (Value{index}, Mutable{index})) -> crate::rt::Input {{\n\
         let mut verificable_input = ::std::vec![{}{}];\n{}verificable_input }}\n",
        list('s', &storage),
        list('v', &storage),
        objects.kind(),
        list('m', &storage),
        list('s', &build),
        list('v', &built),
        objects.build(),
        list('m', &built),
        show("verificable_args", 's'),
        show("verificable_args.0", 'v'),
        show("verificable_args.1", 'm'),
        objects.show(
            name,
            &plan.params,
            &stored.selection("verificable_args.0"),
            "verificable_input"
        ),
    );
    let live = |at| stored.place(at, "verificable_shared", "verificable_value");
    let arguments: Vec<_> = places
        .iter()
        .enumerate()
        .map(|(at, (group, i, param))| match (group, param.pass) {
            (_, Pass::Counted) => format!("{}.clone()", live(at)),
            ('s', _) => format!("&{}{}", live(at), param.view),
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
    // Which shared arguments a contract reads. Their locks must be free.
    let shared = |names: &HashSet<String>| -> Vec<usize> {
        let all = places.iter().enumerate();
        all.filter(|(_, (group, _, p))| *group == 's' && p.changes && names.contains(&p.name))
            .map(|(at, _)| at)
            .collect()
    };
    let copy = |at: &usize| {
        let place = stored.place(*at, "verificable_shared", "verificable_own.0");
        format!("crate::rt::Arb::copy(&{place})")
    };
    let free = |all: Vec<usize>| -> String {
        let one = |at: &usize| format!(" && {}.is_some()", copy(at));
        let all: String = all.iter().map(one).collect();
        format!("|verificable_shared, verificable_own| true{all}")
    };
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let mut check = String::new();
    if let Some((pattern, body)) = &plan.contracts.ensures {
        let names = contract::states(body);
        (before, after) = (shared(&names.0), shared(&names.1));
        let condition = contract::rewrite(body.clone(), &plan.params, owner, true)?;
        let _ = write!(
            check,
            "let verificable_shown = crate::rt::guard(|| crate::rt::Shown(&verificable_result).text())\
             .unwrap_or(::std::option::Option::None);\n\
             let verificable_own = verificable_call.again();\n\
             verificable_call.ensures(verificable_shown, |verificable_before| -> bool {{\n{}let {pattern} = verificable_result;\n{condition}\n}});\n",
            bindings(&stored, Some(&before)),
        );
    }
    let kinds: String = before
        .iter()
        .map(|at| places[*at].2.storage.clone() + ", ")
        .collect();
    let copies: String = before.iter().map(|at| copy(at) + "?, ").collect();
    let _ = write!(
        out,
        "type Before{index} = ({kinds});\n\
         fn before_{index}(verificable_shared: &Shared{index}, verificable_own: &(Value{index}, Mutable{index})) -> ::std::option::Option<Before{index}> {{ ::std::option::Option::Some(({copies})) }}\n\
         fn call_{index}(verificable_call: crate::tasks::Call<(Value{index}, Mutable{index}), Before{index}>, verificable_shared: &'static Shared{index}, \
         verificable_value: Value{index}, verificable_mutable: &'static mut Mutable{index}) -> crate::tasks::Running {{\n\
         ::std::boxed::Box::pin(async move {{\n\
         use crate::{{rt::NoDebug as _, tasks::Local as _}};\n\
         let verificable_future = {call};\n\
         verificable_call.start(crate::tasks::Sent(&verificable_future).sent());\n\
         let verificable_result = verificable_future.await;\n{check}}})\n}}\n",
    );
    let mut requires = "::std::option::Option::None".to_owned();
    let mut needed = Vec::new();
    if let Some(body) = &plan.contracts.requires {
        needed = shared(&contract::states(body).0);
        let condition = contract::rewrite(body.clone(), &plan.params, owner, false)?;
        let _ = write!(
            out,
            "fn requires_{index}(verificable_shared: &Shared{index}, verificable_own: (Value{index}, Mutable{index})) -> bool {{\n{}{condition}\n}}\n",
            bindings(&stored, None),
        );
        requires = format!("::std::option::Option::Some(requires_{index})");
    }
    let mut invariant = "::std::option::Option::None".to_owned();
    if let Some(body) = &plan.contracts.invariant {
        let old = invariant_bindings(&stored, true);
        let condition = contract::rewrite_invariant(body.clone(), &plan.params, owner, &old)?;
        let _ = write!(
            out,
            "fn invariant_{index}(verificable_shared: &Shared{index}, verificable_mutable: &Mutable{index}, \
             verificable_before: &Shared{index}, verificable_own: (Value{index}, Mutable{index})) -> bool {{\n{}{condition}\n}}\n",
            invariant_bindings(&stored, false),
        );
        invariant = format!("::std::option::Option::Some(invariant_{index})");
    }
    let _ = write!(
        out,
        "const FUNCTION_{index}: crate::tasks::Function<Shared{index}, Value{index}, Mutable{index}, Before{index}> = crate::tasks::Function {{\n\
         shared: shared_{index}, own: own_{index}, show_shared: show_shared_{index}, show_own: show_own_{index},\n\
         requires: {requires}, call: call_{index}, invariant: {invariant},\n\
         before: before_{index}, before_free: {}, after_free: {} }};\n\
         pub fn input_{index}(s: &mut crate::choices::Source) -> crate::rt::Input {{ crate::tasks::input(s, &FUNCTION_{index}) }}\n\
         pub fn run_{index}(s: &mut crate::choices::Source) -> crate::rt::Verdict {{ crate::tasks::run(s, &FUNCTION_{index}) }}\n",
        free(needed),
        free(after),
    );
    Ok(out)
}
