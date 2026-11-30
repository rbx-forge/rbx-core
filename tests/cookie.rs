//! Cookie rotation over HTTP: a `Set-Cookie: .ROBLOSECURITY=...` answered to
//! one request is what the following requests of the run send.
//!
//! One test function: the run's cookie is process-wide by design, and two
//! tests holding different cookies in parallel would race for it.

use rbx_core::api::{
    build_client, execute_with_retry_policy, send_with_csrf, CsrfToken, RetryPolicy,
};
use rbx_core::cookie;
use rbx_core::env::resolve_cookie;
use rbx_core::session::cookie_header;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn rotation(value: &str) -> String {
    format!(".ROBLOSECURITY={value}; domain=.roblox.com; path=/; secure; HttpOnly")
}

#[tokio::test]
async fn a_rotated_cookie_is_sent_by_every_later_request_of_the_run() {
    let server = MockServer::start().await;
    // A request without the cookie is answered with a rotation it has no
    // claim to: nothing changes.
    Mock::given(path("/anonymous"))
        .respond_with(
            ResponseTemplate::new(200).append_header("set-cookie", rotation("FOREIGN").as_str()),
        )
        .mount(&server)
        .await;
    // The first read is refused with a 503 that rotates the cookie, and the
    // retry has to carry the new value.
    Mock::given(method("GET"))
        .and(path("/first"))
        .and(header("cookie", ".ROBLOSECURITY=PASSED-VALUE"))
        .respond_with(
            ResponseTemplate::new(503).append_header("set-cookie", rotation("ROTATED").as_str()),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/first"))
        .and(header("cookie", ".ROBLOSECURITY=ROTATED"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    // Later requests only succeed with the new value.
    Mock::given(path("/later"))
        .and(header("cookie", ".ROBLOSECURITY=ROTATED"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(path("/later"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    // Resolution holds the cookie: the tool passes it on as it always did.
    let cookie = resolve_cookie(Some("PASSED-VALUE"), true, false).unwrap();
    let client = build_client();
    let no_wait = RetryPolicy {
        max_retries: 2,
        base_backoff_secs: 0,
    };

    cookie::send(client.get(format!("{}/anonymous", server.uri())))
        .await
        .unwrap();
    assert_eq!(cookie_header(&cookie), ".ROBLOSECURITY=PASSED-VALUE");

    let first = format!("{}/first", server.uri());
    execute_with_retry_policy(
        || {
            let request = client.get(&first).header("cookie", cookie_header(&cookie));
            async move { Ok(cookie::send(request).await?) }
        },
        &no_wait,
    )
    .await
    .unwrap();

    // The caller still holds the value it resolved; the header is the new one.
    assert_eq!(cookie_header(&cookie), ".ROBLOSECURITY=ROTATED");

    let token = CsrfToken::new();
    send_with_csrf(&token, || {
        client
            .post(format!("{}/later", server.uri()))
            .header("cookie", cookie_header(&cookie))
    })
    .await
    .unwrap();

    cookie::release();
    assert_eq!(cookie_header(&cookie), ".ROBLOSECURITY=PASSED-VALUE");
}
