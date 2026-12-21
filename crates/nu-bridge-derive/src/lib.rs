//! `#[derive(NuArgs)]` for `nu-bridge` command argument structs.
//!
//! One struct definition per command declares its canonical name,
//! positionals, and flags. The derive generates, from that single field
//! list: the generic command-spec fragment (`BRIDGE_SPEC`), Nushell
//! signature metadata (`SIGMETA`), the command-tree `PATH` segments,
//! and the plugin-side `from_source` extraction (via
//! `nu_bridge::ArgSource` over the host parser's call values). The
//! standalone binary parses the same structs with clap instead
//! (structs co-derive `clap::Args` there); shared keys stay in
//! `#[arg(...)]`, Nu-only keys move to `#[nu_arg(...)]`. Handler
//! wiring is the host's business: it implements
//! `nu_bridge::HandleArgs` however it likes.
//!
//! Naming convention: `#[nu_command(name = "…")]` takes a canonical
//! slug where `-` separates path segments (`child-add`); the spaced
//! CLI name (`child add`) is derived from it. The full plugin command
//! name is formed at registration time as host prefix + slug; there
//! is no per-command name override.
//!
//! Presence principle: field-level `nu = false` marks a CLI-only flag;
//! the plugin surface is a subset of the CLI surface, so there is
//! deliberately no field-level `cli = false`.
//!
//! ```ignore
//! #[derive(NuArgs)]
//! #[nu_command(name = "list", description = "List workspaces")]
//! pub struct ListArgs {
//!     #[arg(long, short = 'g', help = "Filter by configured group name")]
//!     pub group: Option<String>,
//! }
//! ```

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{parse_macro_input, DeriveInput, Ident, LitBool, LitChar, LitStr, Type};

#[proc_macro_derive(NuArgs, attributes(nu_command, arg, nu_arg))]
pub fn derive_nu_args(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Path prefix for the runtime crate (`::nu_bridge`, or the local name
/// when the consumer renamed the dependency), resolved so generated
/// code works in any consuming crate.
fn bridge_path() -> TokenStream2 {
    match proc_macro_crate::crate_name("nu-bridge") {
        Ok(proc_macro_crate::FoundCrate::Itself) => quote!(::nu_bridge),
        Ok(proc_macro_crate::FoundCrate::Name(name)) => {
            let id = Ident::new(&name, proc_macro2::Span::call_site());
            quote!(#id)
        }
        Err(_) => quote!(::nu_bridge),
    }
}

/// Signature output kind, parsed from `output = Text|Any`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutKind {
    Text,
    Any,
}

struct CmdAttr {
    name: String,
    cli: bool,
    nu: bool,
    hidden: bool,
    description: String,
    output: OutKind,
    note: Option<String>,
    shell_owned: bool,
}

struct FieldAttr {
    positional: bool,
    long: bool,
    short: Option<char>,
    value_name: Option<String>,
    help: String,
    completion: Option<String>,
    shape: Option<String>,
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
        name: String::new(),
        cli: true,
        nu: true,
        hidden: false,
        description: String::new(),
        output: OutKind::Any,
        note: None,
        shell_owned: false,
    };
    for attr in &input.attrs {
        if !attr.path().is_ident("nu_command") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            match meta.path.get_ident().map(|i| i.to_string()).as_deref() {
                Some("name") => a.name = lit_str(&meta)?,
                Some("cli") => a.cli = meta.value()?.parse::<LitBool>()?.value(),
                Some("nu") => a.nu = meta.value()?.parse::<LitBool>()?.value(),
                Some("hidden") => a.hidden = meta.value()?.parse::<LitBool>()?.value(),
                Some("description") => a.description = lit_str(&meta)?,
                Some("note") => a.note = Some(lit_str(&meta)?),
                Some("shell_owned") => a.shell_owned = meta.value()?.parse::<LitBool>()?.value(),
                Some("output") => {
                    let v: Ident = meta.value()?.parse()?;
                    match v.to_string().as_str() {
                        "Text" => a.output = OutKind::Text,
                        "Any" => a.output = OutKind::Any,
                        other => {
                            return Err(meta.error(format!(
                                "unknown output kind `{other}` (expected Text or Any)"
                            )))
                        }
                    }
                }
                _ => return Err(meta.error("unknown nu_command key")),
            }
            Ok(())
        })?;
    }
    Ok(a)
}

