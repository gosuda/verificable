use super::{Inventory, Value, json};
use crate::Error;

// The relevant links from Charon, with spans and unrelated declarations omitted.
fn extraction() -> Value {
    let ty = json!({"Deduplicated": 4});
    let ord = json!({"id":0, "generics":{"types":[ty]}});
    let copy = json!({"Copy":[{"ty":ty}]});
    let one = json!({"Const":{"Value":[1,[{"Integer":{"Unsigned":["U8","1"]}},ty]]}});
    let same = json!({"Const":{"Deduplicated":1}});
    let add = json!({"kind":{"Assign":[{"ty":ty},{"BinaryOp":[{"Add":"Panic"},copy,one]}]}});
    let sub = json!({"kind":{"Assign":[{"ty":ty},{"BinaryOp":[{"Sub":"Panic"},copy,same]}]}});
    let call = json!({"kind":{"Call":{
        "dest":{"ty":ty},
        "call":{
            "func":{"Regular":{"kind":{"Fun":1}}},
            "args":[{"Move":{"ty":ty}}, {"Move":{"ty":ty}}]
        }
    }}});
    json!({
        "fun_decls":[
            {
                "item_meta":{"is_local":true,"name":[{"Ident":["subject",0]},{"Ident":["cap",0]}]},
                "signature":{"inputs":[{"Value":[4,{"Scalar":{"Integer":{"Unsigned":"U8"}}}]},ty],"output":ty},
                "body":{"Structured":{"body":{"statements":[add, sub, call, {"kind":"Return"}]}}}
            },
            {
                "def_id":1, "signature":{"inputs":[ty,ty],"output":ty},
                "item_meta":{"is_local":false,"name":[
                    {"Ident":["core",0]},{"Ident":["cmp",0]},{"Ident":["impls",0]},
                    {"Impl":{"Trait":0}},{"Ident":["min",0]}
                ]},
                "src":{"TraitImpl":{"impl_ref":{"id":0},"trait_ref":ord,"item_id":0}}
            }
        ],
        "trait_impls":[{
            "def_id":0,"item_meta":{"is_local":false},"impl_trait":ord,
            "methods":[{"skip_binder":{"id":1}}]
        }],
        "trait_decls":[{
            "def_id":0, "item_meta":{"is_local":false,"name":[
                {"Ident":["core",0]}, {"Ident":["cmp",0]}, {"Ident":["Ord",0]}
            ]},
            "methods":[{"skip_binder":{"item_meta":{"diagnostic_item":"cmp_ord_min"}}}]
        }]
    })
}

#[test]
fn a_similar_name_or_an_unconfirmed_type_is_insufficient() {
    let methods = Inventory::read("fn cap(x:u8,y:u8)->u8{(x+1).min(y-1)}").unwrap();
    let original = extraction();
    methods.check(&original).unwrap();
    for (pointer, change) in [
        ("/fun_decls/1/item_meta/is_local", json!(true)),
        ("/fun_decls/1/item_meta/name/4/Ident/0", json!("max")),
        ("/fun_decls/1/signature/inputs/1/Deduplicated", json!(7)),
        (
            "/fun_decls/0/signature/inputs/0/Value/1/Scalar/Integer",
            json!({"Signed":"I8"}),
        ),
        ("/trait_impls/0/methods/0/skip_binder/id", json!(3)),
        ("/trait_decls/0/item_meta/name/2/Ident/0", json!("Other")),
        (
            "/trait_decls/0/methods/0/skip_binder/item_meta/diagnostic_item",
            json!("cmp_ord_max"),
        ),
        (
            "/fun_decls/0/body/Structured/body/statements/2/kind/Call/call/args/0/Move/ty/Deduplicated",
            json!(9),
        ),
        (
            "/fun_decls/0/body/Structured/body/statements/2/kind/Call/dest/ty",
            Value::Null,
        ),
        ("/fun_decls/0", Value::Null),
    ] {
        let mut changed = original.clone();
        *changed.pointer_mut(pointer).unwrap() = change;
        assert!(
            matches!(methods.check(&changed), Err(Error::Evidence(_))),
            "{pointer}"
        );
    }
}

#[test]
fn every_checked_operation_and_call_must_be_present_once_in_source_order() {
    let methods = Inventory::read("fn cap(x:u8,y:u8)->u8{(x+1).min(y-1)}").unwrap();
    let mut krate = extraction();
    let body = "/fun_decls/0/body/Structured/body/statements";
    let original = krate.pointer(body).unwrap().as_array().unwrap().clone();
    for order in [
        &[0, 1, 3][..],
        &[0, 2, 3],
        &[0, 0, 1, 2, 3],
        &[0, 1, 2, 2, 3],
        &[1, 0, 2, 3],
        &[0, 2, 1, 3],
        &[0, 1, 2],
        &[0, 1, 3, 2, 3],
    ] {
        *krate.pointer_mut(body).unwrap() = order.iter().map(|&i| original[i].clone()).collect();
        assert!(
            matches!(methods.check(&krate), Err(Error::Evidence(_))),
            "{order:?}"
        );
    }
}

#[test]
fn only_requested_primitive_instances_are_added_and_the_model_must_stay_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(super::MODEL);
    let plain = Inventory::read("fn ident(n:u8)->u8 {n}").unwrap();
    plain.seed(dir.path()).unwrap();
    assert!(!path.exists());

    let methods = Inventory::read("fn cap(x:u8)->u8{x.min(10).min(20)}").unwrap();
    methods.seed(dir.path()).unwrap();
    methods.confirm(dir.path()).unwrap();
    let contents = std::fs::read_to_string(&path).unwrap();
    assert_eq!(
        contents
            .matches("abbrev CoreModels.core.U8.Insts.CoreCmpOrd.min ")
            .count(),
        1
    );
    assert!(!contents.contains("CoreCmpOrd.max"));
    assert!(!contents.contains("core.I8.Insts"));
    std::fs::write(&path, "").unwrap();
    assert!(matches!(
        methods.confirm(dir.path()),
        Err(Error::Evidence(_))
    ));
    assert!(methods.seed(dir.path()).is_err());
}
