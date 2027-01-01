use super::*;

const ACCOUNT: &str = include_str!("../../../cases/account.rs");
const REFS: &str = include_str!("../../../cases/references.rs");
const U16: &str = "Aeneas.Std.U16";
const U32: &str = "Aeneas.Std.U32";

fn target(source: &str, name: &str) -> Selected {
    let scan = crate::scan(source, Some(name)).unwrap();
    assert!(scan.blockers.is_empty(), "{:?}", scan.blockers);
    assert_eq!(scan.targets.len(), 1);
    scan.targets.into_iter().next().unwrap()
}

fn binding(key: &str, ty: &str, value: &str) -> (String, String, String) {
    (key.into(), ty.into(), value.into())
}

#[test]
fn account_keeps_the_original_contract_and_all_stored_fields() {
    let file = syn::parse_file(ACCOUNT).unwrap();
    let getter = method(&file, &target(ACCOUNT, "Account::balance")).unwrap();
    assert_eq!(getter.unfold, ["_root_.subject.Account.impl.balance"]);
    assert_eq!(getter.inputs, [U32, U32]);
    assert!(getter.writes.is_empty());
    assert!(getter.post_bindings.is_empty());
    assert_eq!(getter.post_result, "p0");

    let set = method(&file, &target(ACCOUNT, "Account::set")).unwrap();
    assert_eq!(set.inputs, [U32, U32, U32]);
    assert_eq!(
        set.bindings,
        [
            binding("self.balance", U32, "v0"),
            binding("self.id", U32, "v1"),
            binding("x", U32, "v2"),
        ]
    );
    assert_eq!(set.result, U32);
    assert_eq!(
        set.output,
        "(Aeneas.Std.U32 × Aeneas.Std.U32 × Aeneas.Std.U32)"
    );
    assert_eq!(set.writes, ["self.balance", "self.id"]);
    assert_eq!(set.post_inputs, [set.output.as_str()]);
    assert_eq!(
        set.post_bindings,
        [
            binding("future(self).balance", U32, "p0.2.1"),
            binding("future(self).id", U32, "p0.2.2"),
        ]
    );
    assert_eq!(set.post_result, "p0.1");
    let Item::Impl(block) = &file.items[1] else {
        panic!()
    };
    let ImplItem::Fn(original) = &block.items[1] else {
        panic!()
    };
    assert!(std::ptr::eq(set.attrs, original.attrs.as_slice()));
    assert!(std::ptr::eq(set.block, &original.block));

    let increment = method(&file, &target(ACCOUNT, "Account::increment")).unwrap();
    assert_eq!(increment.result, "Unit");
    assert_eq!(increment.output, "(Unit × Aeneas.Std.U32 × Aeneas.Std.U32)");
    assert_eq!(increment.post_bindings, set.post_bindings);
    assert_eq!(increment.attrs.len(), 2);
    let [syn::Stmt::Expr(Expr::Binary(add), Some(_))] = increment.block.stmts.as_slice() else {
        panic!()
    };
    assert!(matches!(add.op, syn::BinOp::AddAssign(_)));
    assert_eq!(place(&add.left).as_deref(), Some("self.balance"));
}

#[test]
fn mutable_fields_follow_declaration_order_including_unwritten_fields() {
    let src = "struct Device { z: bool, n: u16, a: u64 }
        impl Device { fn update(&mut self, n: u16) -> () { self.n = n; } }";
    let file = syn::parse_file(src).unwrap();
    let selected = target(src, "Device::update");
    let update = method(&file, &selected).unwrap();
    assert_eq!(update.inputs, ["Bool", U16, "Aeneas.Std.U64", U16]);
    assert_eq!(update.writes, ["self.z", "self.n", "self.a"]);
    assert_eq!(update.bindings[3], binding("n", U16, "v3"));
    assert_eq!(
        update.post_bindings,
        [
            binding("future(self).z", "Bool", "p0.2.1"),
            binding("future(self).n", U16, "p0.2.2.1"),
            binding("future(self).a", "Aeneas.Std.U64", "p0.2.2.2"),
        ]
    );
    let check = layout(&file, &selected).unwrap();
    assert!(check.contains("theorem layout_"));
    assert!(check.contains("subject.Device.mk s0 s1 s2"));
    assert!(check.contains(
        "(_root_.subject.Device.z s, _root_.subject.Device.n s, \
         _root_.subject.Device.a s)) = (s0, s1, s2)"
    ));
}

