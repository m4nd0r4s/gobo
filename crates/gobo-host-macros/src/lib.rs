//! `#[gobo_host::module(name = "game", ctx = Game)]` on an `impl` block: every associated function
//! whose first parameter is `&Ctx` / `&mut Ctx` becomes a Gobo-callable host function.
//!
//! The macro keeps the functions as written and adds `Self::module() -> gobo_host::Module<Ctx>`
//! with one generated trampoline per function. A trampoline reads the arguments from the VM's
//! slots (`GoboTy::read`), calls the function with the borrowed context, and writes the result
//! back to the first slot. A return type of `Result<T, _>` turns `Err` into a script trap.

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{FnArg, ImplItem, ItemImpl, Pat, ReturnType, Type, parse_macro_input};

#[proc_macro_attribute]
pub fn module(attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut name: Option<syn::LitStr> = None;
    let mut ctx: Option<Type> = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("name") {
            name = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("ctx") {
            ctx = Some(meta.value()?.parse()?);
        } else {
            return Err(meta.error("expected `name = \"...\"` or `ctx = Type`"));
        }
        Ok(())
    });
    parse_macro_input!(attr with parser);
    let imp = parse_macro_input!(item as ItemImpl);
    let Some(ctx) = ctx else {
        return syn::Error::new_spanned(&imp.self_ty, "gobo module: `ctx = Type` is required")
            .to_compile_error()
            .into();
    };
    let name = name.map_or_else(|| "host".to_string(), |n| n.value());
    let self_ty = &imp.self_ty;

    let mut tramps = Vec::new();
    let mut descs = Vec::new();
    for it in &imp.items {
        let ImplItem::Fn(f) = it else { continue };
        let fname = &f.sig.ident;
        let mut inputs = f.sig.inputs.iter();
        // first parameter: the borrowed context
        let ctx_mut = match inputs.next() {
            Some(FnArg::Typed(t)) => match &*t.ty {
                Type::Reference(r) => r.mutability.is_some(),
                _ => {
                    return syn::Error::new_spanned(
                        &t.ty,
                        "the first parameter must be `&Ctx` or `&mut Ctx`",
                    )
                    .to_compile_error()
                    .into();
                }
            },
            _ => continue, // not a host function (no parameters, or a method)
        };
        let mut arg_names = Vec::new();
        let mut arg_tys = Vec::new();
        for (i, a) in inputs.enumerate() {
            let FnArg::Typed(t) = a else {
                return syn::Error::new_spanned(a, "host functions cannot take `self`")
                    .to_compile_error()
                    .into();
            };
            let _ = matches!(&*t.pat, Pat::Ident(_));
            arg_names.push(format_ident!("__a{}", i));
            arg_tys.push((*t.ty).clone());
        }
        // return type: T, () or Result<T, E>
        let (ret_ty, fallible): (Type, bool) = match &f.sig.output {
            ReturnType::Default => (syn::parse_quote!(()), false),
            ReturnType::Type(_, t) => match &**t {
                Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Result") => {
                    let seg = p.path.segments.last().unwrap();
                    match &seg.arguments {
                        syn::PathArguments::AngleBracketed(ab) => match ab.args.first() {
                            Some(syn::GenericArgument::Type(t0)) => (t0.clone(), true),
                            _ => ((**t).clone(), false),
                        },
                        _ => ((**t).clone(), false),
                    }
                }
                other => (other.clone(), false),
            },
        };
        let tramp = format_ident!("__gobo_tramp_{}", fname);
        let ctx_borrow = if ctx_mut {
            quote!(&mut *__ctx)
        } else {
            quote!(&*__ctx)
        };
        let reads = arg_names.iter().zip(&arg_tys).map(|(n, t)| {
            quote! {
                let #n = unsafe { <#t as ::gobo_host::GoboTy>::read(__args.add(__off)) };
                __off += <#t as ::gobo_host::GoboTy>::SLOTS;
            }
        });
        let call = quote!(Self::#fname(#ctx_borrow, #(#arg_names),*));
        let unwrap = if fallible {
            quote!(match #call { Ok(v) => v, Err(_) => return ::core::result::Result::Err(::gobo_host::Trap::Host) })
        } else {
            call
        };
        tramps.push(quote! {
            #[doc(hidden)]
            unsafe fn #tramp(__ctx: *mut (), __args: *mut u64) -> ::core::result::Result<(), ::gobo_host::Trap> {
                let __ctx = unsafe { &mut *(__ctx as *mut #ctx) };
                #[allow(unused_mut, unused_assignments)]
                let mut __off = 0usize;
                #(#reads)*
                let __r: #ret_ty = #unwrap;
                unsafe { <#ret_ty as ::gobo_host::GoboTy>::write(__r, __args) };
                ::core::result::Result::Ok(())
            }
        });
        let fname_str = fname.to_string();
        descs.push(quote! {
            ::gobo_host::HostFnDesc {
                name: #fname_str,
                params: ::std::vec![#(<#arg_tys as ::gobo_host::GoboTy>::TY),*],
                ret: <#ret_ty as ::gobo_host::GoboTy>::TY,
                func: Self::#tramp,
            }
        });
    }

    quote! {
        #imp
        impl #self_ty {
            #(#tramps)*
            /// The host module generated by `#[gobo_host::module]`.
            pub fn module() -> ::gobo_host::Module<#ctx> {
                ::gobo_host::Module::new(#name, ::std::vec![#(#descs),*])
            }
        }
    }
    .into()
}