fn parse_field_attr(field: &syn::Field) -> syn::Result<FieldAttr> {
    let mut a = FieldAttr::default();
    for attr in &field.attrs {
        // `#[arg(...)]` is the vocabulary shared with clap_derive
        // (long/short/help/value_name, plus `group` when the field
        // also declares clap group membership there);
        // `#[nu_arg(...)]` carries the Nu-only keys clap rejects.
        if attr.path().is_ident("arg") {
            attr.parse_nested_meta(|meta| {
                match meta.path.get_ident().map(|i| i.to_string()).as_deref() {
                    Some("long") => a.long = true,
                    Some("short") => {
                        a.short = Some(meta.value()?.parse::<LitChar>()?.value());
                    }
                    Some("value_name") => a.value_name = Some(lit_str(&meta)?),
                    Some("help") => a.help = lit_str(&meta)?,
                    Some("group") => a.group = Some(lit_str(&meta)?),
                    _ => return Err(meta.error("unknown arg key")),
                }
                Ok(())
            })?;
        } else if attr.path().is_ident("nu_arg") {
            attr.parse_nested_meta(|meta| {
                match meta.path.get_ident().map(|i| i.to_string()).as_deref() {
                    Some("positional") => a.positional = true,
                    Some("completion") => a.completion = Some(lit_str(&meta)?),
                    Some("shape") => a.shape = Some(lit_str(&meta)?),
                    Some("group") => a.group = Some(lit_str(&meta)?),
                    Some("nu") => a.nu = meta.value()?.parse::<LitBool>()?.value(),
                    _ => return Err(meta.error("unknown arg key")),
                }
                Ok(())
            })?;
        }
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
    if cmd.name.is_empty() {
        return Err(syn::Error::new_spanned(
            struct_name,
            "NuArgs requires #[nu_command(name = \"...\")]",
        ));
    }
    let syn::Data::Struct(data) = &input.data else {
        return Err(syn::Error::new_spanned(
            struct_name,
            "NuArgs can only be derived for structs",
        ));
    };
    let syn::Fields::Named(named) = &data.fields else {
        return Err(syn::Error::new_spanned(
            struct_name,
            "NuArgs requires named fields",
        ));
    };
    let bp = bridge_path();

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

    let canonical = &cmd.name;
    // Spaced CLI name, derived from the slug (empty for CLI-less commands).
    let cli_name_lit = if cmd.cli {
        canonical.replace('-', " ")
    } else {
        String::new()
    };
    let path_segs: Vec<String> = canonical.split('-').map(str::to_string).collect();
    let path_const = quote!(pub const PATH: &[&str] = &[#(#path_segs),*];);
    let is_cli = cmd.cli;
    let is_nu = cmd.nu;
    let is_hidden = cmd.hidden;
    let out_ident = Ident::new(
        match cmd.output {
            OutKind::Text => "Text",
            OutKind::Any => "Any",
        },
        proc_macro2::Span::call_site(),
    );

    // ---- BRIDGE_SPEC: the generic command-spec fragment ----
    let spec_pos: Vec<TokenStream2> = positionals
        .iter()
        .map(|p| {
            let (n, d) = (&p.name_str, &p.attr.help);
            let req = p.kind == FKind::Required;
            quote!(#bp::CmdPositional { name: #n, required: #req, description: #d })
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
            quote!(#bp::CmdFlag { long: #long, short: #short, takes_value: #takes, value_name: #vname, description: #help, group: #group, nu: #nu })
        })
        .collect();
    let desc = &cmd.description;
    let note_ts = opt_str(&cmd.note);
    let shell_owned = cmd.shell_owned;
    let spec_const = quote! {
        pub const BRIDGE_SPEC: #bp::CmdSpec = #bp::CmdSpec {
            name: #canonical,
            cli_name: #cli_name_lit,
            cli: #is_cli,
            nu: #is_nu,
            hidden: #is_hidden,
            description: #desc,
            output: #bp::OutputKind::#out_ident,
            note: #note_ts,
            shell_owned: #shell_owned,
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
            quote!(#bp::SigPositional { name: #n, required: #req, description: #d, shape: #bp::SigShape::#shape, completion: #completion })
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
            quote!(#bp::SigFlag { long: #long, short: #short, takes_value: #takes, description: #help, shape: #bp::SigShape::#shape, completion: #completion })
        })
        .collect();
    let sig_const = quote! {
        pub const SIGMETA: #bp::SigMeta = #bp::SigMeta {
            name: #canonical,
            cli_name: #cli_name_lit,
            description: #desc,
            output: #bp::OutputKind::#out_ident,
            positionals: &[#(#sig_pos),*],
            flags: &[#(#sig_flags),*],
        };
    };

    // ---- from_source: the plugin-side extraction ----
    // Arity policy is expressed once as PosArity data; field extraction
    // goes through the bridge helpers over the plugin's reduced call
    // values (ArgSource). The CLI binary does not use this parser:
    // clap parses the co-derived `Args` structs instead.
    let arity_ts = if positionals.is_empty() {
        quote!(#bp::check_arity(
            src.positional_count(),
            #bp::PosArity::Exact0,
        )?;)
    } else if positionals.len() == 1 {
        let only = positionals[0];
        if only.kind == FKind::Required {
            let label = &only.label;
            quote!(#bp::check_arity(
                src.positional_count(),
                #bp::PosArity::OneRequired { label: #label },
            )?;)
        } else {
            let fname = &only.name_str;
            quote!(#bp::check_arity(
                src.positional_count(),
                #bp::PosArity::OneOptional { what: #fname },
            )?;)
        }
    } else {
        let n_pos = positionals.len();
        quote!(#bp::check_arity(
            src.positional_count(),
            #bp::PosArity::AtMost(#n_pos),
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
                inits.push(quote!(#fname: #bp::req_positional(
                    src.positional_text(#i),
                    src.positional_count(),
                    #label,
                )?));
            } else {
                inits.push(quote!(#fname: #bp::opt_value(src.positional_text(#i))?));
            }
        } else if f.kind == FKind::Switch {
            inits.push(quote!(#fname: src.flag_switch(#long)));
        } else if f.kind == FKind::Optional {
            inits.push(quote!(#fname: #bp::opt_value(src.flag_text(#long))?));
        } else {
            inits.push(quote!(#fname: #bp::req_flag(src.flag_text(#long), #long)?));
        }
    }

    // Group validation: a `group` names a mutual-exclusion set. The
    // same declaration that renders `[--a | --b]` in usage generates
    // the parser check — one source of truth for both.
    let mut group_names: Vec<&str> = Vec::new();
    for f in &flags {
        if let Some(g) = &f.attr.group {
            if !group_names.contains(&g.as_str()) {
                group_names.push(g);
            }
        }
    }
    let group_checks: Vec<TokenStream2> = group_names
        .iter()
        .map(|g| {
            let mut pushes: Vec<TokenStream2> = Vec::new();
            for f in flags.iter().filter(|f| f.attr.group.as_deref() == Some(*g)) {
                let fname = &f.name;
                let long = &f.long;
                let present = match f.kind {
                    FKind::Switch => quote!(args.#fname),
                    FKind::Optional => quote!(args.#fname.is_some()),
                    FKind::Required => quote!(true),
                };
                pushes.push(quote!(if #present { present.push(#long); }));
            }
            quote!({
                let mut present: Vec<&str> = Vec::new();
                #(#pushes)*
                #bp::exclusive_group(&present)?;
            })
        })
        .collect();

    let args_impl = quote! {
        impl #bp::NuArgs for #struct_name {
            const SIGMETA: #bp::SigMeta = #struct_name::SIGMETA;

            fn from_source<S: #bp::ArgSource>(
                src: &S,
            ) -> Result<Self, #bp::Error> {
                #arity_ts
                let args = Self { #(#inits),* };
                #(#group_checks)*
                Ok(args)
            }
        }
    };

    Ok(quote! {
        impl #struct_name {
            #spec_const
            #path_const
            #sig_const
        }
        #args_impl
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
    fn cmd_attr_parses_name_and_presence() {
        let d = input(
            "#[nu_command(name = \"complete\", description = \"d\", cli = false)] struct X {}",
        );
        let a = parse_cmd_attr(&d).expect("parses");
        assert_eq!(a.name, "complete");
        assert!(!a.cli && a.nu);
        let d = input(
            "#[nu_command(name = \"cli_only\", description = \"d\", nu = false)] struct X {}",
        );
        let a = parse_cmd_attr(&d).expect("parses");
        assert_eq!(a.name, "cli_only");
        assert!(a.cli && !a.nu);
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
    fn cmd_attr_parses_note_and_shell_owned() {
        let d = input(
            "#[nu_command(name = \"rm\", description = \"d\", note = \"n\", shell_owned = true)] struct X {}",
        );
        let a = parse_cmd_attr(&d).expect("parses");
        assert_eq!(a.note.as_deref(), Some("n"));
        assert!(a.shell_owned);
    }

    #[test]
    fn unknown_shape_is_a_derive_error() {
        let d = input(
            r#"#[nu_command(name = "x", description = "d")]
               struct X { #[nu_arg(positional, shape = "paths")] pub a: String }"#,
        );
        let e = expand(&d).expect_err("bogus shape must fail");
        assert!(e.to_string().contains("unknown shape `paths`"), "{e}");
    }

    #[test]
    fn known_shapes_expand() {
        for shape in ["path", "str"] {
            let d = input(&format!(
                r#"#[nu_command(name = "x", description = "d")]
                   struct X {{ #[nu_arg(positional, shape = "{shape}")] pub a: String }}"#
            ));
            assert!(expand(&d).is_ok(), "shape {shape}");
        }
    }

    #[test]
    fn missing_name_is_a_derive_error() {
        let d = input("#[nu_command(description = \"d\")] struct X {}");
        let e = expand(&d).expect_err("name is required");
        assert!(e.to_string().contains("requires #[nu_command(name"), "{e}");
    }

    #[test]
    fn output_kind_is_validated() {
        let text = parse_cmd_attr(&input(
            r#"#[nu_command(name = "x", description = "d", output = Text)]
               struct X {}"#,
        ))
        .unwrap();
        assert_eq!(text.output, OutKind::Text);
        let any = parse_cmd_attr(&input(
            r#"#[nu_command(name = "x", description = "d", output = Any)]
               struct X {}"#,
        ))
        .unwrap();
        assert_eq!(any.output, OutKind::Any);
        let plain = parse_cmd_attr(&input(
            r#"#[nu_command(name = "x", description = "d")] struct X {}"#,
        ))
        .unwrap();
        assert_eq!(plain.output, OutKind::Any);
        let e = parse_cmd_attr(&input(
            r#"#[nu_command(name = "x", description = "d", output = Bogus)]
               struct X {}"#,
        ))
        .err()
        .expect("misspelled output kind must fail");
        assert!(e.to_string().contains("unknown output kind `Bogus`"), "{e}");
    }

    #[test]
    fn unknown_nu_command_key_is_an_error() {
        let e = parse_cmd_attr(&input(
            r#"#[nu_command(name = "x", desciption = "d")] struct X {}"#,
        ))
        .err()
        .expect("misspelled key must fail");
        assert!(e.to_string().contains("unknown nu_command key"), "{e}");
    }

    #[test]
    fn field_attr_parses_all_keys() {
        let f = only_field(
            "#[arg(long, short = 'g', value_name = \"GRP\", help = \"the group\")] \
             #[nu_arg(completion = \"groups\", nu = false)] \
             pub group: Option<String>",
        );
        let a = parse_field_attr(&f).unwrap();
        assert!(a.long && !a.positional);
        assert_eq!(a.short, Some('g'));
        assert_eq!(a.value_name.as_deref(), Some("GRP"));
        assert_eq!(a.help, "the group");
        assert_eq!(a.completion.as_deref(), Some("groups"));
        assert!(!a.nu);
    }

    #[test]
    fn nu_arg_parses_nu_only_keys_and_arg_rejects_them() {
        let f = only_field(
            "#[arg(help = \"the target\")] \
             #[nu_arg(positional, completion = \"targets\", shape = \"path\")] \
             pub target: Option<String>",
        );
        let a = parse_field_attr(&f).unwrap();
        assert!(a.positional && !a.long && a.nu);
        assert_eq!(a.completion.as_deref(), Some("targets"));
        assert_eq!(a.shape.as_deref(), Some("path"));
        // Nu-only keys in the shared #[arg] namespace are errors:
        // clap_derive would turn them into nonexistent Arg methods.
        let f = only_field("#[arg(completion = \"targets\")] pub target: Option<String>");
        assert!(parse_field_attr(&f).is_err());
    }

    #[test]
    fn unknown_arg_key_is_an_error() {
        let f = only_field("#[arg(longg)] pub group: Option<String>");
        let e = parse_field_attr(&f)
            .err()
            .expect("misspelled key must fail");
        assert!(e.to_string().contains("unknown arg key"), "{e}");
    }

    #[test]
    fn unknown_nu_arg_key_is_an_error() {
        let f = only_field("#[nu_arg(completio = \"targets\")] pub target: Option<String>");
        let e = parse_field_attr(&f)
            .err()
            .expect("misspelled key must fail");
        assert!(e.to_string().contains("unknown arg key"), "{e}");
    }
}
