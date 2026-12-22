// =============================================================================
// File: addon-sdk/macros/src/lib.rs - #[client] / #[server] for TentaFlow addons
// Purpose: split one addon crate into the server module (`addon.wasm`,
// wasm32-wasip1, default features) and the browser module (`client.wasm`,
// wasm32-unknown-unknown, feature `client`). Every function gets its own
// export (`tf_srv__`, `tf_auth__`, `tf_cli__`) and one descriptor element in a
// `tentaflow.*` custom section; there is no shared dispatcher, so a validator
// can match the descriptor against the export table without running the
// module. The `cfg(feature = "client")` the expansion carries is evaluated in
// the addon crate, which must declare `client = ["tentaflow-addon-sdk/client"]`.
// The descriptor elements are emitted here, in the addon crate: wasm-ld drops
// an element that lives in a dependency nothing references.
// =============================================================================

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{
    parse_macro_input, Error, FnArg, GenericArgument, ItemFn, LitInt, LitStr, Path, PathArguments,
    ReturnType, Type,
};

/// `ActionLane` numbers of `wire-numbers.lock`.
const LANE_SERIAL: u8 = 0;
const LANE_LATEST: u8 = 1;
const LANE_STREAM: u8 = 2;
/// Bounds of `#[server]` (`client_module.rs`; the test pins them to the spec).
const DEFAULT_MAX_ARG_BYTES: u32 = 16 * 1024;
const DEFAULT_MAX_REPLY_BYTES: u32 = 32 * 1024;
const MAX_ARG_BYTES: u32 = 512 * 1024;
const MAX_REPLY_BYTES: u32 = 64 * 1024;
const NAME_MAX: usize = 64;
const SERVER_FNS_SECTION: &str = "tentaflow.server_fns";
const CLIENT_FNS_SECTION: &str = "tentaflow.client_fns";

/// Marks a server function: `fn(&ServerCx, A) -> Result<T, E>`.
///
/// `#[server(lane = "serial" | "latest" | "stream", max_arg_bytes = N,
/// max_reply_bytes = N, mutates, replay = authorize_fn, rate = "N/s")]`.
/// The server build keeps the function and exports `tf_srv__<name>` (and
/// `tf_auth__<name>` running `replay` for `mutates`); the client build
/// replaces it with `async fn(A) -> Result<Result<T, E>, ServerError>`.
#[proc_macro_attribute]
pub fn server(attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as ItemFn);
    match server_expand(attr.into(), item) {
        Ok(tokens) => tokens.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Marks a browser handler: `async fn(&ClientCx, EventDetail) -> Result<(), ClientError>`.
///
/// `#[client(lane = "serial" | "latest")]`. The client build keeps the
/// function and exports `tf_cli__<name>`; both builds get
/// `const <NAME>: ClientHandlerRef` for `Handler::Client` declarations, and
/// the server build drops the body.
#[proc_macro_attribute]
pub fn client(attr: TokenStream, item: TokenStream) -> TokenStream {
    let item = parse_macro_input!(item as ItemFn);
    match client_expand(attr.into(), item) {
        Ok(tokens) => tokens.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

struct ServerArgs {
    lane: u8,
    max_arg_bytes: u32,
    max_reply_bytes: u32,
    mutates: bool,
    replay: Option<Path>,
    rate_per_s: Option<u16>,
}

fn parse_lane(lit: &LitStr, allow_stream: bool) -> syn::Result<u8> {
    match lit.value().as_str() {
        "serial" => Ok(LANE_SERIAL),
        "latest" => Ok(LANE_LATEST),
        "stream" if allow_stream => Ok(LANE_STREAM),
        _ if allow_stream => Err(Error::new(lit.span(), "lane is serial, latest or stream")),
        _ => Err(Error::new(
            lit.span(),
            "a client handler lane is serial or latest",
        )),
    }
}

fn parse_bytes(lit: &LitInt, max: u32, what: &str) -> syn::Result<u32> {
    let n: u32 = lit.base10_parse()?;
    if n == 0 || n > max {
        return Err(Error::new(lit.span(), format!("{what} is outside 1-{max}")));
    }
    Ok(n)
}

fn parse_rate(lit: &LitStr) -> syn::Result<u16> {
    let text = lit.value();
    text.strip_suffix("/s")
        .and_then(|n| n.parse::<u16>().ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| Error::new(lit.span(), "rate is \"N/s\" with N in 1-65535"))
}

fn parse_server_args(attr: TokenStream2) -> syn::Result<ServerArgs> {
    let mut args = ServerArgs {
        lane: LANE_SERIAL,
        max_arg_bytes: DEFAULT_MAX_ARG_BYTES,
        max_reply_bytes: DEFAULT_MAX_REPLY_BYTES,
        mutates: false,
        replay: None,
        rate_per_s: None,
    };
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("lane") {
            args.lane = parse_lane(&meta.value()?.parse()?, true)?;
        } else if meta.path.is_ident("max_arg_bytes") {
            args.max_arg_bytes =
                parse_bytes(&meta.value()?.parse()?, MAX_ARG_BYTES, "max_arg_bytes")?;
        } else if meta.path.is_ident("max_reply_bytes") {
            args.max_reply_bytes =
                parse_bytes(&meta.value()?.parse()?, MAX_REPLY_BYTES, "max_reply_bytes")?;
        } else if meta.path.is_ident("mutates") {
            args.mutates = true;
        } else if meta.path.is_ident("replay") {
            args.replay = Some(meta.value()?.parse()?);
        } else if meta.path.is_ident("rate") {
            args.rate_per_s = Some(parse_rate(&meta.value()?.parse()?)?);
        } else {
            return Err(meta
                .error("expected lane, max_arg_bytes, max_reply_bytes, mutates, replay or rate"));
        }
        Ok(())
    });
    syn::parse::Parser::parse2(parser, attr)?;
    match (&args.replay, args.mutates) {
        (None, true) => Err(Error::new(
            Span::call_site(),
            "a mutating server function needs `replay = <fn>` to re-authorize a replayed call",
        )),
        (Some(p), false) => Err(Error::new(
            p.span(),
            "`replay` belongs to `mutates` functions",
        )),
        _ => Ok(args),
    }
}

fn parse_client_lane(attr: TokenStream2) -> syn::Result<u8> {
    let mut lane = LANE_SERIAL;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("lane") {
            lane = parse_lane(&meta.value()?.parse()?, false)?;
            Ok(())
        } else {
            Err(meta.error("expected lane"))
        }
    });
    syn::parse::Parser::parse2(parser, attr)?;
    Ok(lane)
}

