#![allow(non_snake_case)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::parse::Parser;
use syn::{
    Attribute, Expr, ExprLit, ImplItem, ItemImpl, Lit, Meta, Token, Type, parse_macro_input,
    punctuated::Punctuated,
};

#[proc_macro_attribute]
pub fn Schedule(_args: TokenStream, input: TokenStream) -> TokenStream {
    collect_method_decorators(
        input,
        &["Cron", "Interval", "Timeout"],
        "schedule_metadata",
        quote!(::schedule::decorators::ScheduleMetadata),
        |attr, _method_name| {
            if attr_name(attr).as_deref() == Some("Cron") {
                return cron_metadata_expr(attr).map(Some);
            }
            Ok(legacy_schedule_expr(attr))
        },
    )
}

fn cron_metadata_expr(attr: &Attribute) -> syn::Result<TokenStream2> {
    let list = attr.meta.require_list()?;
    let args = Punctuated::<Expr, Token![,]>::parse_terminated
        .parse2(list.tokens.clone())?
        .into_iter()
        .collect::<Vec<_>>();
    match args.as_slice() {
        [expression] => Ok(quote!(::schedule::Cron(#expression, None))),
        [expression, options] => Ok(quote!(::schedule::Cron(#expression, Some(#options)))),
        _ => Err(syn::Error::new_spanned(
            attr,
            "Cron expects a cron expression and optional CronOptions",
        )),
    }
}

fn legacy_schedule_expr(attr: &Attribute) -> Option<TokenStream2> {
    match attr_name(attr)?.as_str() {
        "Interval" => {
            let args = attr_args(attr);
            if let [name, timeout] = args.as_slice() {
                let name = lit_string(name)?;
                let timeout = lit_int(timeout)?;
                return Some(
                    quote!(::schedule::decorators::IntervalNamed(Some(#name.into()), #timeout)),
                );
            }
            let timeout = args.first().and_then(lit_int)?;
            Some(quote!(::schedule::Interval(#timeout)))
        }
        "Timeout" => {
            let args = attr_args(attr);
            if let [name, timeout] = args.as_slice() {
                let name = lit_string(name)?;
                let timeout = lit_int(timeout)?;
                return Some(
                    quote!(::schedule::decorators::TimeoutNamed(Some(#name.into()), #timeout)),
                );
            }
            let timeout = args.first().and_then(lit_int)?;
            Some(quote!(::schedule::Timeout(#timeout)))
        }
        _ => None,
    }
}

fn collect_method_decorators<F>(
    input: TokenStream,
    names: &[&str],
    fn_name: &str,
    metadata_ty: TokenStream2,
    mut build_expr: F,
) -> TokenStream
where
    F: FnMut(&Attribute, &str) -> syn::Result<Option<TokenStream2>>,
{
    let mut item = parse_macro_input!(input as ItemImpl);
    let owner_ty = match item.self_ty.as_ref() {
        Type::Path(path) => path,
        _ => {
            return syn::Error::new_spanned(&item.self_ty, "decorator can only decorate impl Type")
                .to_compile_error()
                .into();
        }
    };
    let generated_fn = syn::Ident::new(fn_name, proc_macro2::Span::call_site());
    let mut entries = Vec::new();
    let mut bindings = Vec::new();
    for impl_item in item.items.iter_mut() {
        let ImplItem::Fn(method) = impl_item else {
            continue;
        };
        let method_name = method.sig.ident.to_string();
        let method_ident = &method.sig.ident;
        let mut retained = Vec::new();
        for attr in method.attrs.drain(..) {
            if attr_name(&attr)
                .as_deref()
                .is_some_and(|attr_name| names.iter().any(|name| attr_name == *name))
            {
                let expr = match build_expr(&attr, &method_name) {
                    Ok(expr) => expr,
                    Err(err) => return err.to_compile_error().into(),
                };
                if let Some(expr) = expr {
                    entries.push(quote!((#method_name, #expr)));
                    let has_receiver = method.sig.receiver().is_some();
                    if method.sig.inputs.len() == usize::from(has_receiver)
                        && method
                            .sig
                            .receiver()
                            .is_none_or(|r| r.reference.is_some() && r.mutability.is_none())
                    {
                        let call = if has_receiver {
                            quote!(owner.#method_ident())
                        } else {
                            quote!(#owner_ty::#method_ident())
                        };
                        let await_call = method.sig.asyncness.is_some().then(|| quote!(.await));
                        bindings.push(quote! {
                            scheduler.register_discovered(
                                &format!("{}::{}::{}#{index}", module_path!(), stringify!(#owner_ty), #method_name),
                                #expr,
                                options,
                                {
                                    let owner = owner.clone();
                                    move || {
                                        let owner = owner.clone();
                                        async move { let _ = (&owner, #call #await_call); }
                                    }
                                },
                            )?;
                        });
                    }
                }
            } else {
                retained.push(attr);
            }
        }
        method.attrs = retained;
    }

    let registration = (!bindings.is_empty() && item.generics.params.is_empty()).then(|| {
        quote! {
            ::schedule::inventory::submit! {
                ::schedule::scheduler::ScheduleRegistration {
                    owner: || ::std::any::TypeId::of::<#owner_ty>(),
                    bind: |instance, scheduler, options, index| {
                        if let Ok(owner) = instance.downcast::<#owner_ty>() {
                            #(#bindings)*
                        }
                        Ok(())
                    },
                }
            }
        }
    });
    quote! {
        #item
        #registration

        impl #owner_ty {
            pub fn #generated_fn() -> Vec<(&'static str, #metadata_ty)> {
                vec![#(#entries),*]
            }
        }
    }
    .into()
}

fn attr_name(attr: &Attribute) -> Option<String> {
    attr.path()
        .segments
        .last()
        .map(|segment| segment.ident.to_string())
}

fn attr_args(attr: &Attribute) -> Vec<Expr> {
    let Meta::List(list) = &attr.meta else {
        return Vec::new();
    };
    Punctuated::<Expr, Token![,]>::parse_terminated
        .parse2(list.tokens.clone())
        .map(|items| items.into_iter().collect())
        .unwrap_or_default()
}

fn lit_string(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Str(value),
            ..
        }) => Some(value.value()),
        _ => None,
    }
}

fn lit_int(expr: &Expr) -> Option<u64> {
    match expr {
        Expr::Lit(ExprLit {
            lit: Lit::Int(value),
            ..
        }) => value.base10_parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_quote;

    #[test]
    fn cron_accepts_enum_and_runtime_expressions() {
        let attr: Attribute =
            parse_quote!(#[Cron(CronExpression::EVERY_SECOND, CronOptions::default())]);
        let expr = cron_metadata_expr(&attr).unwrap().to_string();
        assert!(expr.contains("EVERY_SECOND"));
        assert!(expr.contains("Some"));
        let attr: Attribute = parse_quote!(#[Cron("0 0 1 * * *")]);
        assert!(
            cron_metadata_expr(&attr)
                .unwrap()
                .to_string()
                .contains("None")
        );
    }

    #[test]
    fn cron_rejects_malformed_declarations_instead_of_discarding_them() {
        for attr in [
            parse_quote!(#[Cron]),
            parse_quote!(#[Cron()]),
            parse_quote!(#[Cron("0 0 * * *", CronOptions::default(), true)]),
        ] {
            assert!(cron_metadata_expr(&attr).is_err());
        }
    }
}