#[test]
fn associated_functions_and_enum_getters_have_different_receivers() {
    let src = "enum Kind { A, B }
        struct Entry { kind: Kind, n: u32 }
        impl Entry { fn get(&self) -> u32 { self.n } }
        struct Meter { current: u16 }
        impl Meter {
            fn get(&self) -> u16 { self.current }
            fn smaller(a: u16, b: u16) -> u16 { if a < b { a } else { b } }
        }";
    let file = syn::parse_file(src).unwrap();
    let entry = target(src, "Entry::get");
    let whole = method(&file, &entry).unwrap();
    assert_eq!(whole.inputs, ["_root_.subject.Entry"]);
    assert_eq!(
        whole.bindings,
        [binding("self.n", U32, "(_root_.subject.Entry.n v0)")]
    );
    assert!(
        layout(&file, &entry)
            .unwrap()
            .contains("(s0 : _root_.subject.Kind)")
    );
    let meter = method(&file, &target(src, "Meter::get")).unwrap();
    assert_eq!(meter.bindings, [binding("self.current", U16, "v0")]);
    let smaller = method(&file, &target(src, "Meter::smaller")).unwrap();
    assert_eq!(
        smaller.bindings,
        [binding("a", U16, "v0"), binding("b", U16, "v1")]
    );
    assert_eq!(smaller.unfold, ["_root_.subject.Meter.smaller"]);
    assert!(smaller.writes.is_empty());
}

#[test]
fn checks_the_whole_domain_of_a_getter_with_shared_nested_enum_payloads() {
    let source = "enum Size { Default, Small { n: u64 } }
        enum Mode { Single, Range(u32, Size), Fallback { fallback: Size, active: bool } }
        struct Window { mode: Mode, min: u8, max: u8 }
        impl Window { const fn min(&self) -> u8 { self.min } }";
    let file = syn::parse_file(source).unwrap();
    let selected = target(source, "Window::min");
    let check = layout(&file, &selected).unwrap();
    assert!(check.contains("(`subject.Mode.Range, #[`Aeneas.Std.U32, `subject.Size])"));
    assert!(check.contains("(`subject.Mode.Fallback, #[`subject.Size, `Bool])"));
    assert_eq!(check.matches("(`subject.Size, #[").count(), 1);
    assert!(
        check.contains("(`subject.Size.Default, #[]), (`subject.Size.Small, #[`Aeneas.Std.U64])")
    );
    let missing = syn::parse_file(source.split_once('\n').unwrap().1).unwrap();
    assert!(layout(&missing, &selected).is_err());
}

#[test]
fn preserves_unicode_names_and_resolves_raw_variant_identifiers() {
    let source = "enum État { r#type, Inactif(u8) }
        struct Entry { n: u16, state: État }
        impl Entry { fn value(&self) -> u16 { self.n } }";
    let file = syn::parse_file(source).unwrap();
    let check = layout(&file, &target(source, "Entry::value")).unwrap();
    assert!(check.contains("(s1 : _root_.subject.«État»)"));
    assert!(check.contains("(`subject.«État».type, #[])"));
    assert!(check.contains("(`subject.«État».Inactif, #[`Aeneas.Std.U8])"));
}