fn check_name(item: &ItemFn) -> syn::Result<String> {
    let name = item.sig.ident.to_string();
    let ok = !name.is_empty()
        && name.len() <= NAME_MAX
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if !ok {
        return Err(Error::new(
            item.sig.ident.span(),
            "the function name is its wire name: [a-z0-9_]{1,64}",
        ));
    }
    if !item.sig.generics.params.is_empty() {
        return Err(Error::new(
            item.sig.generics.span(),
            "a generic function has no export",
        ));
    }
    Ok(name)
}

/// The argument type and the declared `Result<T, E>` of a server function.
fn server_signature(item: &ItemFn) -> syn::Result<(Type, Type)> {
    if item.sig.asyncness.is_some() {
        return Err(Error::new(
            item.sig.span(),
            "a server function is not async",
        ));
    }
    let inputs: Vec<&FnArg> = item.sig.inputs.iter().collect();
    let [FnArg::Typed(_cx), FnArg::Typed(args)] = inputs.as_slice() else {
        return Err(Error::new(
            item.sig.inputs.span(),
            "expected fn(cx: &ServerCx, args: A) -> Result<T, E>",
        ));
    };
    let ReturnType::Type(_, ret) = &item.sig.output else {
        return Err(Error::new(
            item.sig.span(),
            "a server function returns Result<T, E>",
        ));
    };
    let is_result = matches!(&**ret, Type::Path(p) if p.path.segments.last().is_some_and(|s| {
        s.ident == "Result"
            && matches!(&s.arguments, PathArguments::AngleBracketed(a)
                if a.args.len() == 2 && a.args.iter().all(|g| matches!(g, GenericArgument::Type(_))))
    }));
    if !is_result {
        return Err(Error::new(
            ret.span(),
            "a server function returns Result<T, E>",
        ));
    }
    Ok(((*args.ty).clone(), (**ret).clone()))
}

