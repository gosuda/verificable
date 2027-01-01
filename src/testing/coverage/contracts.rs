//! Blanking contract attributes preserves source positions, but LLVM still
//! counts visits made by a generated checker. Reject profiles where those
//! visits could reach the function itself or another measured target.
use crate::testing::{TestTarget, contract};
use syn::{
    Item, Type,
    visit::{self, Visit},
};

// A postcondition can invoke code from the subject through a returned
// callback, even when the contract only names its result.
#[derive(Default)]
struct Callback(bool);

impl<'ast> Visit<'ast> for Callback {
    fn visit_type(&mut self, ty: &'ast Type) {
        match ty {
            Type::FnPtr(_) | Type::ImplTrait(_) | Type::TraitObject(_) | Type::Macro(_) => {
                self.0 = true;
            }
            _ => visit::visit_type(self, ty),
        }
    }
}

pub(super) fn may_call_subject(source: &str, target: &TestTarget) -> bool {
    // Work from the saved input after all required project checks. Keeping
    // every file's parsed syntax tree until this point would be expensive.
    let Some(text) = source.get(target.start..target.end) else {
        return true;
    };
    if !text.contains('#') {
        return false;
    }
    let Ok(item) = syn::parse_str::<syn::ItemFn>(text) else {
        return true;
    };
    let Ok(contracts) = contract::parse(&item.attrs, text) else {
        return true;
    };
    let names = contracts.mentions().names;
    let mentions = |name: &str| names.contains(name.trim_start_matches("r#"));
    let mut callback = Callback::default();
    // The analyzer tracks other contract dependencies in uses. Check the
    // function itself separately, including methods and generic selectors.
    if mentions(&item.sig.ident.to_string()) {
        return true;
    }
    if contracts.ensures.is_some() {
        callback.visit_return_type(&item.sig.output);
    }
    for dependency in &target.uses {
        // Analysis::uses emits an inherent impl's open header separately
        // from each of its referenced methods and associated constants.
        if dependency.ends_with('{') {
            continue;
        }
        match syn::parse_str::<Item>(dependency) {
            Ok(Item::Fn(f)) if !mentions(&f.sig.ident.to_string()) => {}
            Ok(Item::Use(import)) => {
                let syn::UseTree::Path(path) = import.tree else {
                    return true;
                };
                if !matches!(
                    path.ident.to_string().as_str(),
                    "std" | "core" | "alloc" | "tokio"
                ) {
                    return true;
                }
            }
            Ok(item @ (Item::Struct(_) | Item::Enum(_) | Item::Type(_))) => {
                callback.visit_item(&item);
            }
            // Macros, aliases, constants, trait implementations and unknown
            // dependencies can call local code without naming it directly.
            _ => return true,
        }
    }
    callback.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{analyze, report};

    fn ambiguous(source: &str, name: &str) -> bool {
        let file = analyze::analyze(source).unwrap();
        let f = file.functions.iter().find(|f| f.name == name).unwrap();
        assert!(f.plan.is_ok(), "{:?}", f.plan.as_ref().err());
        may_call_subject(source, &report::target(f, &file, true))
    }

    #[test]
    fn separates_inherent_method_headers_from_calls_to_other_methods() {
        let source = "struct Value { x: i8 }
        impl Value {
            #[hax_lib::ensures(|r| r == self.x)]
            fn get(&self) -> i8 { self.x }
            #[hax_lib::ensures(|r| r == self.get())]
            fn read(&self) -> i8 { self.x }
        }";
        assert!(!ambiguous(source, "Value::get"));
        assert!(ambiguous(source, "Value::read"));
    }

    #[test]
    fn raw_names_and_returned_callbacks_can_reach_the_subject() {
        let source = "#[hax_lib::requires(r#adjust(0) == 0)]
        fn adjust(x: i8) -> i8 { x }
        #[hax_lib::ensures(|r| (r)(127) == 128)]
        fn returns(x: i8) -> fn(i8) -> i16 { |y| i16::from(y) + 1 }";
        assert!(ambiguous(source, "adjust"));
        assert!(ambiguous(source, "returns"));
    }
}
