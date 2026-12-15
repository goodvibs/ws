//! `#[derive(WsArgs)]` for `ws` command argument structs.
//!
//! One struct definition per command declares its CLI name, Nushell name,
//! positionals, and flags. The derive generates, from that single field
//! list: the `COMMANDS` inventory row ([`CommandSpec`](`crate::command_spec`)
//! fragment), Nushell signature metadata, `from_parsed` (CLI) and
//! `from_values` (Nushell) parsers, and — when `handler =` is given — the
//! `HandleArgs` impl delegating to the named core handler. Generated code
//! uses `crate::` paths and is intended for use inside `ws-core` only.
//!
//! ```ignore
//! #[derive(WsArgs)]
//! #[ws_command(cli = "list", nu = "ws-core-list", description = "List workspaces")]
//! pub struct ListArgs {
//!     #[arg(long, short = 'g', help = "Filter by configured group name")]
//!     pub group: Option<String>,
//! }
//! ```

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{parse_macro_input, DeriveInput, Ident, LitBool, LitChar, LitStr, Type};

#[proc_macro_derive(WsArgs, attributes(ws_command, arg))]
pub fn derive_ws_args(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

struct CmdAttr {
    cli: Option<String>,
    nu: Option<String>,
    description: String,
    text: bool,
    shell_owned: bool,
    note: Option<String>,
    arg_usage: Option<String>,
    nu_return: Option<String>,
    handler: Option<syn::Path>,
}

struct FieldAttr {
    positional: bool,
    long: bool,
    short: Option<char>,
    value_name: Option<String>,
    help: String,
    completion: Option<String>,
    shape: Option<String>,
    missing: Option<String>,
    group: Option<String>,
    nu: bool,
}

impl Default for FieldAttr {
    fn default() -> Self {
        FieldAttr {
            positional: false,
            long: false,
            short: None,
            value_name: None,
            help: String::new(),
            completion: None,
            shape: None,
            missing: None,
            group: None,
            nu: true,
        }
    }
}

fn lit_str(meta: &syn::meta::ParseNestedMeta) -> syn::Result<String> {
    Ok(meta.value()?.parse::<LitStr>()?.value())
}

fn parse_cmd_attr(input: &DeriveInput) -> syn::Result<CmdAttr> {
    let mut a = CmdAttr {
        cli: None,
        nu: None,
        description: String::new(),
        text: false,
        shell_owned: false,
        note: None,
        arg_usage: None,
        nu_return: None,
        handler: None,
    };
    for attr in &input.attrs {
        if !attr.path().is_ident("ws_command") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            match meta.path.get_ident().map(|i| i.to_string()).as_deref() {
                Some("cli") => a.cli = Some(lit_str(&meta)?),
                Some("nu") => a.nu = Some(lit_str(&meta)?),
                Some("description") => a.description = lit_str(&meta)?,
                Some("note") => a.note = Some(lit_str(&meta)?),
                Some("shell_owned") => a.shell_owned = true,
                Some("arg_usage") => a.arg_usage = Some(lit_str(&meta)?),
                Some("nu_return") => a.nu_return = Some(lit_str(&meta)?),
                Some("output") => {
                    let v: Ident = meta.value()?.parse()?;
                    match v.to_string().as_str() {
                        "Text" => a.text = true,
                        "Any" => a.text = false,
                        other => {
                            return Err(meta.error(format!(
                                "unknown output kind `{other}` (expected Text or Any)"
                            )))
                        }
                    }
                }
                Some("handler") => {
                    a.handler = Some(meta.value()?.parse::<syn::Path>()?);
                }
                _ => return Err(meta.error("unknown ws_command key")),
            }
            Ok(())
        })?;
    }
    Ok(a)
}

