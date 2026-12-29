//! Rust expands item macros before resolving names. Without expansion even
//! a path like shop::refund might refer to a generated local module.
use syn::{Item, Meta, Token, punctuated::Punctuated};

fn transparent(meta: &Meta) -> bool {
    let path = meta.path();
    if path.is_ident("cfg_attr") {
        return meta
            .require_list()
            .and_then(|list| list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated))
            .is_ok_and(|args| args.iter().skip(1).all(transparent));
    }
    if path.segments.len() == 2 {
        let ns = &path.segments[0].ident;
        let attr = path.segments[1].ident.to_string();
        return (ns == "hax_lib" && matches!(attr.as_str(), "requires" | "ensures" | "attributes"))
            || (ns == "rustfmt" && attr == "skip");
    }
    path.get_ident().is_some_and(|id| {
        matches!(
            id.to_string().as_str(),
            "cfg"
                | "path"
                | "test"
                | "ignore"
                | "should_panic"
                | "doc"
                | "allow"
                | "deny"
                | "warn"
                | "forbid"
                | "expect"
                | "inline"
                | "cold"
                | "must_use"
                | "deprecated"
                | "track_caller"
                | "repr"
                | "non_exhaustive"
                | "macro_export"
        )
    })
}

pub(super) fn opaque(items: &[Item]) -> Option<String> {
    for item in items {
        let attrs = match item {
            Item::Macro(m) if super::is_include(m) && super::inactive(&m.attrs) => continue,
            Item::Macro(m) if m.mac.path.is_ident("macro_rules") && m.ident.is_some() => &m.attrs,
            Item::Macro(m) => {
                let name = &m.mac.path.segments.last()?.ident;
                return Some(format!(
                    "item macro {name}! can introduce names. Review its expansion"
                ));
            }
            Item::Const(i) => &i.attrs,
            Item::Enum(i) => &i.attrs,
            Item::ExternCrate(i) => &i.attrs,
            Item::Fn(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Struct(i) => &i.attrs,
            Item::Trait(i) => &i.attrs,
            Item::TraitAlias(i) => &i.attrs,
            Item::Type(i) => &i.attrs,
            Item::Union(i) => &i.attrs,
            Item::Use(i) => &i.attrs,
            _ => return Some("unsupported item can introduce names".into()),
        };
        if let Some(a) = attrs.iter().find(|a| !transparent(&a.meta)) {
            let name = &a.path().segments.last()?.ident;
            return Some(format!(
                "attribute {name} can introduce names. Review its expansion"
            ));
        }
    }
    None
}
