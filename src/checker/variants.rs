//! Bare members are zero-argument constructions. All three spellings use
//! ordinary call inference and validation, not a second payload type system.
use super::*;

impl Checker<'_> {
    pub(super) fn check_variant(
        &mut self,
        target: (&str, &EnumInfo),
        variant: &str,
        explicit: &[TypeExpr],
        args: &[CallArg],
        actual: &[Option<TypeExpr>],
        span: Span,
    ) -> Option<TypeExpr> {
        let (owner, info) = target;
        let name = format!("{owner}.{variant}");
        let Some(fields) = info.variants.get(variant) else {
            let msg = format!("enum `{owner}` has no variant `{variant}`");
            if let Some(near) = crate::diagnostic::suggest_closest(
                variant,
                info.variants.keys().map(String::as_str),
            ) {
                self.error_hint("E206", span, msg, format!("did you mean `{owner}.{near}`?"));
            } else {
                self.error("E206", span, msg);
            }
            return None;
        };
        if fields.len() != args.len() {
            self.error(
                "E204",
                span,
                format!(
                    "variant `{name}` expects {} argument(s), found {}",
                    fields.len(),
                    args.len()
                ),
            );
            return None;
        }
        let sig = FnSig {
            instance: None,
            immediate_flag: false,
            owner_args: Vec::new(),
            is_pub: info.is_pub,
            generic_params: info.generic_params.clone(),
            receiver: Receiver::None,
            params: fields
                .iter()
                .cloned()
                .map(|ty| (ParamMode::ReadOnly, ty))
                .collect(),
            ret_ty: Some(TypeExpr::Named {
                name: owner.into(),
                args: info
                    .generic_params
                    .iter()
                    .map(|p| TypeExpr::Named {
                        name: p.name.clone(),
                        args: vec![],
                        span,
                    })
                    .collect(),
                span,
            }),
        };
        self.check_call_args(&name, &sig.params, args, span);
        let result = self.instantiate_signature(Some(args), &name, &sig, explicit, actual, span);
        self.store_arguments(args, actual);
        self.finish_call_borrows_and_moves(None, &[], args);
        result
    }
}
