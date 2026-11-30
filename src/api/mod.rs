//! Open Cloud HTTP client with retry and asset download. The tools that use
//! this crate wrap it for their endpoint-specific calls.

mod asset;
mod base;
mod configs;
mod csrf;
mod error;
mod redirect;
mod retry;

pub use asset::{download_asset, download_asset_from};
pub use base::{encode_query_value, explain_missing_scope, needs_scope, ApiBase, DEFAULT_API_BASE};
pub use configs::{
    validate_entries, ConfigMetadata, ConfigSnapshot, ConfigsClient, DraftResult, PublishResult,
    ReplacedDraft, Repository, RepositoryDraft, RevisionEntry, MAX_KEYS_PER_REPOSITORY,
    MAX_KEY_LENGTH,
};
pub use csrf::{send_with_csrf, CsrfError, CsrfToken, Refusal};
pub use error::{api_status, is_api_status, roblox_error, roblox_message, ApiError};
pub use redirect::get_without_credentials;
pub(crate) use redirect::unfollowed;
pub use retry::{
    execute_create_with_retry_policy, execute_json, execute_with_retry, execute_with_retry_policy,
    may_have_landed, unconfirmed, RetryPolicy,
};

use std::time::Duration;

use anyhow::Result;
use reqwest::Client;

/// Default per-request timeout. Open Cloud calls that take longer than this
/// almost always indicate something is wrong (a hung connection, a Roblox
/// outage). One minute is generous enough for legitimate slow responses
/// (large asset uploads, list endpoints with thousands of items) without
/// letting CI pipelines hang indefinitely.
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// Build the shared `reqwest::Client` used across the suite. `gzip` is
/// enabled because Open Cloud responses are often large JSON. Timeout caps
/// any single request at [`DEFAULT_REQUEST_TIMEOUT`] so a hung connection
/// can't block the binary forever.
///
/// The client follows a redirect only while it stays on the origin the
/// request was sent to (scheme, host and port). A redirect to another origin
/// is not followed: the caller gets the 3xx response itself, which the retry
/// layer turns into an [`ApiError`] carrying that status. reqwest's default
/// policy forwards every header but `Authorization` and `Cookie` to the next
/// host, `x-api-key` included, and stopping is what keeps a credential on the
/// origin it was attached for. A request that carries none and needs the hop
/// goes through [`get_without_credentials`].
pub fn build_client() -> Client {
    Client::builder()
        .gzip(true)
        .timeout(DEFAULT_REQUEST_TIMEOUT)
        .redirect(redirect::same_origin())
        .build()
        // The one failure left on a standard config is the TLS setup: on Linux
        // the OS verifier refuses to start with an empty CA store.
        .unwrap_or_else(|e| {
            panic!("cannot set up HTTPS: {e}. On Linux, install the ca-certificates package")
        })
}

/// Like [`build_client`] but with a fixed `User-Agent`. Crates that hit the
/// legacy/web Roblox endpoints (rbx-apikey, rbx-init) set one because some of
/// those endpoints reject the default reqwest agent. Follows redirects as
/// [`build_client`] does, and falls back to a [`build_client`] client if the
/// builder ever fails, so a UA quirk can't take the tool down.
pub fn build_client_with_user_agent(user_agent: &str) -> Client {
    Client::builder()
        .user_agent(user_agent)
        .gzip(true)
        .timeout(DEFAULT_REQUEST_TIMEOUT)
        .redirect(redirect::same_origin())
        .build()
        .unwrap_or_else(|_| build_client())
}

/// The key a `GlobalFlags`-style option really carries: `None` when no key
/// was passed, and also when the value is empty or only whitespace.
///
/// `RBX_API_KEY=` in a shell profile or a CI file sets the variable without
/// giving a key, and clap reads it as `Some("")`. Taken at face value, a tool
/// that picks its backend by whether a key is present picks Open Cloud and
/// then fails on a 401 that names no cause the user can see. Ask this
/// instead of `is_some()`.
pub fn present_api_key(api_key: Option<&str>) -> Option<&str> {
    api_key.filter(|key| !key.trim().is_empty())
}

/// Resolve the `x-api-key` header value from a `GlobalFlags`-style optional
/// key. Returns an actionable error when missing, empty or only whitespace
/// (see [`present_api_key`]).
pub fn require_api_key(api_key: Option<&str>) -> Result<&str> {
    present_api_key(api_key).ok_or_else(|| {
        anyhow::anyhow!("Roblox Open Cloud API key required. Pass --api-key or set RBX_API_KEY.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_or_blank_key_is_no_key() {
        for blank in ["", " ", "\t", "\n", "  \r\n "] {
            assert_eq!(present_api_key(Some(blank)), None, "{blank:?}");
            let err = require_api_key(Some(blank)).unwrap_err().to_string();
            assert!(err.contains("API key required"), "{blank:?}: {err}");
        }
        assert_eq!(present_api_key(None), None);
        assert!(require_api_key(None).is_err());
    }

    #[test]
    fn a_real_key_is_passed_through_untouched() {
        assert_eq!(present_api_key(Some("aaaaBBBB")), Some("aaaaBBBB"));
        assert_eq!(require_api_key(Some("aaaaBBBB")).unwrap(), "aaaaBBBB");
    }
}
