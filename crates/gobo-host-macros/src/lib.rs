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
                "i64" | "f64" | "bool" | "Vec3" | "EntityId"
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
        // the `///` lines of the function: the interface carries them for hover and completion
        let doc: String = f
            .attrs
            .iter()
            .filter_map(|a| match &a.meta {
                syn::Meta::NameValue(nv) if nv.path.is_ident("doc") => match &nv.value {
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(l),
                        ..
                    }) => Some(l.value().trim().to_string()),
                    _ => None,
                },
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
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
                        __s.push_str(&<#arg_tys as ::gobo::GoboValue>::gobo_name());
                    )*
                    __s.push(')');
                    let __r = <#ret_ty as ::gobo::GoboValue>::gobo_name();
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
                    let #n = unsafe { <#t as ::gobo::GoboTy>::read(__args.add(__off)) };
                    __off += <#t as ::gobo::GoboTy>::SLOTS;
                }
            });
            let unwrap = if fallible {
                quote!(match #call { Ok(v) => v, Err(_) => return ::core::result::Result::Err(::gobo::Trap::Host) })
            } else {
                call
            };
            tramps.push(quote! {
                #[doc(hidden)]
                unsafe fn #tramp(__ctx: *mut (), __args: *mut u64) -> ::core::result::Result<(), ::gobo::Trap> {
                    let __ctx = unsafe { &mut *(__ctx as *mut #ctx) };
                    #[allow(unused_mut, unused_assignments)]
                    let mut __off = 0usize;
                    #(#reads)*
                    let __r: #ret_ty = #unwrap;
                    unsafe { <#ret_ty as ::gobo::GoboTy>::write(__r, __args) };
                    ::core::result::Result::Ok(())
                }
            });
            descs.push(quote! {
                ::gobo::HostFnDesc::raw(#fname_str, #signature, Self::#tramp).with_doc(#doc)
            });
        } else {
            let idx = 0..arg_names.len();
            let reads = arg_names.iter().zip(&arg_tys).zip(idx).map(|((n, t), i)| {
                quote! {
                    let #n = <#t as ::gobo::GoboValue>::from_value(&__args[#i])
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
                unsafe fn #tramp(__ctx: *mut (), __args: &[::gobo::Value]) -> ::core::result::Result<::gobo::Value, ::std::string::String> {
                    let __ctx = unsafe { &mut *(__ctx as *mut #ctx) };
                    #(#reads)*
                    let __r: #ret_ty = #unwrap;
                    ::core::result::Result::Ok(<#ret_ty as ::gobo::GoboValue>::to_value(__r))
                }
            });
            descs.push(quote! {
                ::gobo::HostFnDesc::values(#fname_str, #signature, Self::#tramp).with_doc(#doc)
            });
        }
    }

    quote! {
        #imp
        impl #self_ty {
            #(#tramps)*
            /// The host module generated by `#[gobo_host::module]`.
            pub fn module() -> ::gobo::Module<#ctx> {
                ::gobo::Module::new(#name, ::std::vec![#(#descs),*])
            }
        }
    }
    .into()
}

// ---- #[derive(GoboData)] -----------------------------------------------------------------------

/// `#[derive(GoboData)]` on a struct of plain numbers, booleans and a few math types: the struct
/// crosses into Gobo as a run of VM slots (`to_words` / `apply_words`, a few nanoseconds, no
/// reflection) and describes itself in `.goboi` (`goboi()`), so a Rust component works in scripts
/// with typed fields and completion.
///
/// Field types: `f32` and `f64` (`float`), the integer types (`int`), `bool`. Attributes:
/// `#[gobo(vec3)]` (a type with `Into<[f32; 3]>` and `From<[f32; 3]>`, such as glam's `Vec3`),
/// `#[gobo(quat)]` (`[f32; 4]`), `#[gobo(entity)]` (a type with `to_bits()` and `from_bits(u64)`),
/// `#[gobo(nested)]` (another `GoboData`), `#[gobo(skip)]`. On the struct:
/// `#[gobo(component)]` (and `event`, `message`, `resource`) marks the role for the ECS layer, and
/// `#[gobo(name = "Other")]` renames the Gobo type.
#[proc_macro_derive(GoboData, attributes(gobo))]
pub fn derive_gobo_data(input: TokenStream) -> TokenStream {
    let item = parse_macro_input!(input as syn::DeriveInput);
    match gobo_data(&item) {
        Ok(t) => t.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn gobo_attrs(attrs: &[syn::Attribute]) -> syn::Result<Vec<(String, Option<String>)>> {
    let mut out = Vec::new();
    for a in attrs.iter().filter(|a| a.path().is_ident("gobo")) {
        a.parse_nested_meta(|m| {
            let key = m
                .path
                .get_ident()
                .map(|i| i.to_string())
                .ok_or_else(|| m.error("expected a name"))?;
            let val = if m.input.peek(syn::Token![=]) {
                let v: Lit = m.value()?.parse()?;
                match v {
                    Lit::Str(s) => Some(s.value()),
                    _ => return Err(m.error("expected a string")),
                }
            } else {
                None
            };
            out.push((key, val));
            Ok(())
        })?;
    }
    Ok(out)
}

fn gobo_data(item: &syn::DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let syn::Data::Struct(st) = &item.data else {
        return Err(syn::Error::new_spanned(
            item,
            "GoboData can only be derived for a struct",
        ));
    };
    let syn::Fields::Named(fields) = &st.fields else {
        return Err(syn::Error::new_spanned(
            item,
            "GoboData needs a struct with named fields",
        ));
    };
    let ident = &item.ident;
    let sattrs = gobo_attrs(&item.attrs)?;
    let name = sattrs
        .iter()
        .find(|(k, _)| k == "name")
        .and_then(|(_, v)| v.clone())
        .unwrap_or_else(|| ident.to_string());
    let role: String = sattrs
        .iter()
        .find(|(k, _)| matches!(k.as_str(), "component" | "event" | "message" | "resource"))
        .map(|(k, _)| format!("@{k} "))
        .unwrap_or_default();
    let mut slot_terms = Vec::new();
    let mut decls = Vec::new(); // (gobo name, type expression for the slot count / text)
    let mut writes = Vec::new();
    let mut reads = Vec::new();
    let mut nested_decls = Vec::new();
    for f in &fields.named {
        let fa = gobo_attrs(&f.attrs)?;
        if fa.iter().any(|(k, _)| k == "skip") {
            continue;
        }
        let fid = f.ident.as_ref().unwrap();
        let fname = fid.to_string();
        let fty = &f.ty;
        let has = |k: &str| fa.iter().any(|(x, _)| x == k);
        let (gobo_ty, slots, w, r): (
            proc_macro2::TokenStream,
            proc_macro2::TokenStream,
            proc_macro2::TokenStream,
            proc_macro2::TokenStream,
        ) = if has("vec3") {
            (
                quote! { "Vec3".to_string() },
                quote! { 2usize },
                quote! { ::gobo::codec::write_vec3(<[f32; 3]>::from(::core::clone::Clone::clone(&self.#fid)), &mut out[__at..]); },
                quote! { self.#fid = <#fty as ::core::convert::From<[f32; 3]>>::from(::gobo::codec::read_vec3(&w[__at..])); },
            )
        } else if has("quat") {
            (
                quote! { "Quat".to_string() },
                quote! { 4usize },
                quote! { ::gobo::codec::write_quat(<[f32; 4]>::from(::core::clone::Clone::clone(&self.#fid)), &mut out[__at..]); },
                quote! { self.#fid = <#fty as ::core::convert::From<[f32; 4]>>::from(::gobo::codec::read_quat(&w[__at..])); },
            )
        } else if has("entity") {
            (
                quote! { "Entity".to_string() },
                quote! { 1usize },
                quote! { out[__at] = self.#fid.to_bits(); },
                quote! { self.#fid = <#fty>::from_bits(w[__at]); },
            )
        } else if has("nested") {
            nested_decls.push(quote! { <#fty as ::gobo::GoboData>::goboi() });
            (
                quote! { <#fty as ::gobo::GoboData>::NAME.to_string() },
                quote! { <#fty as ::gobo::GoboData>::SLOTS },
                quote! { ::gobo::GoboData::to_words(&self.#fid, &mut out[__at..]); },
                quote! { ::gobo::GoboData::apply_words(&mut self.#fid, &w[__at..]); },
            )
        } else {
            let tn = match fty {
                Type::Path(p) => p
                    .path
                    .segments
                    .last()
                    .map(|s| s.ident.to_string())
                    .unwrap_or_default(),
                _ => String::new(),
            };
            match tn.as_str() {
                "f32" | "f64" => (
                    quote! { "float".to_string() },
                    quote! { 1usize },
                    quote! { out[__at] = (self.#fid as f64).to_bits(); },
                    quote! { self.#fid = f64::from_bits(w[__at]) as #fty; },
                ),
                "bool" => (
                    quote! { "bool".to_string() },
                    quote! { 1usize },
                    quote! { out[__at] = self.#fid as u64; },
                    quote! { self.#fid = w[__at] != 0; },
                ),
                "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" => {
                    (
                        quote! { "int".to_string() },
                        quote! { 1usize },
                        quote! { out[__at] = (self.#fid as i64) as u64; },
                        quote! { self.#fid = (w[__at] as i64) as #fty; },
                    )
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        fty,
                        "unsupported field type: use f32, f64, an integer, bool, or #[gobo(vec3 | quat | entity | nested | skip)]",
                    ));
                }
            }
        };
        slot_terms.push(slots.clone());
        decls.push(quote! { format!("    {}: {},\n", #fname, #gobo_ty) });
        writes.push(quote! { { let __at = __off; #w __off += #slots; } });
        reads.push(quote! { { let __at = __off; #r __off += #slots; } });
    }
    // the module the type lives in for scripts (`use volley::Pad`): the crate's name unless
    // `#[gobo(module = "other")]` (`module = ""` keeps the type in no module at all)
    let module_expr = match sattrs.iter().find(|(k, _)| k == "module") {
        Some((_, Some(v))) => quote! { #v },
        _ => quote! { env!("CARGO_CRATE_NAME") },
    };
    let header_prefix = role.clone();
    let header_suffix = format!("struct {name} {{\n");
    Ok(quote! {
        impl ::gobo::GoboData for #ident {
            const NAME: &'static str = #name;
            const MODULE: &'static str = #module_expr;
            const SLOTS: usize = 0 #(+ #slot_terms)*;
            fn goboi() -> String {
                let mut s = String::new();
                #( s.push_str(&#nested_decls); )*
                s.push_str(#header_prefix);
                if !<Self as ::gobo::GoboData>::MODULE.is_empty() {
                    s.push_str(&format!("@module(\"{}\") ", <Self as ::gobo::GoboData>::MODULE));
                }
                s.push_str(#header_suffix);
                #( s.push_str(&#decls); )*
                s.push_str("}\n");
                s
            }
            #[allow(unused_assignments, unused_mut)]
            fn to_words(&self, out: &mut [u64]) {
                let mut __off = 0usize;
                #(#writes)*
            }
            #[allow(unused_assignments, unused_mut)]
            fn apply_words(&mut self, w: &[u64]) {
                let mut __off = 0usize;
                #(#reads)*
            }
        }
    })
}
