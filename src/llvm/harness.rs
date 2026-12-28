//! A test file is compiled once. The runner passes the test index and
//! scalar inputs to a fresh native process for each trial.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::{BinaryOp, Expr};
use crate::diagnostic::Span;

pub(super) struct TestFunction {
    pub name: String,
    pub ret_ty: IrType,
    pub params: Vec<IrType>,
}

#[derive(Clone, Debug)]
pub(crate) struct AssertionSite {
    pub file: String,
    pub span: Span,
    pub comparison: Option<(&'static str, IrType)>,
}

impl LlvmCodegen<'_> {
    pub(super) fn emit_test_main_dispatcher(&mut self, tests: &[TestFunction]) {
        let mut fb = FnBuilder::new(IrType::Int(IntKind::I32));
        if tests.is_empty() {
            fb.emit("ret i32 0".into());
            self.finish_entry(&fb);
            return;
        }
        self.ensure_decl("lml_os_argc", "declare i32 @lml_os_argc() nounwind");
        self.ensure_decl("lml_os_argv", "declare ptr @lml_os_argv() nounwind");
        fb.emit("%argc = call i32 @lml_os_argc()".into());
        fb.emit("%argv = call ptr @lml_os_argv()".into());
        fb.emit("%has_index = icmp sge i32 %argc, 2".into());
        fb.emit("%has_argv = icmp ne ptr %argv, null".into());
        fb.emit("%selected = and i1 %has_index, %has_argv".into());
        fb.emit("br i1 %selected, label %test.index, label %test.all".into());

        fb.start_block("test.index");
        let index = read_arg(&mut fb, 1);
        let mut switch = format!("switch i64 {index}, label %test.bad [");
        for i in 0..tests.len() {
            switch.push_str(&format!(" i64 {i}, label %test.one.{i}"));
        }
        switch.push_str(" ]");
        fb.emit(switch);

        for (i, test) in tests.iter().enumerate() {
            fb.start_block(&format!("test.one.{i}"));
            let mut args = Vec::with_capacity(test.params.len());
            if !test.params.is_empty() {
                let valid = fb.tmp();
                fb.emit(format!(
                    "{valid} = icmp eq i32 %argc, {}",
                    test.params.len() + 2
                ));
                fb.emit(format!(
                    "br i1 {valid}, label %test.args.{i}, label %test.bad"
                ));
                fb.start_block(&format!("test.args.{i}"));
                for (j, ty) in test.params.iter().enumerate() {
                    let raw = read_arg(&mut fb, j + 2);
                    let layout = ty.llvm_val_ty();
                    // A signed decimal i64 carries the exact bits of any
                    // supported input, including u64::MAX and one-bit bools.
                    let value = if layout == "i64" {
                        raw
                    } else {
                        let value = fb.tmp();
                        fb.emit(format!("{value} = trunc i64 {raw} to {layout}"));
                        value
                    };
                    args.push(format!("{layout} {value}"));
                }
            }
            self.emit_entry_call(
                &mut fb,
                &format!("__minst_test_{i}"),
                &test.ret_ty,
                &args.join(", "),
                false,
            );
            fb.emit("ret i32 0".into());
        }
        fb.start_block("test.bad");
        fb.emit("ret i32 2".into());

        // Keep the standalone harness useful without the host runner.
        fb.start_block("test.all");
        for (i, test) in tests.iter().enumerate() {
            let args = test
                .params
                .iter()
                .map(|t| format!("{} 0", t.llvm_val_ty()))
                .collect::<Vec<_>>()
                .join(", ");
            self.emit_entry_call(
                &mut fb,
                &format!("__minst_test_{i}"),
                &test.ret_ty,
                &args,
                false,
            );
        }
        fb.emit("ret i32 0".into());
        self.finish_entry(&fb);
    }
}

