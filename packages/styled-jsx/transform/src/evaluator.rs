//! Decides whether the interpolations of a style are compile-time constants.
//!
//! The transform only needs to know *whether* an expression is constant, so
//! this tracks the kind of each value and not the value itself. An expression
//! that is not understood is treated as non-constant. This is always safe,
//! because it makes the style dynamic.

use rustc_hash::FxHashMap;
use swc_atoms::Atom;
use swc_ecma_ast::*;
use swc_ecma_visit::{Visit, VisitWith};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Primitive {
    String,
    /// A number, a boolean, or `null`.
    Other,
}

#[derive(Debug)]
enum Value {
    Primitive(Primitive),
    /// An object literal that contains only constant values.
    Object(FxHashMap<Atom, Value>),
}

/// The constant bindings of a module.
#[derive(Debug, Default)]
pub(crate) struct Evaluator {
    values: FxHashMap<Id, Value>,
}

impl Evaluator {
    pub fn new(module: &Module) -> Self {
        let mut collector = Collector::default();
        module.visit_with(&mut collector);
        collector.finish()
    }

    /// Returns whether every interpolation of `tpl` is a constant string.
    ///
    /// Other constants, such as numbers, are not accepted. The generated class
    /// names depend on this result, so accepting them changes the output of
    /// existing code.
    pub fn is_static(&self, tpl: &Tpl) -> bool {
        tpl.exprs
            .iter()
            .all(|expr| self.primitive(expr) == Some(Primitive::String))
    }

    fn primitive(&self, expr: &Expr) -> Option<Primitive> {
        match skip_wrappers(expr) {
            Expr::Lit(Lit::Str(..)) => Some(Primitive::String),
            Expr::Lit(Lit::Num(..) | Lit::Bool(..) | Lit::Null(..)) => Some(Primitive::Other),

            Expr::Tpl(tpl) => {
                for expr in &tpl.exprs {
                    self.primitive(expr)?;
                }
                Some(Primitive::String)
            }

            Expr::Unary(UnaryExpr {
                op: op!(unary, "-") | op!(unary, "+") | op!("!") | op!("~"),
                arg,
                ..
            }) => {
                self.primitive(arg)?;
                Some(Primitive::Other)
            }

            Expr::Bin(BinExpr {
                op, left, right, ..
            }) => {
                let left = self.primitive(left)?;
                let right = self.primitive(right)?;

                match op {
                    op!(bin, "+") if left == Primitive::String || right == Primitive::String => {
                        Some(Primitive::String)
                    }
                    // The result is one of the operands.
                    op!("||") | op!("&&") | op!("??") => (left == right).then_some(left),
                    // These throw if the right operand is a primitive.
                    op!("in") | op!("instanceof") => None,
                    _ => Some(Primitive::Other),
                }
            }

            Expr::Cond(CondExpr {
                test, cons, alt, ..
            }) => {
                self.primitive(test)?;
                let cons = self.primitive(cons)?;
                let alt = self.primitive(alt)?;
                (cons == alt).then_some(cons)
            }

            expr => match self.resolve(expr)? {
                Value::Primitive(primitive) => Some(*primitive),
                Value::Object(..) => None,
            },
        }
    }

    /// Resolves an identifier or a member of a constant object.
    fn resolve(&self, expr: &Expr) -> Option<&Value> {
        match skip_wrappers(expr) {
            Expr::Ident(ident) => self.values.get(&ident.to_id()),
            Expr::Member(MemberExpr {
                obj,
                prop: MemberProp::Ident(prop),
                ..
            }) => self.resolve_member(obj, prop),
            _ => None,
        }
    }

    fn resolve_member(&self, obj: &Expr, prop: &IdentName) -> Option<&Value> {
        match self.resolve(obj)? {
            Value::Object(props) => props.get(&prop.sym),
            Value::Primitive(..) => None,
        }
    }

