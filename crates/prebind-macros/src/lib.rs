#![forbid(unsafe_code)]

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as Tokens, TokenTree};
use quote::{format_ident, quote, ToTokens};
use syn::{
    ext::IdentExt, parse_macro_input, Attribute, Data, DeriveInput, Error, Fields, FnArg,
    GenericArgument, Ident, ItemTrait, LitInt, LitStr, Pat, PathArguments, ReturnType, TraitItem,
    Type, Visibility,
};

mod deprecation;
mod exports;

fn output(result: syn::Result<Tokens>) -> TokenStream {
    result.unwrap_or_else(Error::into_compile_error).into()
}

fn check_attrs(attrs: &[Attribute]) -> syn::Result<()> {
    for attr in attrs {
        if ["serde", "cfg", "cfg_attr"]
            .iter()
            .any(|key| attr.path().is_ident(key))
        {
            return Err(Error::new_spanned(
                attr,
                "wire schema does not support custom serde or conditional fields",
            ));
        }
    }
    Ok(())
}

fn record_fields(fields: &syn::FieldsNamed) -> syn::Result<Vec<Tokens>> {
    fields
        .named
        .iter()
        .map(|field| {
            check_attrs(&field.attrs)?;
            let name = field
                .ident
                .as_ref()
                .expect("named field")
                .unraw()
                .to_string();
            let ty = owned(&field.ty)?;
            Ok(quote!(::prebind::Field {
                name: #name.into(), ty: <#ty as ::prebind::LinkType>::schema(),
            }))
        })
        .collect()
}