fn parse_field_attr(field: &syn::Field) -> syn::Result<FieldAttr> {
    let mut a = FieldAttr::default();
    for attr in &field.attrs {
        if !attr.path().is_ident("arg") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            match meta.path.get_ident().map(|i| i.to_string()).as_deref() {
                Some("positional") => a.positional = true,
                Some("long") => a.long = true,
                Some("short") => {
                    a.short = Some(meta.value()?.parse::<LitChar>()?.value());
                }
                Some("value_name") => a.value_name = Some(lit_str(&meta)?),
                Some("help") => a.help = lit_str(&meta)?,
                Some("completion") => a.completion = Some(lit_str(&meta)?),
                Some("shape") => a.shape = Some(lit_str(&meta)?),
                Some("missing") => a.missing = Some(lit_str(&meta)?),
                Some("group") => a.group = Some(lit_str(&meta)?),
                Some("nu") => a.nu = meta.value()?.parse::<LitBool>()?.value(),
                _ => return Err(meta.error("unknown arg key")),
            }
            Ok(())
        })?;
    }
    Ok(a)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum FKind {
    Switch,
    Optional,
    Required,
}

fn classify(ty: &Type) -> FKind {
    let Type::Path(p) = ty else {
        return FKind::Required;
    };
    let segs: Vec<String> = p
        .path
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect();
    if segs == ["bool"] {
        FKind::Switch
    } else if segs.last().is_some_and(|s| s == "Option") {
        FKind::Optional
    } else {
        FKind::Required
    }
}

struct FInfo {
    name: Ident,
    name_str: String,
    kind: FKind,
    attr: FieldAttr,
    long: String,
    label: String,
}

