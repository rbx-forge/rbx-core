//! Cookie rotation over HTTP: a `Set-Cookie: .ROBLOSECURITY=...` answered to
//! one request is what the following requests of the run send.
//!
//! One test function: the run's cookie is process-wide by design, and two
//! tests holding different cookies in parallel would race for it.

use rbx_core::api::{build_client, execute_with_retry, send_with_csrf, CsrfToken};
use rbx_core::env::resolve_cookie;
use rbx_core::session::cookie_header;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ROTATED: &str = ".ROBLOSECURITY=ROTATED-VALUE; domain=.roblox.com; path=/; secure; HttpOnly";

#[tokio::test]
async fn a_rotated_cookie_is_sent_by_every_later_request_of_the_run() {
    let server = MockServer::start().await;
    // The first read is answered with a rotation.
    Mock::given(method("GET"))
        .and(path("/first"))
        .and(header("cookie", ".ROBLOSECURITY=PASSED-VALUE"))
        .respond_with(ResponseTemplate::new(200).append_header("set-cookie", ROTATED))
        .expect(1)
        .mount(&server)
        .await;
    // Later requests only succeed with the new value.
    Mock::given(path("/later"))
        .and(header("cookie", ".ROBLOSECURITY=ROTATED-VALUE"))
        .respond_with(ResponseTemplate::new(200))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(path("/later"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    // Resolution holds the cookie: the tool passes it on as it always did.
    let cookie = resolve_cookie(Some("PASSED-VALUE"), true, false).unwrap();
    let client = build_client();

    let first = format!("{}/first", server.uri());
    execute_with_retry(|| {
        let req = client.get(&first).header("cookie", cookie_header(&cookie));
        async move { Ok(req.send().await?) }
    })
    .await
    .unwrap();

    // The caller still holds the value it resolved; the header is the new one.
    assert_eq!(cookie_header(&cookie), ".ROBLOSECURITY=ROTATED-VALUE");

    let later = format!("{}/later", server.uri());
    execute_with_retry(|| {
        let req = client.get(&later).header("cookie", cookie_header(&cookie));
        async move { Ok(req.send().await?) }
    })
    .await
    .unwrap();

    let token = CsrfToken::new();
    send_with_csrf(&token, || {
        client.post(&later).header("cookie", cookie_header(&cookie))
    })
    .await
    .unwrap();
}