fn enum_schema(enumeration: &syn::DataEnum) -> syn::Result<(Tokens, Tokens)> {
    let mut cases = Vec::new();
    let mut names = Vec::new();
    let mut checks = Vec::new();
    let mut payloads = false;
    for variant in &enumeration.variants {
        check_attrs(&variant.attrs)?;
        if variant.discriminant.is_some() {
            return Err(Error::new_spanned(
                variant,
                "wire enums do not support explicit discriminants",
            ));
        }
        let ident = &variant.ident;
        let name = ident.unraw().to_string();
        let payload = match &variant.fields {
            Fields::Unit => {
                checks.push(quote!(Self::#ident => true));
                quote!(::core::option::Option::None)
            }
            Fields::Unnamed(fields) => {
                payloads = true;
                if !(1..=12).contains(&fields.unnamed.len()) {
                    return Err(Error::new_spanned(fields, "wire variant tuples must have 1 to 12 fields; use a plain unit variant for no payload"));
                }
                let types = fields
                    .unnamed
                    .iter()
                    .map(|field| {
                        check_attrs(&field.attrs)?;
                        owned(&field.ty)
                    })
                    .collect::<syn::Result<Vec<_>>>()?;
                let bindings: Vec<_> = (0..types.len())
                    .map(|i| format_ident!("__prebind_field_{i}", span = Span::mixed_site()))
                    .collect();
                checks.push(quote!(Self::#ident(#(#bindings),*) => {
                    true #(&& ::prebind::LinkType::valid_wire_value(#bindings))*
                }));
                let ty = match types.as_slice() {
                    [ty] => quote!(<#ty as ::prebind::LinkType>::schema()),
                    _ => quote!(::prebind::Type::Tuple(
                        vec![#(<#types as ::prebind::LinkType>::schema()),*]
                    )),
                };
                quote!(::core::option::Option::Some(#ty))
            }
            Fields::Named(fields) => {
                payloads = true;
                let entries = record_fields(fields)?;
                let members = fields
                    .named
                    .iter()
                    .map(|field| field.ident.as_ref().expect("named field"));
                let bindings: Vec<_> = (0..fields.named.len())
                    .map(|i| format_ident!("__prebind_field_{i}", span = Span::mixed_site()))
                    .collect();
                checks.push(quote!(Self::#ident { #( #members: #bindings ),* } => {
                    true #(&& ::prebind::LinkType::valid_wire_value(#bindings))*
                }));
                quote!(::core::option::Option::Some(::prebind::Type::Record(
                    vec![#(#entries),*]
                )))
            }
        };
        cases.push(quote!(::prebind::Variant { name: #name.into(), payload: #payload }));
        names.push(name);
    }
    if payloads {
        Ok((
            quote!(::prebind::Type::Union(vec![#(#cases),*])),
            quote!(fn valid_wire_value(&self) -> bool { match self { #(#checks),* } }),
        ))
    } else {
        Ok((
            quote!(::prebind::Type::Enum(vec![#(#names.into()),*])),
            Tokens::new(),
        ))
    }
}

fn schema(input: &DeriveInput) -> syn::Result<Tokens> {
    for attr in &input.attrs {
        if attr.path().is_ident("serde") {
            attr.parse_nested_meta(|meta| {
                if !meta.path.is_ident("crate") {
                    return Err(meta.error("custom serde representations are not supported"));
                }
                let _: LitStr = meta.value()?.parse()?;
                Ok(())
            })?;
        } else {
            check_attrs(std::slice::from_ref(attr))?;
        }
    }
    let name = &input.ident;
    if !input.generics.params.is_empty() || input.generics.where_clause.is_some() {
        return Err(Error::new_spanned(name, "wire DTOs cannot be generic"));
    }
    let (shape, validate) = match &input.data {
        Data::Struct(record) => {
            let Fields::Named(fields) = &record.fields else {
                return Err(Error::new_spanned(
                    name,
                    "wire records must have named fields",
                ));
            };
            let entries = record_fields(fields)?;
            let members = fields
                .named
                .iter()
                .map(|field| field.ident.as_ref().expect("named field"));
            (
                quote!(::prebind::Type::Record(vec![#(#entries),*])),
                quote!(fn valid_wire_value(&self) -> bool {
                    true #(&& ::prebind::LinkType::valid_wire_value(&self.#members))*
                }),
            )
        }
        Data::Enum(enumeration) if !enumeration.variants.is_empty() => enum_schema(enumeration)?,
        _ => {
            return Err(Error::new_spanned(
                name,
                "expected a named record or nonempty enum",
            ))
        }
    };
    Ok(quote!(
        impl ::prebind::LinkType for #name {
            fn schema() -> ::prebind::Type { ::prebind::dto_schema::<Self>(|| #shape) }
            #validate
        }
    ))
}

/// Derive the schema for a named record or externally tagged enum.
#[proc_macro_derive(LinkType, attributes(serde))]
pub fn derive_schema(input: TokenStream) -> TokenStream {
    let ast = parse_macro_input!(input as DeriveInput);
    output(schema(&ast))
}

/// Generate the schema and the default Serde implementations for a wire DTO.
#[proc_macro_attribute]
pub fn data(attr: TokenStream, input: TokenStream) -> TokenStream {
    let ast = parse_macro_input!(input as DeriveInput);
    data_impl(attr, ast, false)
}

/// Define a wire enum for use as the error type of a domain outcome.
#[proc_macro_attribute]
pub fn error(attr: TokenStream, input: TokenStream) -> TokenStream {
    let ast = parse_macro_input!(input as DeriveInput);
    data_impl(attr, ast, true)
}

fn data_impl(attr: TokenStream, ast: DeriveInput, error: bool) -> TokenStream {
    output(if attr.is_empty() {
        if error && !matches!(ast.data, Data::Enum(_)) {
            return Error::new_spanned(&ast.ident, "prebind::error requires an enum")
                .into_compile_error()
                .into();
        }
        check_attrs(&ast.attrs)
            .and_then(|()| schema(&ast))
            .map(|implementation| {
                quote!(
                    #[derive(::prebind::serde::Serialize, ::prebind::serde::Deserialize)]
                    #[serde(crate = "::prebind::serde")]
                    #ast
                    #implementation
                )
            })
    } else {
        Err(Error::new_spanned(
            &ast.ident,
            if error {
                "error does not accept options"
            } else {
                "data does not accept options"
            },
        ))
    })
}

fn owned(ty: &Type) -> syn::Result<&Type> {
    match ty {
        Type::Path(path) if path.qself.is_none() => {
            for segment in &path.path.segments {
                if let PathArguments::AngleBracketed(args) = &segment.arguments {
                    for arg in &args.args {
                        match arg {
                            GenericArgument::Type(inner) => {
                                owned(inner)?;
                            }
                            _ => return Err(Error::new_spanned(arg, "wire types must be owned")),
                        }
                    }
                }
            }
            Ok(ty)
        }
        Type::Tuple(tuple) if tuple.elems.len() <= 12 => {
            for element in &tuple.elems {
                owned(element)?;
            }
            Ok(ty)
        }
        Type::Array(array) => {
            owned(&array.elem)?;
            Ok(ty)
        }
        _ => Err(Error::new_spanned(
            ty,
            "expected an owned LinkType; tuples support up to 12 elements",
        )),
    }
}

fn result_type(return_type: &ReturnType) -> syn::Result<&Type> {
    if let ReturnType::Type(_, ty) = return_type {
        if let Type::Path(path) = ty.as_ref() {
            if let Some(segment) = path.path.segments.last().filter(|s| s.ident == "Result") {
                if let PathArguments::AngleBracketed(args) = &segment.arguments {
                    if let (1, Some(GenericArgument::Type(ty))) =
                        (args.args.len(), args.args.first())
                    {
                        return owned(ty);
                    }
                }
            }
        }
    }
    Err(Error::new_spanned(
        return_type,
        "expected prebind::Result<OwnedType>",
    ))
}

struct Operation<'a> {
    ident: &'a Ident,
    name: String,
    params: Vec<(&'a Ident, String, &'a Type)>,
    reply: &'a Type,
    deprecated: Option<LitStr>,
}

impl Operation<'_> {
    fn deprecated_attr(&self) -> Option<Tokens> {
        self.deprecated
            .as_ref()
            .map(|note| quote!(#[deprecated(note = #note)]))
    }

    fn allow_deprecated(&self) -> Option<Tokens> {
        self.deprecated
            .as_ref()
            .map(|_| quote!(#[allow(deprecated)]))
    }
}

#[derive(Clone, Copy)]
enum Borrowed {
    Text,
    Bytes,
}

impl Borrowed {
    fn of(ty: &Type) -> Option<Self> {
        match ty {
            Type::Paren(ty) => return Self::of(&ty.elem),
            Type::Group(ty) => return Self::of(&ty.elem),
            _ => {}
        }
        let Type::Path(path) = ty else { return None };
        if path.qself.is_some()
            || path
                .path
                .segments
                .iter()
                .any(|segment| !matches!(segment.arguments, PathArguments::None))
        {
            return None;
        }
        let path_name = path
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>()
            .join("::");
        match path_name.as_str() {
            "String" | "std::string::String" => Some(Self::Text),
            "Bytes" | "prebind::Bytes" => Some(Self::Bytes),
            _ => None,
        }
    }

    fn wire(self) -> Tokens {
        match self {
            Self::Text => quote!(&'__prebind_borrow str),
            Self::Bytes => quote!(::prebind::BytesRef<'__prebind_borrow>),
        }
    }

    fn param(self) -> Tokens {
        match self {
            Self::Text => quote!(&str),
            Self::Bytes => quote!(&[u8]),
        }
    }

    fn value(self, name: &Ident) -> Tokens {
        match self {
            Self::Text => quote!(#name),
            Self::Bytes => quote!(::prebind::BytesRef(#name)),
        }
    }
}

impl Operation<'_> {
    fn wire_order(&self) -> Vec<syn::Index> {
        let mut indices: Vec<_> = (0..self.params.len()).collect();
        indices.sort_unstable_by_key(|&index| self.params[index].1.as_str());
        indices.into_iter().map(syn::Index::from).collect()
    }

    fn wire_tuple(&self, order: &[syn::Index], args: &Ident) -> (Tokens, Tokens, Tokens) {
        let types = order
            .iter()
            .map(|index| self.params[index.index as usize].2);
        if order.len() <= 16 {
            (Tokens::new(), Tokens::new(), quote!((#(#types,)*)))
        } else {
            (
                quote! {
                    #[derive(::prebind::serde::Serialize, ::prebind::serde::Deserialize)]
                    #[serde(crate = "::prebind::serde")]
                    struct #args(#(#types),*);
                },
                quote!(#args),
                quote!(#args),
            )
        }
    }

    fn borrowed_wire(
        &self,
        order: &[syn::Index],
        args: &Ident,
        borrow: &[Option<Borrowed>],
    ) -> (Tokens, Tokens) {
        if order.len() <= 16 {
            return (Tokens::new(), Tokens::new());
        }
        if borrow.iter().all(Option::is_none) {
            let (decl, ctor, _) = self.wire_tuple(order, args);
            return (decl, ctor);
        }
        let types = order.iter().map(|index| {
            let i = index.index as usize;
            let ty = self.params[i].2;
            borrow[i].map_or_else(|| quote!(#ty), Borrowed::wire)
        });
        (
            quote! {
                #[derive(::prebind::serde::Serialize)]
                #[serde(crate = "::prebind::serde")]
                struct #args<'__prebind_borrow>(#(#types),*);
            },
            quote!(#args),
        )
    }

    fn borrowed_methods(
        &self,
        operations: &[Operation<'_>],
        index: usize,
        args_name: &Ident,
        output: &Ident,
        names: &Ident,
    ) -> Tokens {
        let borrow: Vec<_> = self
            .params
            .iter()
            .map(|(_, _, ty)| Borrowed::of(ty))
            .collect();
        let reply = self.reply;
        let mut methods = Tokens::new();
        for (suffix, into) in [("ref", None), ("into", Borrowed::of(reply))] {
            if (suffix == "ref" && borrow.iter().all(Option::is_none))
                || (suffix == "into" && into.is_none())
            {
                continue;
            }
            let helper = format!("{}_{suffix}", self.name);
            if operations.iter().any(|operation| operation.name == helper) {
                continue;
            }
            let helper = format_ident!("{helper}");
            let method = &self.name;
            let params = self
                .params
                .iter()
                .zip(&borrow)
                .map(|((name, _, ty), buffer)| {
                    let ty = buffer.map_or_else(|| quote!(#ty), Borrowed::param);
                    quote!(#name: #ty,)
                });
            let order = self.wire_order();
            let (wire_decl, wire_ctor) = self.borrowed_wire(&order, args_name, &borrow);
            let values = order.iter().map(|index| {
                let i = index.index as usize;
                let name = self.params[i].0;
                borrow[i].map_or_else(|| quote!(#name), |buffer| buffer.value(name))
            });
            let wire = quote!(#wire_ctor(#(#values,)*));
            let encode = self
                .params
                .iter()
                .zip(&borrow)
                .map(|((name, key, _), buffer)| {
                    let value = match buffer {
                        Some(buffer) => {
                            let value = buffer.value(name);
                            quote!(::prebind::serde_json::to_value(#value)?)
                        }
                        None => quote!(::prebind::to_wire(#name)?),
                    };
                    quote!(#names.insert(#key.into(), #value);)
                });
            let mutability = (!self.params.is_empty()).then(|| quote!(mut));
            let (output_parameter, returns, binary, json) = match into {
                Some(Borrowed::Text) => (
                    quote!(#output: &mut ::std::string::String),
                    quote!(()),
                    quote!(self.0.call_string_into(self.1[#index], #wire, #output)),
                    quote! {
                        let value: ::std::string::String = ::prebind::serde_json::from_value(value)?;
                        #output.clear();
                        #output.push_str(&value);
                        ::core::result::Result::Ok(())
                    },
                ),
                Some(Borrowed::Bytes) => (
                    quote!(#output: &mut ::prebind::Bytes),
                    quote!(()),
                    quote!(self.0.call_bytes_into(self.1[#index], #wire, #output)),
                    quote! {
                        let value: ::prebind::Bytes = ::prebind::serde_json::from_value(value)?;
                        #output.0.clear();
                        #output.0.extend_from_slice(&value);
                        ::core::result::Result::Ok(())
                    },
                ),
                None => (
                    Tokens::new(),
                    quote!(#reply),
                    quote!(self.0.call_typed(self.1[#index], #wire)),
                    quote! {
                        ::prebind::serde_json::from_value(value)
                            .map_err(|error| ::std::io::Error::new(::std::io::ErrorKind::InvalidData, error))
                    },
                ),
            };
            let deprecated = self.deprecated_attr();
            methods.extend(quote! {
                #deprecated
                pub fn #helper(&mut self, #(#params)* #output_parameter) -> ::prebind::Result<#returns> {
                    if self.0.supports_binary() {
                        #wire_decl
                        return #binary;
                    }
                    let #mutability #names = ::prebind::serde_json::Map::new();
                    #(#encode)*
                    let value = self.0.call(#method, ::prebind::Value::Object(#names))?;
                    #json
                }
            });
        }
        methods
    }
}

fn operations(item: &ItemTrait) -> syn::Result<Vec<Operation<'_>>> {
    if !matches!(item.vis, Visibility::Public(_))
        || item.unsafety.is_some()
        || item.auto_token.is_some()
        || !item.generics.params.is_empty()
        || item.generics.where_clause.is_some()
        || !item.supertraits.is_empty()
    {
        return Err(Error::new_spanned(
            &item.ident,
            "expected a public non-generic library trait without supertraits",
        ));
    }
    item.items
        .iter()
        .map(|item| {
            let TraitItem::Fn(method) = item else {
                return Err(Error::new_spanned(item, "only methods are supported"));
            };
            check_attrs(&method.attrs)?;
            let sig = &method.sig;
            if sig.asyncness.is_some()
                || sig.constness.is_some()
                || sig.unsafety.is_some()
                || sig.abi.is_some()
                || sig.variadic.is_some()
                || !sig.generics.params.is_empty()
                || sig.generics.where_clause.is_some()
                || !matches!(sig.receiver(), Some(receiver) if receiver.reference.is_some()
                && receiver.mutability.is_some() && receiver.colon_token.is_none())
            {
                return Err(Error::new_spanned(
                    sig,
                    "expected a synchronous non-generic &mut self method",
                ));
            }
            let name = sig.ident.unraw().to_string();
            if ["resolve", "contract", "runtime_mut"].contains(&name.as_str()) {
                return Err(Error::new_spanned(
                    &sig.ident,
                    "method conflicts with generated client API",
                ));
            }
            let params = sig
                .inputs
                .iter()
                .skip(1)
                .map(|arg| {
                    let FnArg::Typed(arg) = arg else {
                        return Err(Error::new_spanned(arg, "expected a named owned parameter"));
                    };
                    check_attrs(&arg.attrs)?;
                    let Pat::Ident(pat) = arg.pat.as_ref() else {
                        return Err(Error::new_spanned(
                            &arg.pat,
                            "expected a named owned parameter",
                        ));
                    };
                    if pat.by_ref.is_some() || pat.subpat.is_some() || pat.mutability.is_some() {
                        return Err(Error::new_spanned(pat, "expected a plain parameter name"));
                    }
                    Ok((&pat.ident, pat.ident.unraw().to_string(), owned(&arg.ty)?))
                })
                .collect::<syn::Result<_>>()?;
            Ok(Operation {
                ident: &sig.ident,
                name,
                params,
                reply: result_type(&sig.output)?,
                deprecated: deprecation::note(&method.attrs)?,
            })
        })
        .collect()
}

fn generate(item: ItemTrait, name: LitStr, version: LitInt) -> syn::Result<Tokens> {
    if version.base10_parse::<u32>()? == 0 {
        return Err(Error::new_spanned(
            version,
            "version must be a positive u32",
        ));
    }
    let value = name.value();
    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(Error::new_spanned(name, "invalid wire library name"));
    }
    let operations = operations(&item)?;
    let trait_name = &item.ident;
    let client = format_ident!("{trait_name}Client");
    let service = format_ident!("{trait_name}Service");
    let direct = format_ident!("{trait_name}Direct");
    let provider = private_ident(&item, "__LinkProviderImpl");
    let large_tuple = private_ident(&item, "__LinkWireArgs");
    let method_names = operations.iter().map(|operation| &operation.name);
    let method_count = operations.len();
    let table = operations.iter().map(|operation| {
        let name = &operation.name;
        let reply = operation.reply;
        let fields = operation.params.iter().map(|(_, name, ty)| quote!(
            ::prebind::Field { name: #name.into(), ty: <#ty as ::prebind::LinkType>::schema() }
        ));
        quote!(::prebind::Method {
            name: #name.into(), params: vec![#(#fields),*], output: <#reply as ::prebind::LinkType>::schema(),
        })
    });
    let argument_map = Ident::new("__prebind_args", Span::mixed_site());
    let client_methods = operations.iter().enumerate().map(|(index, operation)| {
        let deprecated = operation.deprecated_attr();
        let ident = operation.ident;
        let name = &operation.name;
        let reply = operation.reply;
        let args = operation.params.iter().map(|(ident, _, ty)| quote!(#ident: #ty));
        let mutability = (!operation.params.is_empty()).then(|| quote!(mut));
        let encode = operation.params.iter().map(|(ident, name, _)| quote!(
            #argument_map.insert(#name.into(), ::prebind::to_wire(#ident)?);
        ));
        let order = operation.wire_order();
        let (wire_decl, wire_ctor, _) = operation.wire_tuple(&order, &large_tuple);
        let values = order.iter().map(|index| operation.params[index.index as usize].0);
        quote!(
            #deprecated
            pub fn #ident(&mut self, #(#args),*) -> ::prebind::Result<#reply> {
                if self.0.supports_binary() {
                    #wire_decl
                    return self.0.call_typed(self.1[#index], #wire_ctor(#(#values,)*));
                }
                let #mutability #argument_map = ::prebind::serde_json::Map::new();
                #(#encode)*
                let value = self.0.call(#name, ::prebind::Value::Object(#argument_map))?;
                ::prebind::serde_json::from_value(value)
                    .map_err(|error| ::std::io::Error::new(::std::io::ErrorKind::InvalidData, error))
            }
        )
    });
    let batch_methods = |direct: bool| {
        operations.iter().enumerate().filter_map(|(index, operation)| {
            let many_name = format!("{}_many", operation.name);
            if operations.iter().any(|other| other.name == many_name) {
                return None;
            }
            let ident = operation.ident;
            let many = format_ident!("{many_name}");
            let deprecated = operation.deprecated_attr();
            let allow = operation.allow_deprecated();
            let reply = operation.reply;
            let types = operation.params.iter().map(|(_, _, ty)| ty);
            let names: Vec<_> = operation.params.iter().map(|(ident, _, _)| ident).collect();
            let calls = Ident::new("__prebind_calls", Span::mixed_site());
            let map_call = quote! { #calls.into_iter().map(|(#(#names,)*)| self.#ident(#(#names),*)).collect() };
            let body = if direct {
                quote!(#map_call)
            } else {
                let order = operation.wire_order();
                let (wire_decl, wire_ctor, _) = operation.wire_tuple(&order, &large_tuple);
                let wire_calls = if order.len() <= 16 && order.iter().enumerate().all(|(i, index)| i == index.index as usize) {
                    quote!(#calls)
                } else {
                    let values = order.iter().map(|index| &names[index.index as usize]);
                    quote!(#calls.into_iter().map(|(#(#names,)*)| #wire_ctor(#(#values,)*)).collect())
                };
                quote! {
                    if self.0.supports_binary() {
                        #wire_decl
                        return self.0.call_many(self.1[#index], #wire_calls);
                    }
                    #map_call
                }
            };
            Some(quote! {
                #deprecated
                #allow
                /// Call in order, stopping at the first error without rolling back earlier calls.
                pub fn #many(&mut self, #calls: ::std::vec::Vec<(#(#types,)*)>) -> ::prebind::Result<::std::vec::Vec<#reply>> {
                    ::prebind::binary::check_batch(#calls.len())?;
                    #body
                }
            })
        }).collect::<Vec<_>>()
    };
    let client_batches = batch_methods(false);
    let output_buffer = private_ident(&item, "__prebind_output");
    let client_borrows = operations.iter().enumerate().map(|(index, operation)| {
        operation.borrowed_methods(
            &operations,
            index,
            &large_tuple,
            &output_buffer,
            &argument_map,
        )
    });
    let direct_batches = batch_methods(true);
    let direct_methods = operations.iter().map(|operation| {
        let deprecated = operation.deprecated_attr();
        let allow = operation.allow_deprecated();
        let ident = operation.ident;
        let reply = operation.reply;
        let args = operation
            .params
            .iter()
            .map(|(ident, _, ty)| quote!(#ident: #ty));
        let values = operation.params.iter().map(|(ident, _, _)| ident);
        quote!(
            #deprecated
            #allow
            #[inline]
            pub fn #ident(&mut self, #(#args),*) -> ::prebind::Result<#reply> {
                #trait_name::#ident(&mut self.0, #(#values),*)
            }
        )
    });
    let dispatch = operations.iter().map(|operation| {
        let ident = operation.ident;
        let name = &operation.name;
        let decode = operation.params.iter().map(|(_, name, ty)| {
            quote!(
                ::prebind::serde_json::from_value::<#ty>(
                    #argument_map.remove(#name).ok_or(::std::io::ErrorKind::InvalidInput)?
                )?
            )
        });
        quote!(
            #name => ::prebind::to_wire(#trait_name::#ident(&mut self.0, #(#decode),*)?)
        )
    });
    let typed_dispatch = operations.iter().map(|operation| {
        let ident = operation.ident;
        let name = &operation.name;
        let order = operation.wire_order();
        let (wire_decl, wire_ctor, wire_ty) = operation.wire_tuple(&order, &large_tuple);
        // Pattern bindings are generated by position, not by caller names.
        let bindings: Vec<_> = (0..order.len())
            .map(|i| format_ident!("__prebind_arg_{i}", span = Span::mixed_site()))
            .collect();
        let wire = order.iter().map(|index| &bindings[index.index as usize]);
        let pattern = quote!(#wire_ctor(#(#wire,)*));
        let invoke = quote!(#trait_name::#ident(&mut self.0, #(#bindings),*));
        quote! {
            #name => {
                #wire_decl
                if request.is_batch() {
                    let calls = request.decode::<::std::vec::Vec<#wire_ty>>()?;
                    ::prebind::binary::finish_many_into(response, calls.into_iter().map(|#pattern| #invoke))
                } else {
                    let #pattern = request.decode::<#wire_ty>()?;
                    ::prebind::binary::finish_into(response, #invoke)
                }
            }
        }
    });
    let needs_mut = operations
        .iter()
        .any(|operation| !operation.params.is_empty());
    let mutability = needs_mut.then(|| quote!(mut));
    let allow_deprecated = operations
        .iter()
        .any(|operation| operation.deprecated.is_some())
        .then(|| quote!(#[allow(deprecated)]));
    Ok(quote!(
        #item

        pub struct #client(::prebind::Runtime, [u32; #method_count]);

        impl #client {
            pub fn contract() -> ::prebind::Contract {
                ::prebind::Contract { name: #name.into(), version: #version, methods: vec![#(#table),*] }
            }
            pub fn resolve(runtime: ::prebind::Runtime) -> ::prebind::Result<Self> {
                let ids = runtime.bind(Self::contract(), [#(#method_names),*])?;
                Ok(Self(runtime, ids))
            }
            pub fn runtime_mut(&mut self) -> &mut ::prebind::Runtime { &mut self.0 }
            #(#client_methods)*
            #(#client_batches)*
            #(#client_borrows)*
        }

        impl ::prebind::Client for #client {
            fn contract() -> ::prebind::Contract { Self::contract() }
            fn resolve(runtime: ::prebind::Runtime) -> ::prebind::Result<Self> { Self::resolve(runtime) }
        }

        pub struct #direct<#provider: #trait_name>(pub #provider);

        impl<#provider: #trait_name> #direct<#provider> {
            #(#direct_methods)*
            #(#direct_batches)*
        }

        pub struct #service<#provider: #trait_name>(pub #provider);

        impl<#provider: #trait_name> ::prebind::Service for #service<#provider> {
            fn contract(&self) -> ::prebind::Contract { #client::contract() }
            fn supports_binary(&self) -> bool { true }
            fn dispatch_typed(
                &mut self,
                method: &str,
                request: ::prebind::binary::BinaryRequest<'_>
            ) -> ::prebind::Result<::std::vec::Vec<u8>> {
                let mut response = ::std::vec::Vec::new();
                <Self as ::prebind::Service>::dispatch_typed_into(self, method, request, &mut response)?;
                ::core::result::Result::Ok(response)
            }
            #allow_deprecated
            fn dispatch_typed_into(
                &mut self,
                method: &str,
                request: ::prebind::binary::BinaryRequest<'_>,
                response: &mut ::std::vec::Vec<u8>
            ) -> ::prebind::Result<()> {
                match method {
                    #(#typed_dispatch,)*
                    _ => Err(::std::io::ErrorKind::InvalidInput.into()),
                }
            }
            #allow_deprecated
            fn dispatch(&mut self, method: &str, args: ::prebind::Value) -> ::prebind::Result<::prebind::Value> {
                let ::prebind::Value::Object(#mutability #argument_map) = args else {
                    return Err(::std::io::ErrorKind::InvalidInput.into());
                };
                match method {
                    #(#dispatch,)*
                    _ => Err(::std::io::ErrorKind::InvalidInput.into()),
                }
            }
        }
    ))
}

fn private_ident(item: &ItemTrait, prefix: &str) -> Ident {
    fn contains(tokens: Tokens, name: &str) -> bool {
        tokens.into_iter().any(|token| match token {
            TokenTree::Ident(ident) => ident.unraw() == name,
            TokenTree::Group(group) => contains(group.stream(), name),
            _ => false,
        })
    }
    let tokens = item.to_token_stream();
    let mut name = prefix.to_owned();
    while contains(tokens.clone(), &name) {
        name.push('_');
    }
    Ident::new(&name, Span::mixed_site())
}

/// Generate a typed client, a direct wrapper, and service dispatch from one public trait.
#[proc_macro_attribute]
pub fn library(attr: TokenStream, input: TokenStream) -> TokenStream {
    let mut name = None;
    let mut version = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("name") && name.is_none() {
            name = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("version") && version.is_none() {
            version = Some(meta.value()?.parse()?);
        } else {
            return Err(meta.error("expected one name and one version"));
        }
        Ok(())
    });
    parse_macro_input!(attr with parser);
    let item = parse_macro_input!(input as ItemTrait);
    output(match (name, version) {
        (Some(name), Some(version)) => generate(item, name, version),
        _ => Err(Error::new_spanned(&item.ident, "expected name and version")),
    })
}

/// Generate a Prebind interface and provider from explicitly exported free functions.
#[proc_macro_attribute]
pub fn exports(attr: TokenStream, input: TokenStream) -> TokenStream {
    let module = parse_macro_input!(input as syn::ItemMod);
    let attr: Tokens = attr.into();
    let options = syn::parse_quote!(exports(#attr));
    output(exports::lower(&options, module).map(|exports| {
        let exports::Exports {
            mut module,
            interface,
            methods,
        } = exports;
        let api = &interface.ident;
        let provider = format_ident!("{api}Provider");
        let parallel: Vec<_> = methods
            .iter()
            .filter(|method| method.parallel)
            .map(|method| method.signature.ident.to_string())
            .collect();
        let methods = methods.iter().map(|method| {
            let exports::Method {
                signature,
                function,
                arguments,
                specialization,
                transport,
                ..
            } = method;
            let specialization = specialization.as_ref().map(|ty| quote!(::<#ty>));
            let call = quote!(self::#function #specialization (#(#arguments),*));
            let body = if *transport {
                call
            } else {
                quote!(::core::result::Result::Ok(#call))
            };
            let allow = method.deprecated.then(|| quote!(#[allow(deprecated)]));
            quote!(#allow #signature { #body })
        });
        module.attrs.push(syn::parse_quote!(#[forbid(unsafe_code)]));
        let (_, items) = module.content.as_mut().expect("validated inline module");
        items.extend([
            syn::Item::Trait(interface.clone()),
            syn::parse_quote!(pub struct #provider;),
            syn::parse_quote!(pub const PREBIND_PARALLEL_METHODS: &[&str] = &[#(#parallel),*];),
            syn::parse_quote!(impl #api for #provider { #(#methods)* }),
        ]);
        quote!(#module)
    }))
}
