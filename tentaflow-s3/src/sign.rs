//! SigV4 signatures this node makes itself, as a presigned URL: for the
//! requests of a person's console session and for the links the console gives
//! out. Both are then ordinary signed requests of that person's key, checked
//! by the same code as everybody's.

use s3s_sigv4::{
    calculate_signature, create_presigned_canonical_request, create_string_to_sign, AmzDate,
};

use crate::error::{Error, Result};

/// The longest a presigned URL may be valid (as in S3).
pub const MAX_LINK_SECS: u32 = 7 * 24 * 3600;

/// Query parameter of a link the console gives out: the origin of the console
/// page that may use it from a browser. It is signed with the rest, so a link
/// serves no other page, and the bucket's own CORS rules stay as they are.
pub const LINK_ORIGIN: &str = "x-tentaflow-origin";

/// The key a request is signed with.
pub struct Signer<'a> {
    pub access_key: &'a str,
    pub secret: &'a str,
    pub region: &'a str,
}

/// A request before its signature.
#[derive(Debug, Clone, Default)]
pub struct Unsigned<'a> {
    pub method: &'a str,
    /// The `Host` the request will name.
    pub host: &'a str,
    pub bucket: &'a str,
    /// `None` = a request on the bucket.
    pub key: Option<&'a str>,
    pub query: Vec<(String, String)>,
    /// Headers the request must carry exactly like this (names in lower case).
    pub headers: Vec<(String, String)>,
}

impl Signer<'_> {
    /// Path and query of the request, valid for `ttl_secs` from `now_ms`.
    pub fn presign(&self, req: &Unsigned<'_>, now_ms: i64, ttl_secs: u32) -> Result<String> {
        let date = amz_date(now_ms)?;
        let scope = format!("{}/{}/s3/aws4_request", date.fmt_date(), self.region);
        let mut headers: Vec<(&str, &str)> = req
            .headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        headers.push(("host", req.host));
        headers.sort_unstable();
        let names: Vec<&str> = headers.iter().map(|(k, _)| *k).collect();
        let mut query = req.query.clone();
        for (k, v) in [
            ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_string()),
            ("X-Amz-Credential", format!("{}/{scope}", self.access_key)),
            ("X-Amz-Date", date.fmt_iso8601().to_string()),
            ("X-Amz-Expires", ttl_secs.to_string()),
            ("X-Amz-SignedHeaders", names.join(";")),
        ] {
            query.push((k.to_string(), v));
        }
        let path = match req.key {
            Some(k) => format!("/{}/{k}", req.bucket),
            None => format!("/{}", req.bucket),
        };
        let canonical = create_presigned_canonical_request(req.method, &path, &query, &headers);
        let to_sign = create_string_to_sign(&canonical, &date, self.region, "s3");
        let signature = calculate_signature(&to_sign, self.secret, &date, self.region, "s3");
        query.push(("X-Amz-Signature".into(), signature));
        let encoded: Vec<String> = query
            .iter()
            .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
            .collect();
        let path: Vec<_> = path.split('/').map(urlencoding::encode).collect();
        Ok(format!("{}?{}", path.join("/"), encoded.join("&")))
    }
}

fn amz_date(ms: i64) -> Result<AmzDate> {
    let t = time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
        .map_err(|e| Error::Internal(format!("time of a signature: {e}")))?;
    let text = format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    );
    AmzDate::parse(&text).map_err(|_| Error::Internal("time of a signature".into()))
}

/// The page a presigned link was made for; `None` for any other request.
/// Read before the signature is checked, so it decides nothing but which
/// page's script may read the answer: a forged one gets the refusal.
pub(crate) fn link_origin(query: Option<&str>) -> Option<String> {
    let mut signed = false;
    let mut origin = None;
    for pair in query?.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "X-Amz-Signature" => signed = true,
            LINK_ORIGIN => origin = urlencoding::decode(v).ok().map(|o| o.into_owned()),
            _ => {}
        }
    }
    // A page, never a pattern for many.
    origin.filter(|o| signed && !o.contains('*'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The signature of a key with characters that must be encoded, against
    /// one computed apart from this code, from the SigV4 description (Python
    /// `hmac` and `hashlib`).
    #[test]
    fn a_link_carries_the_signature_of_the_sigv4_description() {
        let signer = Signer {
            access_key: "AKIAIOSFODNN7EXAMPLE",
            secret: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            region: "us-east-1",
        };
        let url = signer
            .presign(
                &Unsigned {
                    method: "GET",
                    host: "s3.amazonaws.com",
                    bucket: "examplebucket",
                    key: Some("folder/zażółć + 1.txt"),
                    ..Default::default()
                },
                1_369_353_600_000,
                86_400,
            )
            .unwrap();
        assert_eq!(
            url,
            concat!(
                "/examplebucket/folder/za%C5%BC%C3%B3%C5%82%C4%87%20%2B%201.txt",
                "?X-Amz-Algorithm=AWS4-HMAC-SHA256",
                "&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request",
                "&X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host",
                "&X-Amz-Signature=49ce4eb3a194fb7512cae03ba9e13f40136fa5d1e3776f41bb3e86ba7e6a3d06"
            )
        );
    }

    #[test]
    fn only_a_signed_link_names_a_page() {
        let q = "x-tentaflow-origin=https%3A%2F%2Fc.local&X-Amz-Signature=ab";
        assert_eq!(link_origin(Some(q)).as_deref(), Some("https://c.local"));
        assert_eq!(
            link_origin(Some("x-tentaflow-origin=https%3A%2F%2Fc")),
            None
        );
        let any = "x-tentaflow-origin=*&X-Amz-Signature=ab";
        assert_eq!(link_origin(Some(any)), None);
        assert_eq!(link_origin(Some("X-Amz-Signature=ab")), None);
        assert_eq!(link_origin(None), None);
    }
}