fn push_uint(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    match n {
        0..=23 => out.push(m | n as u8),
        24..=0xff => out.extend([m | 24, n as u8]),
        0x100..=0xffff => {
            out.push(m | 25);
            out.extend((n as u16).to_be_bytes());
        }
        _ => {
            out.push(m | 26);
            out.extend((n as u32).to_be_bytes());
        }
    }
}

fn push_text(out: &mut Vec<u8>, text: &str) {
    push_uint(out, 3, text.len() as u64);
    out.extend(text.as_bytes());
}

/// Canonical `ServerFnDescriptor` element.
fn server_descriptor(name: &str, a: &ServerArgs) -> Vec<u8> {
    let mut out = Vec::new();
    push_uint(&mut out, 5, 5 + u64::from(a.rate_per_s.is_some()));
    push_uint(&mut out, 0, 0);
    push_text(&mut out, name);
    push_uint(&mut out, 0, 1);
    push_uint(&mut out, 0, u64::from(a.lane));
    push_uint(&mut out, 0, 2);
    push_uint(&mut out, 0, u64::from(a.max_arg_bytes));
    push_uint(&mut out, 0, 3);
    push_uint(&mut out, 0, u64::from(a.max_reply_bytes));
    push_uint(&mut out, 0, 4);
    out.push(if a.mutates { 0xf5 } else { 0xf4 });
    if let Some(rate) = a.rate_per_s {
        push_uint(&mut out, 0, 5);
        push_uint(&mut out, 0, u64::from(rate));
    }
    out
}

/// Canonical `ClientFnDescriptor` element.
fn client_descriptor(name: &str, lane: u8) -> Vec<u8> {
    let mut out = Vec::new();
    push_uint(&mut out, 5, 2);
    push_uint(&mut out, 0, 0);
    push_text(&mut out, name);
    push_uint(&mut out, 0, 1);
    push_uint(&mut out, 0, u64::from(lane));
    out
}

fn descriptor_static(section: &str, bytes: &[u8]) -> TokenStream2 {
    let len = bytes.len();
    quote! {
        #[cfg(target_arch = "wasm32")]
        #[used]
        #[unsafe(link_section = #section)]
        static DESCRIPTOR: [u8; #len] = [#(#bytes),*];
    }
}

fn server_expand(attr: TokenStream2, item: ItemFn) -> syn::Result<TokenStream2> {
    let args = parse_server_args(attr)?;
    let name = check_name(&item)?;
    let (arg_ty, ret_ty) = server_signature(&item)?;
    let ident = &item.sig.ident;
    let vis = &item.vis;
    let attrs = &item.attrs;
    let srv_export = format_ident!("tf_srv__{}", name);
    let max_arg = args.max_arg_bytes;
    let descriptor = descriptor_static(SERVER_FNS_SECTION, &server_descriptor(&name, &args));
    let auth = args.replay.as_ref().map(|replay| {
        let auth_export = format_ident!("tf_auth__{}", name);
        quote! {
            #[unsafe(no_mangle)]
            pub extern "C" fn #auth_export(args_ptr: i32, args_len: i32) -> i32 {
                // The argument type is the server function's, not inferred
                // from `replay`: an authorization taking another type fails
                // to compile instead of judging bytes it would misread.
                ::tentaflow_addon_sdk::server_fn::run_auth_replay::<#arg_ty, _>(
                    args_ptr, args_len, #max_arg, #replay,
                )
            }
        }
    });
    Ok(quote! {
        #[cfg(not(feature = "client"))]
        #item

        #[cfg(not(feature = "client"))]
        const _: () = {
            #[unsafe(no_mangle)]
            pub extern "C" fn #srv_export(
                args_ptr: i32,
                args_len: i32,
                out_ptr: i32,
                out_cap: i32,
                out_len_ptr: i32,
            ) -> i32 {
                ::tentaflow_addon_sdk::server_fn::run_server_fn(
                    args_ptr, args_len, out_ptr, out_cap, out_len_ptr, #max_arg, #ident,
                )
            }
            #auth
            #descriptor
        };

        #[cfg(feature = "client")]
        #(#attrs)*
        #[allow(dead_code)]
        #vis async fn #ident(
            args: #arg_ty,
        ) -> ::core::result::Result<#ret_ty, ::tentaflow_addon_sdk::client::ServerError> {
            ::tentaflow_addon_sdk::client::server_call(#name, &args).await
        }
    })
}