fn read_arg(fb: &mut FnBuilder, index: usize) -> String {
    let slot = fb.tmp();
    let ptr = fb.tmp();
    let len = fb.tmp();
    let base = fb.tmp();
    let text = fb.tmp();
    let parsed = fb.tmp();
    let tag = fb.tmp();
    let value = fb.tmp();
    let ok = fb.tmp();
    let next = fb.label("test.valid");
    let ty = "{ i8, i64, %MinstStr }";
    fb.emit(format!(
        "{slot} = getelementptr ptr, ptr %argv, i64 {index}"
    ));
    fb.emit(format!("{ptr} = load ptr, ptr {slot}"));
    fb.emit(format!("{len} = call i64 @lml_strnlen(ptr {ptr}, i64 64)"));
    fb.emit(format!(
        "{base} = insertvalue %MinstStr zeroinitializer, ptr {ptr}, 0"
    ));
    fb.emit(format!(
        "{text} = insertvalue %MinstStr {base}, i64 {len}, 1"
    ));
    fb.emit(format!(
        "{parsed} = call {ty} @__minst_parse_i64(%MinstStr {text})"
    ));
    fb.emit(format!("{tag} = extractvalue {ty} {parsed}, 0"));
    fb.emit(format!("{value} = extractvalue {ty} {parsed}, 1"));
    fb.emit(format!("{ok} = icmp eq i8 {tag}, 0"));
    fb.emit(format!("br i1 {ok}, label %{next}, label %test.bad"));
    fb.start_block(&next);
    value
}

impl LlvmCodegen<'_> {
    pub(super) fn emit_assert(&mut self, fb: &mut FnBuilder, cond: &Expr, span: Span) {
        let mut comparison = None;
        let (value, _) = if self.test_sites.is_some() && matches!(cond, Expr::Binary { .. }) {
            self.emit_binary_expr(fb, cond, Some(&IrType::Bool), |op, ty, left, right| {
                if !matches!(ty, IrType::Int(_) | IrType::Bool) {
                    return;
                }
                let operator = match op {
                    BinaryOp::Eq => "==",
                    BinaryOp::Neq => "!=",
                    BinaryOp::Lt => "<",
                    BinaryOp::Le => "<=",
                    BinaryOp::Gt => ">",
                    BinaryOp::Ge => ">=",
                    _ => return,
                };
                comparison = Some((operator, ty.clone(), left.to_owned(), right.to_owned()));
            })
        } else {
            self.emit_expr(fb, cond, Some(&IrType::Bool))
        };
        let ok = fb.label("assert.ok");
        let fail = fb.label("assert.fail");
        fb.emit(format!("br i1 {value}, label %{ok}, label %{fail}"));
        fb.start_block(&fail);
        if let Some(sites) = self.test_sites.as_mut() {
            let id = sites.len();
            let mut site = AssertionSite {
                file: self
                    .module_files
                    .get(&self.current_mod)
                    .map_or(self.file, String::as_str)
                    .to_owned(),
                span,
                comparison: None,
            };
            let (left, right) = if let Some((op, ty, left, right)) = comparison {
                let values = (bits(fb, &ty, left), bits(fb, &ty, right));
                site.comparison = Some((op, ty));
                values
            } else {
                ("0".to_owned(), "0".to_owned())
            };
            sites.push(site);
            fb.emit(format!(
                "call void @test.fail(i32 {}, i64 {id}, i64 {left}, i64 {right})",
                span.line
            ));
        } else {
            fb.emit(format!("call void @__minst_assert_fail(i32 {})", span.line));
        }
        fb.emit("unreachable".into());
        fb.terminated = true;
        fb.start_block(&ok);
    }
}

fn bits(fb: &mut FnBuilder, ty: &IrType, value: String) -> String {
    let layout = ty.llvm_val_ty();
    if layout == "i64" {
        return value;
    }
    let raw = fb.tmp();
    fb.emit(format!("{raw} = zext {layout} {value} to i64"));
    raw
}