#[test]
fn raw_declarations_and_unprefixed_uses_resolve_to_the_same_item() {
    let source = "enum r#Kind { Active, Pending(u8) }
        struct r#Token { value: u32, kind: Kind }
        impl Token { fn get(&self) -> u32 { self.value } }";
    let selected = target(source, "Token::get");
    let file = syn::parse_file(source).unwrap();
    let getter = method(&file, &selected).unwrap();
    assert_eq!(getter.inputs, ["_root_.subject.Token"]);
    let check = layout(&file, &selected).unwrap();
    assert!(check.contains("(`subject.Kind.Pending, #[`Aeneas.Std.U8])"));
    assert!(!check.contains("r#"));
    for duplicate in [
        "enum Kind { Other }",
        "struct Token { value: u32 }",
        "impl r#Token { fn get(&self) -> u32 { 1 } }",
    ] {
        let ambiguous = syn::parse_file(&format!("{source}\n{duplicate}")).unwrap();
        assert!(method(&ambiguous, &selected).is_err());
    }
}

#[test]
fn scalar_borrow_separates_the_initial_value_result_and_final_value() {
    let file = syn::parse_file(REFS).unwrap();
    let [Item::Fn(read), Item::Fn(replace)] = file.items.as_slice() else {
        panic!()
    };
    let shared = reference(read).unwrap();
    assert_eq!(shared.bindings, [binding("*x", U16, "v0")]);
    assert_eq!(shared.output, U16);
    assert!(shared.writes.is_empty());
    assert!(shared.post_bindings.is_empty());

    let exclusive = reference(replace).unwrap();
    assert_eq!(
        exclusive.bindings,
        [binding("*x", U16, "v0"), binding("next", U16, "v1")]
    );
    assert_eq!(exclusive.writes, ["*x"]);
    assert_eq!(exclusive.post_result, "p0.1");
    assert_eq!(exclusive.post_inputs, ["(Aeneas.Std.U16 × Aeneas.Std.U16)"]);
    assert_eq!(
        exclusive.post_bindings,
        [binding("*future(x)", U16, "p0.2")]
    );
    assert!(scalar_function(replace).is_err());
    assert!(std::ptr::eq(exclusive.block, &*replace.block));
}

#[test]
fn mutable_borrows_keep_source_order_across_shared_inputs() {
    let f = syn::parse_str(
        "fn copy(a: &mut u16, b: &u16, c: &mut u32, d: &mut bool, n: u32) -> u16 {
            let old = *a; *a = *b; *c = n; old
        }",
    )
    .unwrap();
    let model = reference(&f).unwrap();
    assert_eq!(
        model.bindings,
        [
            binding("*a", U16, "v0"),
            binding("*b", U16, "v1"),
            binding("*c", U32, "v2"),
            binding("*d", "Bool", "v3"),
            binding("n", U32, "v4"),
        ]
    );
    assert_eq!(model.writes, ["*a", "*c", "*d"]);
    assert_eq!(model.post_result, "p0.1");
    assert_eq!(
        model.post_bindings,
        [
            binding("*future(a)", U16, "p0.2.1"),
            binding("*future(c)", U32, "p0.2.2.1"),
            binding("*future(d)", "Bool", "p0.2.2.2"),
        ]
    );
    let body = super::super::Eval::body(&model, false, None).unwrap();
    assert!(body.contains("RustM.ok (t0, v1, v4, v3)"), "{body}");
}

