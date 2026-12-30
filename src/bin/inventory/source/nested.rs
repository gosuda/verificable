//! Block items have no reliable module path. In particular, an impl inside
//! an anonymous constant can add callable methods to a module-level type.
use super::{Walk, attrs, owner, path_name, qualify};
use proc_macro2::Span;
use syn::{
    Item, Macro, Stmt,
    ext::IdentExt,
    spanned::Spanned,
    visit::{self, Visit},
};

struct Nested<'a, 'b> {
    walk: &'a mut Walk<'b>,
    file: &'a str,
    scope: &'a str,
}

impl Walk<'_> {
    pub(super) fn nested(&mut self, file: &str, scope: &str, item: &Item) {
        // The caller handles the outer item, child modules and associated
        // declarations. Only visit_item calls *below* this one are nested.
        visit::visit_item(
            &mut Nested {
                walk: self,
                file,
                scope,
            },
            item,
        );
    }
}

impl Nested<'_, '_> {
    fn gap(&mut self, label: &str, span: Span, reason: &'static str) {
        let name = format!("{label} at {}:{}", self.file, span.start().line);
        self.walk.gap(&qualify(self.scope, &name), reason);
    }
}

// Prune the whole subtree at a disabled declaration, statement or field.
macro_rules! gated {
    ($($visit:ident: $ty:ident),* $(,)?) => {
        $(fn $visit(&mut self, node: &syn::$ty) {
            if !self.walk.build.cfg.gate(&node.attrs).excluded {
                visit::$visit(self, node);
            }
        })*
    };
}

impl Visit<'_> for Nested<'_, '_> {
    fn visit_block(&mut self, block: &syn::Block) {
        let items = block.stmts.iter().filter_map(|stmt| match stmt {
            Stmt::Item(item) => Some(item),
            _ => None,
        });
        let outer = self.walk.macros.enter(&mut self.walk.build.cfg, items);
        visit::visit_block(self, block);
        self.walk.macros.scope = outer;
    }

    fn visit_item(&mut self, item: &Item) {
        let gate = self.walk.build.cfg.gate(attrs(item).unwrap_or_default());
        if gate.excluded {
            return;
        }
        let label = match item {
            Item::Fn(f) => format!("fn {}", f.sig.ident.unraw()),
            Item::Impl(i) => format!("impl {}", owner(i)),
            Item::Trait(t) => format!("trait {}", t.ident.unraw()),
            Item::ForeignMod(_) => "extern block".into(),
            Item::Mod(m) => format!("mod {}", m.ident.unraw()),
            Item::Macro(m) => {
                if !gate.unknown && self.walk.macros.record_definition(m) {
                    return;
                }
                format!("{}!", path_name(&m.mac.path))
            }
            Item::Verbatim(_) => "unrecognized item".into(),
            _ if gate.unknown || gate.derive => "attributed item".into(),
            _ => return visit::visit_item(self, item),
        };
        self.gap(
            &label,
            item.span(),
            "nested declarations are not inventoried",
        );
    }

    fn visit_macro(&mut self, mac: &Macro) {
        if let Some(args) = self.walk.macros.arguments(mac, self.scope, self.file) {
            for expr in &args {
                self.visit_expr(expr);
            }
            return;
        }
        self.gap(
            &format!("{}!", path_name(&mac.path)),
            mac.span(),
            "nested macro expansion is unresolved",
        );
    }

    // The module walk already reports these expansions.
    fn visit_impl_item_macro(&mut self, _: &syn::ImplItemMacro) {}
    fn visit_trait_item_macro(&mut self, _: &syn::TraitItemMacro) {}
    fn visit_foreign_item_macro(&mut self, _: &syn::ForeignItemMacro) {}

    gated! {
        visit_impl_item_fn: ImplItemFn,
        visit_impl_item_const: ImplItemConst,
        visit_impl_item_type: ImplItemType,
        visit_trait_item_fn: TraitItemFn,
        visit_trait_item_const: TraitItemConst,
        visit_trait_item_type: TraitItemType,
        visit_foreign_item_fn: ForeignItemFn,
        visit_foreign_item_static: ForeignItemStatic,
        visit_const_param: ConstParam,
        visit_type_param: TypeParam,
        visit_pat_type: PatType,
        visit_variant: Variant,
        visit_field: Field,
        visit_field_value: FieldValue,
        visit_arm: Arm,
        visit_local: Local,
        visit_stmt_macro: StmtMacro,
        visit_type_macro: TypeMacro,
        visit_expr_array: ExprArray,
        visit_expr_assign: ExprAssign,
        visit_expr_async: ExprAsync,
        visit_expr_await: ExprAwait,
        visit_expr_binary: ExprBinary,
        visit_expr_block: ExprBlock,
        visit_expr_break: ExprBreak,
        visit_expr_call: ExprCall,
        visit_expr_cast: ExprCast,
        visit_expr_closure: ExprClosure,
        visit_expr_const: ExprConst,
        visit_expr_field: ExprField,
        visit_expr_for_loop: ExprForLoop,
        visit_expr_if: ExprIf,
        visit_expr_index: ExprIndex,
        visit_expr_loop: ExprLoop,
        visit_expr_macro: ExprMacro,
        visit_expr_match: ExprMatch,
        visit_expr_method_call: ExprMethodCall,
        visit_expr_paren: ExprParen,
        visit_expr_path: ExprPath,
        visit_expr_range: ExprRange,
        visit_expr_raw_addr: ExprRawAddr,
        visit_expr_reference: ExprReference,
        visit_expr_repeat: ExprRepeat,
        visit_expr_return: ExprReturn,
        visit_expr_struct: ExprStruct,
        visit_expr_try: ExprTry,
        visit_expr_tuple: ExprTuple,
        visit_expr_unary: ExprUnary,
        visit_expr_unsafe: ExprUnsafe,
        visit_expr_while: ExprWhile,
    }
}