    fn value(&self, expr: &Expr) -> Option<Value> {
        let Expr::Object(object) = skip_wrappers(expr) else {
            return self.primitive(expr).map(Value::Primitive);
        };

        let mut props = FxHashMap::default();
        for prop in &object.props {
            let PropOrSpread::Prop(prop) = prop else {
                return None;
            };
            let (key, value) = match &**prop {
                Prop::KeyValue(KeyValueProp { key, value }) => {
                    let key = match key {
                        PropName::Ident(key) => key.sym.clone(),
                        PropName::Str(key) => key.value.as_atom()?.clone(),
                        _ => return None,
                    };
                    // This sets the prototype and does not add a property.
                    if key == "__proto__" {
                        return None;
                    }
                    (key, self.value(value)?)
                }
                Prop::Shorthand(ident) => match self.values.get(&ident.to_id())? {
                    Value::Primitive(primitive) => {
                        (ident.sym.clone(), Value::Primitive(*primitive))
                    }
                    Value::Object(..) => return None,
                },
                _ => return None,
            };
            props.insert(key, value);
        }
        Some(Value::Object(props))
    }
}

/// Skips syntax that does not affect the value of an expression.
fn skip_wrappers(mut expr: &Expr) -> &Expr {
    loop {
        expr = match expr {
            Expr::Paren(e) => &e.expr,
            Expr::TsAs(e) => &e.expr,
            Expr::TsConstAssertion(e) => &e.expr,
            Expr::TsNonNull(e) => &e.expr,
            Expr::TsSatisfies(e) => &e.expr,
            Expr::TsTypeAssertion(e) => &e.expr,
            _ => return expr,
        }
    }
}

/// Collects the `let` and `const` variables that have one constant initializer
/// and are not modified.
#[derive(Default)]
struct Collector {
    /// The values of the variables visited so far.
    evaluator: Evaluator,
    /// The initializers of the variables in `evaluator`, in source order.
    inits: Vec<(Id, Box<Expr>)>,
    /// The visited bindings, and whether each binding can be constant.
    ///
    /// A reference also adds its binding, so a variable that is used before
    /// its declaration is not constant. As a result, an initializer can only
    /// depend on the initializers before it.
    bindings: FxHashMap<Id, bool>,
    /// Whether the visited code is the target of a write or `delete`.
    in_target: bool,
    has_direct_eval: bool,
}

impl Collector {
    fn finish(self) -> Evaluator {
        let mut evaluator = Evaluator::default();
        if self.has_direct_eval {
            return evaluator;
        }

        // Evaluate again, because a variable can be invalidated after the
        // initializers that depend on it are visited.
        for (id, init) in self.inits {
            if self.bindings[&id] {
                if let Some(value) = evaluator.value(&init) {
                    evaluator.values.insert(id, value);
                }
            }
        }
        evaluator
    }

    /// Visits the target of a write or `delete`. This invalidates every
    /// identifier in it except in computed keys. The root object of a member
    /// expression is also invalidated.
    fn visit_target<N: VisitWith<Self>>(&mut self, target: &N) {
        let old = std::mem::replace(&mut self.in_target, true);
        target.visit_children_with(self);
        self.in_target = old;
    }
}

impl Visit for Collector {
    fn visit_assign_target(&mut self, node: &AssignTarget) {
        self.visit_target(node);
    }

    fn visit_binding_ident(&mut self, node: &BindingIdent) {
        self.bindings.insert(node.to_id(), false);
    }

    /// A computed key in a target is only read.
    fn visit_computed_prop_name(&mut self, node: &ComputedPropName) {
        let old = std::mem::replace(&mut self.in_target, false);
        node.visit_children_with(self);
        self.in_target = old;
    }

    fn visit_export_decl(&mut self, node: &ExportDecl) {
        node.visit_children_with(self);

        // Another module can modify an exported object.
        if let Decl::Var(var) = &node.decl {
            for decl in &var.decls {
                if let Pat::Ident(name) = &decl.name {
                    self.visit_ident(&name.id);
                }
            }
        }
    }

    fn visit_for_head(&mut self, node: &ForHead) {
        self.visit_target(node);
    }

    fn visit_ident(&mut self, node: &Ident) {
        if node.sym == "eval" {
            self.has_direct_eval = true;
        }

        let id = node.to_id();
        if self.in_target {
            self.bindings.insert(id, false);
            return;
        }
        match self.evaluator.values.get(&id) {
            Some(Value::Primitive(..)) => {}
            // The code that receives the object can modify it.
            Some(Value::Object(..)) => {
                self.bindings.insert(id, false);
            }
            None => {
                self.bindings.entry(id).or_insert(false);
            }
        }
    }