#[test]
fn repeated_nested_fields_have_distinct_projections_and_post_state() {
    let source = "struct Batch { slot: Slot, marker: u16, other: Slot }
        struct Slot { value: Cell, enabled: bool }
        struct Cell { count: u32 }
        impl Batch { fn set(&mut self, n: u32) { self.slot.value.count = n; } }";
    let file = syn::parse_file(source).unwrap();
    let selected = target(source, "Batch::set");
    let model = method(&file, &selected).unwrap();
    assert_eq!(model.inputs, [U32, "Bool", U16, U32, "Bool", U32]);
    assert_eq!(
        model.writes,
        [
            "self.slot.value.count",
            "self.slot.enabled",
            "self.marker",
            "self.other.value.count",
            "self.other.enabled"
        ]
    );
    assert_eq!(
        model.post_bindings[3],
        binding("future(self).other.value.count", U32, "p0.2.2.2.2.1")
    );
    let body = super::super::Eval::body(&model, false, None).unwrap();
    assert!(body.contains("RustM.ok ((), v5, v1, v2, v3, v4)"), "{body}");
    let check = layout(&file, &selected).unwrap();
    assert_eq!(
        check
            .matches("(`subject.Slot, #[`value, `enabled])")
            .count(),
        1
    );
    for (name, ctor) in [("slot", "s0) s1"), ("other", "s3) s4")] {
        assert!(check.contains(&format!(
            "_root_.subject.Cell.count (_root_.subject.Slot.value (_root_.subject.Batch.{name} s))"
        )));
        assert!(check.contains(&format!(
            "_root_.subject.Slot.mk (_root_.subject.Cell.mk {ctor}"
        )));
    }
    for extra in ["struct Slot { other: u8 }", "struct Cell { count: u8 }"] {
        let ambiguous = syn::parse_file(&format!("{source} {extra}")).unwrap();
        assert!(layout(&ambiguous, &selected).is_err());
    }
}

#[test]
fn only_direct_unqualified_places_can_match_the_state_bindings() {
    for key in [
        "self.n",
        "self.n.m",
        "future(self).n",
        "future(self).n.m",
        "*x",
        "*future(x)",
    ] {
        let expr = syn::parse_str(key).unwrap();
        assert_eq!(place(&expr).as_deref(), Some(key));
    }
    for invalid in [
        "x",
        "x_future",
        "self",
        "*self",
        "self.0",
        "other.n",
        "self.n.0",
        "future(x).n",
        "crate::future(self).n",
        "future(self, x).n",
        "*future(self)",
        "*future(&x)",
        "*other(x)",
        "*crate::x",
        "*future::<u8>(x)",
        "**x",
    ] {
        assert!(
            place(&syn::parse_str(invalid).unwrap()).is_none(),
            "{invalid}"
        );
    }
}

#[test]
fn refuses_ambiguous_declarations_and_inconsistent_method_names() {
    let selected = target(ACCOUNT, "Account::balance");
    for extra in [
        "struct Account { balance: u32 }",
        "impl Account { fn balance(&self) -> u32 { self.id } }",
    ] {
        let file = syn::parse_file(&format!("{ACCOUNT}\n{extra}")).unwrap();
        assert!(method(&file, &selected).is_err());
    }
    let file = syn::parse_file(ACCOUNT).unwrap();
    let mut wrong = selected.clone();
    wrong.method = Some("Account.balance".into());
    assert!(method(&file, &wrong).is_err());
    wrong = selected;
    wrong.extracted = "bad.name".into();
    assert!(layout(&file, &wrong).is_err());
}

#[test]
fn by_value_inputs_have_no_state_and_borrows_cannot_capture_a_parameter() {
    let f = syn::parse_str("fn f(b: bool, x: u8) -> bool { b && x > 1 }").unwrap();
    let value = scalar_function(&f).unwrap();
    assert_eq!(value.inputs, ["Bool", "Aeneas.Std.U8"]);
    assert!(value.post_bindings.is_empty());
    assert_eq!(value.post_inputs, ["Bool"]);
    assert_eq!(value.post_result, "p0");
    for invalid in [
        "fn f(x: &u8, x: &u8) -> u8 { *x }",
        "fn f(x: &mut u8, x: u8) -> u8 { *x }",
        "fn f(x: &mut u8, x_future: u8) -> u8 { *x }",
        "fn f(x: &mut u8, future: u8) -> u8 { *x }",
        "fn f(future: &mut u8) -> u8 { *future }",
    ] {
        assert!(
            reference(&syn::parse_str(invalid).unwrap()).is_err(),
            "{invalid}"
        );
    }
}
