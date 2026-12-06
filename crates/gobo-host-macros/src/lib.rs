//! `#[gobo_host::module(name = "game", ctx = Game)]` on an `impl` block: every associated function
//! whose first parameter is `&Ctx` / `&mut Ctx` becomes a Gobo-callable host function.
//!
//! The macro keeps the functions as written and adds `Self::module() -> gobo_host::Module<Ctx>`
//! with one generated trampoline per function.
//!
//! * A function whose parameters and result are all `i64`, `f64`, `bool`, `Vec3` or `()` gets the
//!   **raw** trampoline: it reads the arguments from the VM's slots (`GoboTy::read`), calls the
//!   function with the borrowed context and writes the result back to the first slot (a few
//!   nanoseconds). `Result<T, _>` turns `Err` into a script trap.
//! * Any other signature (`String`, `Vec<T>`, `Option<T>`, `Value` for structs, `data` and enums)
//!   gets the **value** trampoline: the VM decodes the arguments into `Value`s, and `Err(e)`
//!   traps the script **with the message** `e.to_string()`.
//!
//! Each function also gets its Gobo signature in `.goboi` syntax, built from the Rust types;
//! `#[gobo(sig = "(a: Hit, b: int) -> Hit?")]` on a function overrides it (needed for `Value`),
//! and `#[gobo(values)]` forces the value trampoline.

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{FnArg, ImplItem, ItemImpl, Lit, Pat, ReturnType, Type, parse_macro_input};

/// Is this one of the types a raw trampoline can read and write?
fn is_raw_ty(t: &Type) -> bool {
    match t {
        Type::Tuple(tt) => tt.elems.is_empty(),
        Type::Path(p) => p.path.segments.last().is_some_and(|s| {
            matches!(
                s.ident.to_string().as_str(),
                "i64" | "f64" | "bool" | "Vec3"
            )
        }),
        _ => false,
    }
}

/// `#[gobo(sig = "..")]` and `#[gobo(values)]` on a function; the attribute is removed.
fn take_gobo_attr(attrs: &mut Vec<syn::Attribute>) -> (Option<String>, bool) {
    let (mut sig, mut values) = (None, false);
    attrs.retain(|a| {
        if !a.path().is_ident("gobo") {
            return true;
        }
        let _ = a.parse_nested_meta(|m| {
            if m.path.is_ident("sig") {
                if let Lit::Str(l) = m.value()?.parse()? {
                    sig = Some(l.value());
                }
            } else if m.path.is_ident("values") {
                values = true;
            }
            Ok(())
        });
        false
    });
    (sig, values)
}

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
    let mut imp = parse_macro_input!(item as ItemImpl);
    // the `#[gobo(..)]` attributes per function, read before the impl is re-emitted
    let mut overrides: std::collections::HashMap<String, (Option<String>, bool)> =
        std::collections::HashMap::new();
    for it in &mut imp.items {
        if let ImplItem::Fn(f) = it {
            let o = take_gobo_attr(&mut f.attrs);
            overrides.insert(f.sig.ident.to_string(), o);
        }
    }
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
        let mut gobo_names: Vec<String> = Vec::new();
        for (i, a) in inputs.enumerate() {
            let FnArg::Typed(t) = a else {
                return syn::Error::new_spanned(a, "host functions cannot take `self`")
                    .to_compile_error()
                    .into();
            };
            gobo_names.push(match &*t.pat {
                Pat::Ident(id) => id.ident.to_string().trim_start_matches('_').to_string(),
                _ => format!("a{i}"),
            });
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
        let fname_str = fname.to_string();
        let (sig_override, force_values) =
            overrides.get(&fname_str).cloned().unwrap_or((None, false));
        let raw = !force_values && arg_tys.iter().all(is_raw_ty) && is_raw_ty(&ret_ty);
        let ctx_borrow = if ctx_mut {
            quote!(&mut *__ctx)
        } else {
            quote!(&*__ctx)
        };
        let call = quote!(Self::#fname(#ctx_borrow, #(#arg_names),*));
        let signature = match sig_override {
            Some(s) => quote!(::std::string::String::from(#s)),
            None => {
                let idx = 0..gobo_names.len();
                quote! {{
                    let mut __s = ::std::string::String::from("(");
                    #(
                        if #idx > 0 { __s.push_str(", "); }
                        __s.push_str(#gobo_names);
                        __s.push_str(": ");
                        __s.push_str(&<#arg_tys as ::gobo_host::GoboValue>::gobo_name());
                    )*
                    __s.push(')');
                    let __r = <#ret_ty as ::gobo_host::GoboValue>::gobo_name();
                    if __r != "()" {
                        __s.push_str(" -> ");
                        __s.push_str(&__r);
                    }
                    __s
                }}
            }
        };
        if raw {
            let reads = arg_names.iter().zip(&arg_tys).map(|(n, t)| {
                quote! {
                    let #n = unsafe { <#t as ::gobo_host::GoboTy>::read(__args.add(__off)) };
                    __off += <#t as ::gobo_host::GoboTy>::SLOTS;
                }
            });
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
            descs.push(quote! {
                ::gobo_host::HostFnDesc::raw(#fname_str, #signature, Self::#tramp)
            });
        } else {
            let idx = 0..arg_names.len();
            let reads = arg_names.iter().zip(&arg_tys).zip(idx).map(|((n, t), i)| {
                quote! {
                    let #n = <#t as ::gobo_host::GoboValue>::from_value(&__args[#i])
                        .map_err(|e| ::std::format!("argument {}: {}", #i + 1, e))?;
                }
            });
            let unwrap = if fallible {
                quote!(match #call { Ok(v) => v, Err(e) => return ::core::result::Result::Err(::std::string::ToString::to_string(&e)) })
            } else {
                call
            };
            tramps.push(quote! {
                #[doc(hidden)]
                unsafe fn #tramp(__ctx: *mut (), __args: &[::gobo_host::Value]) -> ::core::result::Result<::gobo_host::Value, ::std::string::String> {
                    let __ctx = unsafe { &mut *(__ctx as *mut #ctx) };
                    #(#reads)*
                    let __r: #ret_ty = #unwrap;
                    ::core::result::Result::Ok(<#ret_ty as ::gobo_host::GoboValue>::to_value(__r))
                }
            });
            descs.push(quote! {
                ::gobo_host::HostFnDesc::values(#fname_str, #signature, Self::#tramp)
            });
        }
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