    fn visit_member_expr(&mut self, node: &MemberExpr) {
        if !self.in_target {
            if let MemberProp::Ident(prop) = &node.prop {
                // Reading a primitive does not expose the object.
                if let Some(Value::Primitive(..)) = self.evaluator.resolve_member(&node.obj, prop) {
                    return;
                }
            }
        }
        node.visit_children_with(self);
    }

    /// Types do not affect values.
    fn visit_ts_type(&mut self, _: &TsType) {}

    fn visit_unary_expr(&mut self, node: &UnaryExpr) {
        if node.op == op!("delete") {
            self.visit_target(node);
        } else {
            node.visit_children_with(self);
        }
    }

    fn visit_update_expr(&mut self, node: &UpdateExpr) {
        self.visit_target(node);
    }

    /// Code can read a `var` variable before its initializer runs, or if the
    /// initializer never runs. This throws for `let` and `const`.
    fn visit_var_decl(&mut self, node: &VarDecl) {
        if node.kind != VarDeclKind::Var {
            node.visit_children_with(self);
            return;
        }
        for decl in &node.decls {
            decl.name.visit_with(self);
            decl.init.visit_with(self);
        }
    }

    fn visit_var_declarator(&mut self, node: &VarDeclarator) {
        let (Pat::Ident(name), Some(init), false) = (&node.name, &node.init, self.in_target) else {
            node.visit_children_with(self);
            return;
        };

        init.visit_with(self);

        let id = name.to_id();
        let value = if self.bindings.contains_key(&id) {
            None
        } else {
            self.evaluator.value(init)
        };
        self.bindings.insert(id.clone(), value.is_some());
        if let Some(value) = value {
            self.evaluator.values.insert(id.clone(), value);
            self.inits.push((id, init.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use swc_common::{FileName, Mark};
    use swc_ecma_parser::{parse_file_as_module, Syntax, TsSyntax};
    use swc_ecma_transforms::resolver;

    use super::*;

    #[derive(Default)]
    struct StyleFinder(Option<Tpl>);

    impl Visit for StyleFinder {
        fn visit_tagged_tpl(&mut self, node: &TaggedTpl) {
            if node.tag.is_ident_ref_to("css") {
                self.0 = Some(*node.tpl.clone());
            }
        }
    }

    /// Returns whether `expr` is static in a component that starts with `code`.
    fn is_static(code: &str, expr: &str) -> bool {
        is_module_static(&format!(
            "function Component(props) {{ {code}; css`a {{ color: ${{{expr}}} }}`; }}"
        ))
    }

    /// Returns whether the last `css` template of a module is static.
    fn is_module_static(source: &str) -> bool {
        testing::run_test(false, |cm, _| {
            let fm = cm.new_source_file(FileName::Anon.into(), source.to_string());
            let syntax = Syntax::Typescript(TsSyntax {
                tsx: true,
                ..Default::default()
            });
            let module =
                parse_file_as_module(&fm, syntax, EsVersion::latest(), None, &mut Vec::new())
                    .unwrap();
            let module = Program::Module(module)
                .apply(resolver(Mark::new(), Mark::new(), true))
                .expect_module();

            let mut finder = StyleFinder::default();
            module.visit_with(&mut finder);
            Ok(Evaluator::new(&module).is_static(&finder.0.unwrap()))
        })
        .unwrap()
    }

    #[track_caller]
    fn assert_static(code: &str, expr: &str) {
        assert!(is_static(code, expr), "`{expr}` must be static in `{code}`");
    }

    #[track_caller]
    fn assert_dynamic(code: &str, expr: &str) {
        assert!(
            !is_static(code, expr),
            "`{expr}` must be dynamic in `{code}`"
        );
    }

    #[test]
    fn constant_strings() {
        assert_static("const a = 'red'", "a");
        assert_static("let a = `red`", "a");
        assert_static("const a = 'red'; const b = a", "b");
        assert_static("const a = 1", "a + 'px'");
        assert_static("const a = 1", "-a + 'px'");
        assert_static("const a = 1; const b = `${a}px`", "b");
        assert_static("const a = 'x'", "a === 'x' ? 'red' : 'blue'");
        assert_static("const a = 'red'; use(a); map[a] = 1", "a");
        assert_static("const a = 'red'; { const a = props.a; use(a) }", "a");
    }

    #[test]
    fn non_string_constants_are_dynamic() {
        assert_dynamic("const a = 1", "a");
        assert_dynamic("const a = 1", "a + 1");
        assert_dynamic("", "null");
        assert_dynamic("const a = { b: 'red' }", "a");
    }

    #[test]
    fn unknown_values_are_dynamic() {
        assert_dynamic("", "props.a");
        assert_dynamic("", "unresolved");
        assert_dynamic("const a = props.a", "a");
        assert_dynamic("const a = 'x' + props.a", "a");
        assert_dynamic("const a = props.a ? 'red' : 'blue'", "a");
        assert_dynamic("const { a = 'red' } = props", "a");
        assert_dynamic("const f = (a = 'red') => {}", "a");
        assert_dynamic("const a = a", "a");
    }

    #[test]
    fn modified_variables_are_dynamic() {
        assert_dynamic("let a = 'red'; a = 'blue'", "a");
        assert_dynamic("let a; a = 'red'", "a");
        assert_dynamic("let a = 'red'; a += 'x'", "a");
        assert_dynamic("let a = 'red'; [a] = props", "a");
        assert_dynamic("let a = 'red'; ({ a } = props)", "a");
        assert_dynamic("let a = 'red'; for (a of props) {}", "a");
        assert_dynamic("let a = 'red'; const f = () => { a = 'blue' }", "a");
        assert_dynamic("use(a); const a = 'red'", "a");
        assert_dynamic("const a = 'red'; eval('')", "a");
        // The write is after the initializer that depends on the variable.
        assert_dynamic("let a = 'red'; const b = a + 'x'; a = 'blue'", "b");
    }

    #[test]
    fn var_variables_are_dynamic() {
        assert_dynamic("if (props.active) { var a = 'red' }", "a || 'blue'");
        assert_dynamic("switch (props.a) { case 1: var a = 'red' }", "a");
        // `f` can run before the initializer.
        assert_dynamic("f(); var a = 'red'; function f() { use(a) }", "a");
    }

    #[test]
    fn object_members() {
        assert_static("const a = { b: 'red', 'c': { d: 'x' } }", "a.b");
        assert_static("const a = { b: 'red', c: { d: 'x' } }", "a.c.d");
        assert_static("const b = 'red'; const a = { b }", "a.b");
        assert_static("const a = { b: 'red' }; use(a.b, a.b.length)", "a.b");
        assert_dynamic("const a = { b: 'red' }", "a.c");
        assert_dynamic("const a = { ...props, b: 'red' }", "a.b");
        assert_dynamic("const a = { get b() { return props.b } }", "a.b");
        assert_dynamic("const a = { __proto__: { b: 'red' } }", "a.b");
    }

    #[test]
    fn exposed_objects_are_dynamic() {
        for code in [
            "a.c.d = 'x'",
            "a['b'] = 'x'",
            "a[props.key] = 'x'",
            "delete a.b",
            "a.b++",
            "[a.b] = props",
            "for (a.b of props) {}",
            "use(a)",
            "use(a.c)",
            "a.method()",
            "const x = a; x.b = 'x'",
            "const x = { a }",
            "const x = <div {...a} />",
        ] {
            let code = format!("const a = {{ b: 'red', c: {{ d: 'x' }} }}; {code}");
            assert_dynamic(&code, "a.b");
        }
        // The write is after the initializer that depends on the object.
        assert_dynamic("const a = { b: 'red' }; const c = a.b; a.b = 'x'", "c");
    }

    #[test]
    fn typescript() {
        assert_static("const a: string = 'red'", "a");
        assert_static("const a = 'red' as const", "a!");
        assert_static(
            "const a = { b: 'red' } as const; type Key = keyof typeof a",
            "a.b",
        );
    }

    #[test]
    fn exports() {
        let component = "function Component() { css`a { color: ${color} }` }";
        assert!(is_module_static(&format!(
            "export const color = 'red'; {component}"
        )));
        let component = "function Component() { css`a { color: ${theme.color} }` }";
        assert!(is_module_static(&format!(
            "const theme = {{ color: 'red' }}; {component}"
        )));
        assert!(!is_module_static(&format!(
            "export const theme = {{ color: 'red' }}; {component}"
        )));
    }
}
