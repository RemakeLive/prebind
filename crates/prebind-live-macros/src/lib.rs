#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{parse_macro_input, Error, FnArg, Item, ItemFn, LitInt, Type};

/// Declare a positive snapshot version and derive Prebind DTO serialization.
#[proc_macro_attribute]
pub fn state(args: TokenStream, item: TokenStream) -> TokenStream {
    let mut version = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("version") && version.is_none() {
            let value: LitInt = meta.value()?.parse()?;
            if value.base10_parse::<u32>()? == 0 {
                return Err(meta.error("state version must be a positive u32"));
            }
            version = Some(value);
            Ok(())
        } else {
            Err(meta.error("expected version = positive integer"))
        }
    });
    parse_macro_input!(args with parser);
    let item = parse_macro_input!(item as Item);
    let (ident, generics) = match &item {
        Item::Struct(item) => (&item.ident, &item.generics),
        Item::Enum(item) => (&item.ident, &item.generics),
        _ => {
            return Error::new_spanned(item, "expected a state struct or enum")
                .into_compile_error()
                .into()
        }
    };
    let Some(version) = version else {
        return Error::new_spanned(ident, "missing state version")
            .into_compile_error()
            .into();
    };
    if !generics.params.is_empty() {
        return Error::new_spanned(generics, "state must not be generic")
            .into_compile_error()
            .into();
    }
    quote! {
        #[::prebind::data]
        #item
        impl ::prebind_live::State for #ident {
            const VERSION: u32 = #version;
        }
    }
    .into()
}

/// Generate `name_hot()`, a typed registration adapter for the command handler.
#[proc_macro_attribute]
pub fn hot(args: TokenStream, item: TokenStream) -> TokenStream {
    handler(args, item, true)
}

/// Generate `name_view()`, a typed registration adapter for the view handler.
#[proc_macro_attribute]
pub fn view(args: TokenStream, item: TokenStream) -> TokenStream {
    handler(args, item, false)
}

fn handler(args: TokenStream, item: TokenStream, mutable: bool) -> TokenStream {
    let item = parse_macro_input!(item as ItemFn);
    let sig = &item.sig;
    let bad = || {
        Error::new_spanned(
            sig,
            if mutable {
                "expected fn(&mut State, String) -> prebind::Result<()>"
            } else {
                "expected fn(&State) -> prebind::Result<String>"
            },
        )
        .into_compile_error()
        .into()
    };
    let Some(FnArg::Typed(first)) = sig.inputs.first() else {
        return bad();
    };
    let Type::Reference(state) = first.ty.as_ref() else {
        return bad();
    };
    if !args.is_empty()
        || sig.inputs.len() != 1 + usize::from(mutable)
        || state.mutability.is_some() != mutable
        || !sig.generics.params.is_empty()
        || sig.generics.where_clause.is_some()
        || sig.variadic.is_some()
        || sig.asyncness.is_some()
        || sig.unsafety.is_some()
        || sig.abi.is_some()
    {
        return bad();
    }
    let ident = &sig.ident;
    let state = &state.elem;
    let vis = &item.vis;
    let (adapter, wrapper) = if mutable {
        (format_ident!("{ident}_hot"), quote!(::prebind_live::Hot))
    } else {
        (format_ident!("{ident}_view"), quote!(::prebind_live::View))
    };
    quote! {
        #item
        #vis fn #adapter() -> #wrapper<#state> {
            #wrapper::new(#ident)
        }
    }
    .into()
}
