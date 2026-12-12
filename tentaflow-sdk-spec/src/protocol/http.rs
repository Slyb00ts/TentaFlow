// =============================================================================
// File: protocol/http.rs - HTTP host-function ABI payloads
// Purpose: single source of truth for the CBOR request/response structs of
// `http_request` (reqwest proxy) and `http_raw_v1` (raw HTTP/1.0 POST for
// embedded servers). Shared by the core host and the addon SDKs. Bodies are
// byte strings: the host neither decodes nor re-encodes them.
// =============================================================================

use minicbor::{Decode, Encode};

wire_enum! {
    /// Methods `http_request` proxies.
    pub enum HttpMethod {
        Get = 0 => "GET",
        Post = 1 => "POST",
        Put = 2 => "PUT",
        Delete = 3 => "DELETE",
        Patch = 4 => "PATCH",
    }
}

/// One header line. A list of pairs keeps the order and repeated names
/// (`Set-Cookie`) that a map would merge.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
#[cbor(array)]
pub struct HttpHeader {
    #[n(0)]
    pub name: String,
    #[n(1)]
    pub value: String,
}

/// Timeout of an `http_request` that names none.
pub const HTTP_DEFAULT_TIMEOUT_MS: u32 = 30_000;

/// Longest timeout an `http_request` may ask for: the call holds a host
/// worker for that long, so a larger value is cut down to this one.
pub const HTTP_MAX_TIMEOUT_MS: u32 = 120_000;

/// Input of `http_request`. `timeout_ms` absent means
/// `HTTP_DEFAULT_TIMEOUT_MS` (30 s); a value above `HTTP_MAX_TIMEOUT_MS`
/// (120 s) is clamped to it.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct HttpRequestInput {
    #[n(0)]
    pub method: HttpMethod,
    #[n(1)]
    pub url: String,
    #[n(2)]
    pub headers: Vec<HttpHeader>,
    #[cbor(n(3), with = "minicbor::bytes")]
    pub body: Option<Vec<u8>>,
    #[n(4)]
    pub timeout_ms: Option<u32>,
}

/// Output of `http_request` and `http_raw_v1`. A transport failure (no
/// connection, timeout) is `status = 0` with `error` set; any HTTP status,
/// 3xx included (redirects are never followed), is a response.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct HttpResponseOutput {
    #[n(0)]
    pub status: u16,
    #[n(1)]
    pub headers: Vec<HttpHeader>,
    #[cbor(n(2), with = "minicbor::bytes")]
    pub body: Vec<u8>,
    #[n(3)]
    pub error: Option<String>,
}

/// Input of `http_raw_v1`: a POST over plain TCP for servers that break on
/// HTTP/1.1 clients. A URL or content type with a control character (CR, LF)
/// is refused, since both are written into the request head as they are.
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
#[cbor(map)]
pub struct HttpRawInput {
    #[n(0)]
    pub url: String,
    #[n(1)]
    pub content_type: Option<String>,
    #[cbor(n(2), with = "minicbor::bytes")]
    pub body: Vec<u8>,
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same line as `http_request_input` in
    // tentaflow-sdk-dotnet/TentaFlow.Sdk.Tests/golden/vectors.txt.
    const HTTP_REQUEST_GOLDEN: &str =
        "a50001017568747470733a2f2f6578616d706c652e636f6d2f610281826c436f6e74656e742d54797065706170706c69636174696f6e2f6a736f6e03427b7d04191388";

    /// The C# SDK writes this input by hand: header pairs, a byte body and a
    /// numeric method must come out byte-equal on both sides.
    #[test]
    fn http_request_input_matches_the_dotnet_golden() {
        let input = HttpRequestInput {
            method: HttpMethod::Post,
            url: "https://example.com/a".into(),
            headers: vec![HttpHeader {
                name: "Content-Type".into(),
                value: "application/json".into(),
            }],
            body: Some(b"{}".to_vec()),
            timeout_ms: Some(5000),
        };
        let bytes = minicbor::to_vec(&input).expect("encode");
        crate::validate_canonical(&bytes).expect("canonical");
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, HTTP_REQUEST_GOLDEN);
        let back: HttpRequestInput = minicbor::decode(&bytes).expect("decode");
        assert_eq!(back, input);
    }
}
