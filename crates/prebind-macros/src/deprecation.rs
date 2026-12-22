use syn::{Attribute, Error, Expr, Lit, LitStr, Meta};

pub(super) fn valid_note(note: &str) -> bool {
    !note.trim().is_empty() && note.len() <= 512 && !note.chars().any(char::is_control)
}

pub(super) fn note(attrs: &[Attribute]) -> syn::Result<Option<LitStr>> {
    let mut result = None;
    for attribute in attrs
        .iter()
        .filter(|attr| attr.path().is_ident("deprecated"))
    {
        let error = || {
            Error::new_spanned(attribute, "expected one #[deprecated(note = \"...\")] with a nonempty single-line note of at most 512 bytes")
        };
        let Meta::NameValue(value) = attribute.parse_args::<Meta>().map_err(|_| error())? else {
            return Err(error());
        };
        let Expr::Lit(literal) = value.value else {
            return Err(error());
        };
        let Lit::Str(note) = literal.lit else {
            return Err(error());
        };
        if !value.path.is_ident("note") || result.is_some() || !valid_note(&note.value()) {
            return Err(error());
        }
        result = Some(note);
    }
    Ok(result)
}