fn opt_str(o: &Option<String>) -> TokenStream2 {
    match o {
        Some(s) => quote!(Some(#s)),
        None => quote!(None),
    }
}

fn opt_char(o: &Option<char>) -> TokenStream2 {
    match o {
        Some(c) => {
            let lit = LitChar::new(*c, proc_macro2::Span::call_site());
            quote!(Some(#lit))
        }
        None => quote!(None),
    }
}

fn shape_ident(shape: &Option<String>) -> Ident {
    match shape.as_deref() {
        Some("path") => Ident::new("Path", proc_macro2::Span::call_site()),
        _ => Ident::new("Str", proc_macro2::Span::call_site()),
    }
}

fn expand(input: &DeriveInput) -> syn::Result<TokenStream2> {
    let cmd = parse_cmd_attr(input)?;
    let struct_name = &input.ident;
    let syn::Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            struct_name,
            "WsArgs can only be derived for structs",
        ));
    };
    let syn::Fields::Named(named) = &data.fields else {
        return Err(syn::Error::new_spanned(
            struct_name,
            "WsArgs requires named fields",
        ));
    };

    let mut fields: Vec<FInfo> = Vec::new();
    for f in &named.named {
        let name = f.ident.clone().expect("named field");
        let name_str = name.to_string();
        let attr = parse_field_attr(f)?;
        let label = attr
            .value_name
            .clone()
            .unwrap_or_else(|| name_str.to_uppercase());
        fields.push(FInfo {
            long: name_str.replace('_', "-"),
            label,
            name,
            name_str,
            kind: classify(&f.ty),
            attr,
        });
    }
    let positionals: Vec<&FInfo> = fields.iter().filter(|f| f.attr.positional).collect();
    let flags: Vec<&FInfo> = fields.iter().filter(|f| !f.attr.positional).collect();
    // An unrecognized shape previously fell through to `Str` silently;
    // refuse it so a typo cannot quietly drop path completion.
    for f in &fields {
        if let Some(shape) = &f.attr.shape {
            if shape != "path" && shape != "str" {
                return Err(syn::Error::new_spanned(
                    &f.name,
                    format!("unknown shape `{shape}` (expected `path` or `str`)"),
                ));
            }
        }
    }

    let cli_str = cmd.cli.clone().unwrap_or_default();
    let nu_str = cmd.nu.clone().unwrap_or_default();
    // Inventory name: the CLI name, or (Nu-only commands) the Nu name
    // minus its `ws-core-` prefix — e.g. `ws-core-complete` -> `complete`.
    let spec_name = cmd.cli.clone().or_else(|| {
        cmd.nu
            .as_ref()
            .map(|n| n.strip_prefix("ws-core-").unwrap_or(n).to_string())
    });
    let spec_name = spec_name.unwrap_or_default();
    // Command-tree path segments: the CLI name split on spaces, or the
    // derived single-segment name for Nu-only commands.
    let path_segs: Vec<String> = if cmd.cli.is_some() {
        cli_str.split(' ').map(str::to_string).collect()
    } else {
        vec![spec_name.clone()]
    };
    let path_const = quote!(pub const PATH: &[&str] = &[#(#path_segs),*];);
    let is_cli = cmd.cli.is_some();
    let is_json = is_cli && !cmd.text;
    let out_ident = if cmd.text { "Text" } else { "Any" };
    let out_ident = Ident::new(out_ident, proc_macro2::Span::call_site());
    let nu_return = cmd.nu_return.clone().unwrap_or_else(|| {
        if cmd.text {
            "string".to_string()
        } else {
            "record".to_string()
        }
    });

    // ---- SPEC inventory row ----
    let arg_usage = cmd.arg_usage.clone().unwrap_or_else(|| {
        positionals
            .iter()
            .map(|p| {
                if p.kind == FKind::Required {
                    p.label.clone()
                } else {
                    format!("[{}]", p.label)
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    });
    let spec_pos: Vec<TokenStream2> = positionals
        .iter()
        .map(|p| {
            let (n, d) = (&p.name_str, &p.attr.help);
            let req = p.kind == FKind::Required;
            quote!(crate::command_spec::PositionalSpec { name: #n, required: #req, description: #d })
        })
        .collect();
    let spec_flags: Vec<TokenStream2> = flags
        .iter()
        .map(|f| {
            let (long, vname, help) = (&f.long, &f.label, &f.attr.help);
            let short = opt_char(&f.attr.short);
            let takes = f.kind != FKind::Switch;
            let nu = f.attr.nu;
            let group = opt_str(&f.attr.group);
            quote!(crate::command_spec::FlagSpec { long: #long, short: #short, takes_value: #takes, value_name: #vname, description: #help, group: #group, nu: #nu })
        })
        .collect();
    let desc = &cmd.description;
    let note_ts = opt_str(&cmd.note);
    let shell_owned = cmd.shell_owned;
    let spec_const = quote! {
        pub const SPEC: crate::command_spec::CommandSpec = crate::command_spec::CommandSpec {
            name: #spec_name,
        nu_name: #nu_str,
        description: #desc,
        arg_usage: #arg_usage,
        note: #note_ts,
        shell_owned: #shell_owned,
        output: crate::command_spec::OutputKind::#out_ident,
        cli: #is_cli,
        json: #is_json,
        positionals: &[#(#spec_pos),*],
        flags: &[#(#spec_flags),*],
    };
    };

    // ---- SIGMETA ----
    let sig_pos: Vec<TokenStream2> = positionals
        .iter()
        .map(|p| {
            let (n, d) = (&p.name_str, &p.attr.help);
            let req = p.kind == FKind::Required;
            let shape = shape_ident(&p.attr.shape);
            let completion = opt_str(&p.attr.completion);
            quote!(crate::command_spec::SigPositional { name: #n, required: #req, description: #d, shape: crate::command_spec::SigShape::#shape, completion: #completion })
        })
        .collect();
    let sig_flags: Vec<TokenStream2> = flags
        .iter()
        .filter(|f| f.attr.nu)
        .map(|f| {
            let (long, help) = (&f.long, &f.attr.help);
            let short = opt_char(&f.attr.short);
            let takes = f.kind != FKind::Switch;
            let shape = shape_ident(&f.attr.shape);
            let completion = opt_str(&f.attr.completion);
            quote!(crate::command_spec::SigFlag { long: #long, short: #short, takes_value: #takes, description: #help, shape: crate::command_spec::SigShape::#shape, completion: #completion })
        })
        .collect();
    let sig_const = quote! {
        pub const SIGMETA: crate::command_spec::SigMeta = crate::command_spec::SigMeta {
            name: #nu_str,
            cli_name: #cli_str,
            description: #desc,
            output: crate::command_spec::OutputKind::#out_ident,
            shell_owned: #shell_owned,
            nu_return: #nu_return,
            positionals: &[#(#sig_pos),*],
            flags: &[#(#sig_flags),*],
        };
    };

    // ---- from_source: the one parser both front doors share ----
    // Arity policy is expressed once as PosArity data; field extraction
    // goes through the core helpers. The CLI (Parsed) and Nushell
    // (CallValues) sources reach this identical code via ArgSource.
    let arity_ts = if positionals.is_empty() {
        quote!(crate::parse::check_arity(
            src.positional_count(),
            crate::parse::PosArity::Exact0,
        )?;)
    } else if positionals.len() == 1 {
        let only = positionals[0];
        if only.kind == FKind::Required {
            let label = &only.label;
            let missing = opt_str(&only.attr.missing);
            quote!(crate::parse::check_arity(
                src.positional_count(),
                crate::parse::PosArity::OneRequired { label: #label, missing: #missing },
            )?;)
        } else {
            let fname = &only.name_str;
            quote!(crate::parse::check_arity(
                src.positional_count(),
                crate::parse::PosArity::OneOptional { what: #fname },
            )?;)
        }
    } else {
        let n_pos = positionals.len();
        quote!(crate::parse::check_arity(
            src.positional_count(),
            crate::parse::PosArity::AtMost(#n_pos),
        )?;)
    };

    let mut inits: Vec<TokenStream2> = Vec::new();
    let mut pos_idx = 0usize;
    for f in &fields {
        let fname = &f.name;
        let long = &f.long;
        if f.attr.positional {
            let i = pos_idx;
            pos_idx += 1;
            if f.kind == FKind::Required {
                let label = &f.label;
                let missing = opt_str(&f.attr.missing);
                inits.push(quote!(#fname: crate::parse::req_positional(
                    src.positional_text(#i),
                    src.positional_count(),
                    #label,
                    #missing,
                )?));
            } else {
                inits.push(quote!(#fname: crate::parse::opt_value(src.positional_text(#i))?));
            }
        } else if f.kind == FKind::Switch {
            inits.push(quote!(#fname: src.flag_switch(#long)));
        } else if f.kind == FKind::Optional {
            inits.push(quote!(#fname: crate::parse::opt_value(src.flag_text(#long))?));
        } else {
            inits.push(quote!(#fname: crate::parse::req_flag(src.flag_text(#long), #long)?));
        }
    }

    let args_impl = quote! {
        impl crate::parse::WsArgs for #struct_name {
            fn from_source<S: crate::parse::ArgSource>(
                src: &S,
            ) -> crate::error::WsResult<Self> {
                #arity_ts
                Ok(Self { #(#inits),* })
            }
        }
    };

    let meta_impl = quote! {
        impl crate::parse::WsCommandMeta for #struct_name {
            const SIGMETA: crate::command_spec::SigMeta = #struct_name::SIGMETA;
        }
    };

    let handle_impl = match &cmd.handler {
        Some(handler) => quote! {
            impl crate::parse::HandleArgs for #struct_name {
                fn handle(&self, ctx: &crate::context::Context) -> crate::error::WsResult<crate::types::Outcome> {
                    #handler(ctx, self)
                }
            }
        },
        None => TokenStream2::new(),
    };

    let dispatch_fn = if cmd.handler.is_some() {
        quote! {
            pub fn dispatch(ctx: &crate::context::Context, p: &crate::parse::Parsed) -> crate::error::WsResult<crate::types::Outcome> {
                let args = <Self as crate::parse::WsArgs>::from_parsed(p)?;
                <Self as crate::parse::HandleArgs>::handle(&args, ctx)
            }
        }
    } else {
        TokenStream2::new()
    };

    Ok(quote! {
        impl #struct_name {
            #spec_const
            #path_const
            #sig_const
            #dispatch_fn
        }
        #args_impl
        #meta_impl
        #handle_impl
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(src: &str) -> DeriveInput {
        syn::parse_str(src).expect("test input parses")
    }

    fn ty(src: &str) -> Type {
        syn::parse_str(src).expect("type parses")
    }

    fn only_field(src: &str) -> syn::Field {
        let d = input(&format!("struct S {{ {src} }}"));
        let syn::Data::Struct(data) = d.data else {
            panic!("struct expected");
        };
        let syn::Fields::Named(named) = data.fields else {
            panic!("named fields expected");
        };
        named.named.into_iter().next().expect("one field")
    }

    #[test]
    fn classify_bool_as_switch() {
        assert_eq!(classify(&ty("bool")), FKind::Switch);
    }

    #[test]
    fn classify_option_as_optional() {
        assert_eq!(classify(&ty("Option<String>")), FKind::Optional);
        assert_eq!(classify(&ty("Option<Kind>")), FKind::Optional);
        assert_eq!(
            classify(&ty("std::option::Option<String>")),
            FKind::Optional
        );
    }

    #[test]
    fn classify_everything_else_as_required() {
        assert_eq!(classify(&ty("String")), FKind::Required);
        assert_eq!(classify(&ty("Kind")), FKind::Required);
        assert_eq!(classify(&ty("Vec<String>")), FKind::Required);
    }

    #[test]
    fn shape_defaults_to_str_and_path_is_path() {
        assert_eq!(shape_ident(&None).to_string(), "Str");
        assert_eq!(shape_ident(&Some("str".into())).to_string(), "Str");
        assert_eq!(shape_ident(&Some("path".into())).to_string(), "Path");
    }

    #[test]
    fn cmd_attr_parses_shell_owned() {
        let d =
            input("#[ws_command(cli = \"path\", description = \"d\", shell_owned)] struct X {}");
        assert!(parse_cmd_attr(&d).expect("parses").shell_owned);
    }

    #[test]
    fn field_attr_parses_group() {
        let f = only_field("#[arg(long, group = \"dest\")] pub dest: Option<String>");
        assert_eq!(
            parse_field_attr(&f).expect("parses").group.as_deref(),
            Some("dest")
        );
    }

    #[test]
    fn unknown_shape_is_a_derive_error() {
        let d = input(
            r#"#[ws_command(cli = "x", description = "d")]
               struct X { #[arg(positional, shape = "paths")] pub a: String }"#,
        );
        let e = expand(&d).expect_err("bogus shape must fail");
        assert!(e.to_string().contains("unknown shape `paths`"), "{e}");
    }

    #[test]
    fn known_shapes_expand() {
        for shape in ["path", "str"] {
            let d = input(&format!(
                r#"#[ws_command(cli = "x", description = "d")]
                   struct X {{ #[arg(positional, shape = "{shape}")] pub a: String }}"#
            ));
            assert!(expand(&d).is_ok(), "shape {shape}");
        }
    }

    #[test]
    fn output_kind_is_validated() {
        let text = parse_cmd_attr(&input(
            r#"#[ws_command(cli = "x", description = "d", output = Text)]
               struct X {}"#,
        ))
        .unwrap();
        assert!(text.text);
        let any = parse_cmd_attr(&input(
            r#"#[ws_command(cli = "x", description = "d", output = Any)]
               struct X {}"#,
        ))
        .unwrap();
        assert!(!any.text);
        let plain = parse_cmd_attr(&input(
            r#"#[ws_command(cli = "x", description = "d")] struct X {}"#,
        ))
        .unwrap();
        assert!(!plain.text);
        let e = parse_cmd_attr(&input(
            r#"#[ws_command(cli = "x", description = "d", output = Bogus)]
               struct X {}"#,
        ))
        .err()
        .expect("misspelled output kind must fail");
        assert!(e.to_string().contains("unknown output kind `Bogus`"), "{e}");
    }

    #[test]
    fn unknown_ws_command_key_is_an_error() {
        let e = parse_cmd_attr(&input(
            r#"#[ws_command(cli = "x", desciption = "d")] struct X {}"#,
        ))
        .err()
        .expect("misspelled key must fail");
        assert!(e.to_string().contains("unknown ws_command key"), "{e}");
    }

    #[test]
    fn field_attr_parses_all_keys() {
        let f = only_field(
            "#[arg(long, short = 'g', value_name = \"GRP\", help = \"the group\", \
             completion = \"groups\", missing = \"need it\", nu = false)] \
             pub group: Option<String>",
        );
        let a = parse_field_attr(&f).unwrap();
        assert!(a.long && !a.positional);
        assert_eq!(a.short, Some('g'));
        assert_eq!(a.value_name.as_deref(), Some("GRP"));
        assert_eq!(a.help, "the group");
        assert_eq!(a.completion.as_deref(), Some("groups"));
        assert_eq!(a.missing.as_deref(), Some("need it"));
        assert!(!a.nu);
    }

    #[test]
    fn unknown_arg_key_is_an_error() {
        let f = only_field("#[arg(longg)] pub group: Option<String>");
        let e = parse_field_attr(&f)
            .err()
            .expect("misspelled key must fail");
        assert!(e.to_string().contains("unknown arg key"), "{e}");
    }
}
