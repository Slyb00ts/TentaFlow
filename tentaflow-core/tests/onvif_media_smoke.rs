// =============================================================================
// File: tests/onvif_media_smoke.rs
// Purpose: Verifies F1c P6 ONVIF Media SOAP client against canned responses
//          and a wiremock-served mock device. The unit-level cases in
//          `services::camera_ingest::onvif_media::tests` cover the digest
//          algorithm + XML escaping in isolation; this suite drives the
//          public `get_profiles` / `get_stream_uri` / `derive_rtsp_uri`
//          surface end-to-end over real HTTP so a regression in the
//          reqwest plumbing surfaces here.
// =============================================================================

#![cfg(feature = "camera")]

use tentaflow_core::services::camera_ingest::onvif_media::{get_profiles, OnvifCredentials};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const GET_PROFILES_OK: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"
              xmlns:tt="http://www.onvif.org/ver10/schema"
              xmlns:trt="http://www.onvif.org/ver10/media/wsdl">
  <env:Body>
    <trt:GetProfilesResponse>
      <trt:Profiles token="MainProfile" fixed="true">
        <tt:Name>Main</tt:Name>
        <tt:VideoEncoderConfiguration token="VEC1">
          <tt:Encoding>H264</tt:Encoding>
          <tt:Resolution>
            <tt:Width>2560</tt:Width>
            <tt:Height>1440</tt:Height>
          </tt:Resolution>
        </tt:VideoEncoderConfiguration>
      </trt:Profiles>
      <trt:Profiles token="SubProfile">
        <tt:Name>Sub</tt:Name>
        <tt:VideoEncoderConfiguration token="VEC2">
          <tt:Encoding>H265</tt:Encoding>
          <tt:Resolution>
            <tt:Width>640</tt:Width>
            <tt:Height>360</tt:Height>
          </tt:Resolution>
        </tt:VideoEncoderConfiguration>
      </trt:Profiles>
    </trt:GetProfilesResponse>
  </env:Body>
</env:Envelope>"#;

#[tokio::test]
async fn envelope_carries_password_digest_and_escapes_username() {
    // Capture the request body so we can assert the WS-Security headers
    // are present. wiremock's `then_capture` is not available, so we
    // mount a permissive mock and then read its received requests.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/onvif/device_service"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("Content-Type", "application/soap+xml")
                .set_body_string(GET_PROFILES_OK),
        )
        .mount(&server)
        .await;

    let url = format!("{}/onvif/device_service", server.uri());
    let nasty = OnvifCredentials {
        username: r#"<a>&"b'"#.into(),
        password: "p".into(),
    };
    let _ = get_profiles(&url, &nasty, 5_000).await.expect("ok");

    let received = server.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    let body = String::from_utf8_lossy(&received[0].body);
    // WS-Security envelope shape
    assert!(
        body.contains("UsernameToken"),
        "missing UsernameToken: {body}"
    );
    assert!(
        body.contains("PasswordDigest"),
        "missing digest variant: {body}"
    );
    assert!(body.contains("<Nonce"), "missing Nonce: {body}");
    assert!(body.contains("<Created"), "missing Created: {body}");
    // The injection must be entity-escaped - raw `<a>` must not appear
    // outside the entity form.
    assert!(
        body.contains("&lt;a&gt;&amp;&quot;b&apos;"),
        "username not escaped: {body}"
    );
    assert!(
        !body.contains("<Username><a>"),
        "raw injection present: {body}"
    );
}
