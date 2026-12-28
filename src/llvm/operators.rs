//! Value operators shared by ordinary expressions, compound assignments
//! and generated equality helpers.
use super::LlvmCodegen;
use super::types::*;
use crate::ast::BinaryOp;

impl LlvmCodegen<'_> {
    pub(super) fn emit_cast(
        &mut self,
        fb: &mut FnBuilder,
        val: String,
        from: &IrType,
        to: &IrType,
    ) -> String {
        if from == to {
            return val;
        }
        let f_lty = from.llvm_val_ty();
        let t_lty = to.llvm_val_ty();
        match (from, to) {
            (IrType::Int(fk), IrType::Int(tk)) => {
                if fk.bits() == tk.bits() {
                    val
                } else if fk.bits() > tk.bits() {
                    let r = fb.tmp();
                    fb.emit(format!("{} = trunc {} {} to {}", r, f_lty, val, t_lty));
                    r
                } else if fk.is_signed() {
                    let r = fb.tmp();
                    fb.emit(format!("{} = sext {} {} to {}", r, f_lty, val, t_lty));
                    r
                } else {
                    let r = fb.tmp();
                    fb.emit(format!("{} = zext {} {} to {}", r, f_lty, val, t_lty));
                    r
                }
            }
            (IrType::Char, IrType::Int(tk)) => {
                if tk.bits() == 32 {
                    val
                } else if tk.bits() < 32 {
                    let r = fb.tmp();
                    fb.emit(format!("{} = trunc i32 {} to {}", r, val, t_lty));
                    r
                } else {
                    let r = fb.tmp();
                    fb.emit(format!("{} = zext i32 {} to {}", r, val, t_lty));
                    r
                }
            }
            (IrType::Int(_), IrType::Char) => {
                // Check before narrowing. Negative values fail the unsigned range check too.
                let n = self.emit_cast(fb, val, from, &IrType::Int(IntKind::I64));
                let high = fb.tmp();
                let rel = fb.tmp();
                let surrogate = fb.tmp();
                let invalid = fb.tmp();
                let scalar = fb.tmp();
                let out = fb.tmp();
                fb.emit(format!("{high} = icmp ugt i64 {n}, 1114111"));
                fb.emit(format!("{rel} = sub i64 {n}, 55296"));
                fb.emit(format!("{surrogate} = icmp ult i64 {rel}, 2048"));
                fb.emit(format!("{invalid} = or i1 {high}, {surrogate}"));
                fb.emit(format!(
                    "{scalar} = select i1 {invalid}, i64 65533, i64 {n}"
                ));
                fb.emit(format!("{out} = trunc i64 {scalar} to i32"));
                out
            }
            (IrType::Bool, IrType::Int(_)) | (IrType::Bool, IrType::Char) => {
                let r = fb.tmp();
                fb.emit(format!("{} = zext i1 {} to {}", r, val, t_lty));
                r
            }
            (IrType::Int(_), IrType::Bool) | (IrType::Char, IrType::Bool) => {
                let r = fb.tmp();
                fb.emit(format!("{} = icmp ne {} {}, 0", r, f_lty, val));
                r
            }
            (IrType::Int(fk), IrType::Float(_)) => {
                let op = if fk.is_signed() { "sitofp" } else { "uitofp" };
                let r = fb.tmp();
                fb.emit(format!("{} = {} {} {} to {}", r, op, f_lty, val, t_lty));
                r
            }
            (IrType::Float(fk), IrType::Int(tk)) => {
                // Saturating conversions truncate toward zero, clamp out-of-range
                // inputs and map NaN to zero, without producing LLVM poison.
                let op = if tk.is_signed() { "fptosi" } else { "fptoui" };
                let symbol = format!("llvm.{op}.sat.{t_lty}.{}", fk.mangle());
                self.ensure_decl(
                    &symbol,
                    &format!("declare {t_lty} @{symbol}({f_lty}) nounwind"),
                );
                let r = fb.tmp();
                fb.emit(format!("{r} = call {t_lty} @{symbol}({f_lty} {val})"));
                r
            }
            (IrType::Float(FloatKind::F32), IrType::Float(FloatKind::F64)) => {
                let r = fb.tmp();
                fb.emit(format!("{} = fpext float {} to double", r, val));
                r
            }
            (IrType::Float(FloatKind::F64), IrType::Float(FloatKind::F32)) => {
                let r = fb.tmp();
                fb.emit(format!("{} = fptrunc double {} to float", r, val));
                r
            }
            _ => self.coerce_value(fb, val, from, to),
        }
    }

    pub(super) fn emit_binary_op(
        &mut self,
        fb: &mut FnBuilder,
        op: BinaryOp,
        lv: String,
        rv: String,
        ty: &IrType,
    ) -> (String, IrType) {
        if *ty == IrType::Str {
            match op {
                BinaryOp::Add => {
                    let r = fb.tmp();
                    fb.emit(format!(
                        "{} = call %MinstStr @__minst_str_concat(%MinstStr {}, %MinstStr {})",
                        r, lv, rv
                    ));
                    return (r, IrType::Str);
                }
                BinaryOp::Eq | BinaryOp::Neq => {
                    let eq = fb.tmp();
                    fb.emit(format!(
                        "{} = call i1 @__minst_str_eq(%MinstStr {}, %MinstStr {})",
                        eq, lv, rv
                    ));
                    if op == BinaryOp::Eq {
                        return (eq, IrType::Bool);
                    }
                    let neq = fb.tmp();
                    fb.emit(format!("{} = xor i1 {}, true", neq, eq));
                    return (neq, IrType::Bool);
                }
                BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                    let c = fb.tmp();
                    fb.emit(format!(
                        "{} = call i32 @__minst_str_cmp(%MinstStr {}, %MinstStr {})",
                        c, lv, rv
                    ));
                    let pred = match op {
                        BinaryOp::Lt => "slt",
                        BinaryOp::Le => "sle",
                        BinaryOp::Gt => "sgt",
                        BinaryOp::Ge => "sge",
                        _ => return self.invalid_binary(op, ty),
                    };
                    let r = fb.tmp();
                    fb.emit(format!("{} = icmp {} i32 {}, 0", r, pred, c));
                    return (r, IrType::Bool);
                }
                _ => {}
            }
        }

        match ty {
            IrType::Float(k) => {
                let lty = k.llvm_ty();
                let r = fb.tmp();
                let (instr, res_ty) = match op {
                    BinaryOp::Add => ("fadd", ty.clone()),
                    BinaryOp::Sub => ("fsub", ty.clone()),
                    BinaryOp::Mul => ("fmul", ty.clone()),
                    BinaryOp::Div => ("fdiv", ty.clone()),
                    BinaryOp::Mod => {
                        // LLVM frem can introduce a libc fmod dependency at link time.
                        let symbol = match k {
                            FloatKind::F32 => "lml_fmodf",
                            FloatKind::F64 => "lml_fmod",
                        };
                        self.ensure_decl(
                            symbol,
                            &format!("declare {lty} @{symbol}({lty}, {lty}) nounwind"),
                        );
                        fb.emit(format!(
                            "{r} = call {lty} @{symbol}({lty} {lv}, {lty} {rv})"
                        ));
                        return (r, ty.clone());
                    }
                    BinaryOp::Eq => ("fcmp oeq", IrType::Bool),
                    BinaryOp::Neq => ("fcmp une", IrType::Bool),
                    BinaryOp::Lt => ("fcmp olt", IrType::Bool),
                    BinaryOp::Le => ("fcmp ole", IrType::Bool),
                    BinaryOp::Gt => ("fcmp ogt", IrType::Bool),
                    BinaryOp::Ge => ("fcmp oge", IrType::Bool),
                    _ => return self.invalid_binary(op, ty),
                };
                fb.emit(format!("{} = {} {} {}, {}", r, instr, lty, lv, rv));
                (r, res_ty)
            }
            IrType::Int(k) => {
                let lty = k.llvm_ty();
                let signed = k.is_signed();
                let rv = match op {
                    BinaryOp::Shl | BinaryOp::Shr => {
                        let count = fb.tmp();
                        fb.emit(format!("{count} = and {lty} {rv}, {}", k.bits() - 1));
                        count
                    }
                    BinaryOp::Div | BinaryOp::Mod => self.checked_divisor(fb, *k, &lv, rv),
                    _ => rv,
                };
                let r = fb.tmp();
                let (instr, res_ty) = match op {
                    BinaryOp::Add => ("add", ty.clone()),
                    BinaryOp::Sub => ("sub", ty.clone()),
                    BinaryOp::Mul => ("mul", ty.clone()),
                    BinaryOp::Div => (if signed { "sdiv" } else { "udiv" }, ty.clone()),
                    BinaryOp::Mod => (if signed { "srem" } else { "urem" }, ty.clone()),
                    BinaryOp::BitAnd => ("and", ty.clone()),
                    BinaryOp::BitOr => ("or", ty.clone()),
                    BinaryOp::BitXor => ("xor", ty.clone()),
                    BinaryOp::Shl => ("shl", ty.clone()),
                    BinaryOp::Shr => (if signed { "ashr" } else { "lshr" }, ty.clone()),
                    BinaryOp::Eq => ("icmp eq", IrType::Bool),
                    BinaryOp::Neq => ("icmp ne", IrType::Bool),
                    BinaryOp::Lt => (if signed { "icmp slt" } else { "icmp ult" }, IrType::Bool),
                    BinaryOp::Le => (if signed { "icmp sle" } else { "icmp ule" }, IrType::Bool),
                    BinaryOp::Gt => (if signed { "icmp sgt" } else { "icmp ugt" }, IrType::Bool),
                    BinaryOp::Ge => (if signed { "icmp sge" } else { "icmp uge" }, IrType::Bool),
                    _ => return self.invalid_binary(op, ty),
                };
                fb.emit(format!("{} = {} {} {}, {}", r, instr, lty, lv, rv));
                (r, res_ty)
            }
            IrType::Bool | IrType::Char => {
                let lty = ty.llvm_val_ty();
                let r = fb.tmp();
                let pred = match op {
                    BinaryOp::Eq => "eq",
                    BinaryOp::Neq => "ne",
                    BinaryOp::Lt => "ult",
                    BinaryOp::Le => "ule",
                    BinaryOp::Gt => "ugt",
                    BinaryOp::Ge => "uge",
                    _ => return self.invalid_binary(op, ty),
                };
                fb.emit(format!("{} = icmp {} {} {}, {}", r, pred, lty, lv, rv));
                (r, IrType::Bool)
            }
            IrType::Unit if matches!(op, BinaryOp::Eq | BinaryOp::Neq) => (
                if op == BinaryOp::Eq {
                    "true".to_string()
                } else {
                    "false".to_string()
                },
                IrType::Bool,
            ),
            IrType::List(_)
            | IrType::Map(_, _)
            | IrType::Option(_)
            | IrType::Result(_, _)
            | IrType::Struct(_)
            | IrType::Enum(_)
                if matches!(op, BinaryOp::Eq | BinaryOp::Neq) =>
            {
                let helper = self.request_eq(ty);
                let lty = ty.llvm_val_ty();
                let eq = fb.tmp();
                fb.emit(format!(
                    "{} = call i1 @{}({} {}, {} {})",
                    eq, helper, lty, lv, lty, rv
                ));
                if op == BinaryOp::Neq {
                    let n = fb.tmp();
                    fb.emit(format!("{} = xor i1 {}, true", n, eq));
                    (n, IrType::Bool)
                } else {
                    (eq, IrType::Bool)
                }
            }
            _ => self.invalid_binary(op, ty),
        }
    }

    fn invalid_binary(&mut self, op: BinaryOp, ty: &IrType) -> (String, IrType) {
        self.error(
            "E304",
            crate::diagnostic::Span::default(),
            format!("unsupported checked binary operator {op:?} for {ty:?}"),
        );
        ("zeroinitializer".into(), IrType::Bool)
    }

    fn checked_divisor(
        &mut self,
        fb: &mut FnBuilder,
        kind: IntKind,
        dividend: &str,
        divisor: String,
    ) -> String {
        let ty = kind.llvm_ty();
        let zero = fb.tmp();
        let fail = fb.label("div.zero");
        let ok = fb.label("div.nonzero");
        fb.emit(format!("{zero} = icmp eq {ty} {divisor}, 0"));
        fb.emit(format!("br i1 {zero}, label %{fail}, label %{ok}"));
        fb.start_block(&fail);
        let (message, len) = self.intern_string("minst integer division by zero\n");
        fb.emit(format!(
            "call void @lml_stderr_write(ptr {message}, i32 {len})"
        ));
        fb.emit("call void @lml_exit(i32 1)".into());
        fb.emit("unreachable".into());
        fb.start_block(&ok);
        if !kind.is_signed() {
            return divisor;
        }

        // Both sdiv and srem are undefined at MIN / -1. Substituting +1
        // only for that pair gives the wrapping quotient and a zero remainder.
        let min = -(1i128 << (kind.bits() - 1));
        let at_min = fb.tmp();
        let neg_one = fb.tmp();
        let overflow = fb.tmp();
        let safe = fb.tmp();
        fb.emit(format!("{at_min} = icmp eq {ty} {dividend}, {min}"));
        fb.emit(format!("{neg_one} = icmp eq {ty} {divisor}, -1"));
        fb.emit(format!("{overflow} = and i1 {at_min}, {neg_one}"));
        fb.emit(format!(
            "{safe} = select i1 {overflow}, {ty} 1, {ty} {divisor}"
        ));
        safe
    }
}