fn client_expand(attr: TokenStream2, item: ItemFn) -> syn::Result<TokenStream2> {
    let lane = parse_client_lane(attr)?;
    let name = check_name(&item)?;
    if item.sig.asyncness.is_none() || item.sig.inputs.len() != 2 {
        return Err(Error::new(
            item.sig.span(),
            "expected async fn(cx: &ClientCx, ev: EventDetail) -> Result<(), ClientError>",
        ));
    }
    let ident = &item.sig.ident;
    let cli_export = format_ident!("tf_cli__{}", name);
    let handler_const = format_ident!("{}", name.to_ascii_uppercase());
    let lane_tokens = if lane == LANE_LATEST {
        quote!(::tentaflow_addon_sdk::client::ClientLane::Latest)
    } else {
        quote!(::tentaflow_addon_sdk::client::ClientLane::Serial)
    };
    let descriptor = descriptor_static(CLIENT_FNS_SECTION, &client_descriptor(&name, lane));
    Ok(quote! {
        #[cfg(feature = "client")]
        #item

        #[cfg(feature = "client")]
        const _: () = {
            #[unsafe(no_mangle)]
            pub extern "C" fn #cli_export(in_ptr: i32, in_len: i32) -> i32 {
                ::tentaflow_addon_sdk::client::dispatch(in_ptr, in_len, #name, #lane_tokens, |cx, ev| {
                    ::std::boxed::Box::pin(#ident(cx, ev))
                })
            }
            #descriptor
        };

        /// `Handler::Client` reference to this client handler. Always `pub`
        /// (SPEC §3.1): the server side builds its UI from it, often in
        /// another module than the client-only handler.
        #[allow(dead_code)]
        pub const #handler_const: ::tentaflow_addon_sdk::ClientHandlerRef =
            ::tentaflow_addon_sdk::ClientHandlerRef::new(#name);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tentaflow_sdk_spec::protocol::ui::client_module::{
        decode_client_fns, decode_server_fns, ClientFnDescriptor, ServerFnDescriptor,
        SERVER_FN_DEFAULT_MAX_ARG_BYTES, SERVER_FN_DEFAULT_MAX_REPLY_BYTES,
    };
    use tentaflow_sdk_spec::protocol::ui::handler::ActionLane;

    /// The elements the macros hand-encode are the canonical elements the
    /// spec decoder (and so the package validator) reads, with the spec's
    /// defaults and bounds.
    #[test]
    fn descriptor_elements_are_the_spec_elements() {
        assert_eq!(DEFAULT_MAX_ARG_BYTES, SERVER_FN_DEFAULT_MAX_ARG_BYTES);
        assert_eq!(DEFAULT_MAX_REPLY_BYTES, SERVER_FN_DEFAULT_MAX_REPLY_BYTES);
        let a = parse_server_args(quote!(lane = "latest", max_arg_bytes = 1024)).unwrap();
        let b = parse_server_args(quote!(
            mutates,
            replay = may_pin,
            rate = "300/s",
            max_reply_bytes = 65536
        ))
        .unwrap();
        let mut file = server_descriptor("note_ctx", &a);
        file.extend(server_descriptor("set_pinned", &b));
        assert_eq!(
            decode_server_fns(&file).unwrap(),
            vec![
                ServerFnDescriptor {
                    name: "note_ctx".into(),
                    lane: ActionLane::Latest,
                    max_arg_bytes: 1024,
                    max_reply_bytes: SERVER_FN_DEFAULT_MAX_REPLY_BYTES,
                    mutates: false,
                    rate_per_s: None,
                },
                ServerFnDescriptor {
                    name: "set_pinned".into(),
                    lane: ActionLane::Serial,
                    max_arg_bytes: SERVER_FN_DEFAULT_MAX_ARG_BYTES,
                    max_reply_bytes: 65536,
                    mutates: true,
                    rate_per_s: Some(300),
                },
            ]
        );
        assert_eq!(
            decode_client_fns(&client_descriptor("show_ctx", LANE_LATEST)).unwrap(),
            vec![ClientFnDescriptor {
                name: "show_ctx".into(),
                lane: ActionLane::Latest
            }]
        );
        assert!(parse_server_args(quote!(mutates)).is_err());
        assert!(parse_server_args(quote!(max_reply_bytes = 65537)).is_err());
    }
}
