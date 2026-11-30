//! The `.ROBLOSECURITY` cookie of a run, kept current when Roblox rotates it.
//!
//! Roblox may answer any cookie request with a `Set-Cookie: .ROBLOSECURITY=...`
//! that replaces the value sent, and a client that keeps sending the old one
//! can be refused later in the same run. So the run holds one cookie here:
//! [`hold`] registers the value resolution produced, every request builds its
//! `Cookie:` header with [`header`] (which `session::cookie_header` calls), and
//! every response passes through [`observe`], which swaps in a rotated value.
//! The retry functions, `api::send_with_csrf` and the session check observe
//! on their own, so a request sent through them needs nothing more.
//!
//! The new value lives in memory for the run and goes nowhere else: it is
//! never printed, logged or written back to where the cookie came from (the
//! Studio credential store belongs to Studio). What is printed, once, is a
//! warning that the stored cookie was rotated and will stop working.

use std::sync::Mutex;

use reqwest::header::{HeaderMap, SET_COOKIE};
use reqwest::{Response, Url};

const NAME: &str = ".ROBLOSECURITY";

/// Where the run's cookie came from, which decides what the warning says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieSource {
    /// `--cookie` or `RBX_COOKIE`: the user stored it and has to refresh it.
    Explicit,
    /// The signed-in Roblox Studio, which renews its own session.
    Studio,
}

/// What the warning says for a cookie passed by the user.
pub const ROTATED_EXPLICIT: &str =
    "Roblox rotated the .ROBLOSECURITY cookie during this run. The rest of the run uses the new \
     one, but the cookie you passed (--cookie / RBX_COOKIE) will expire: copy a fresh one from a \
     signed-in session and replace it.";

/// What the warning says for a cookie read from Roblox Studio.
pub const ROTATED_STUDIO: &str =
    "Roblox rotated the .ROBLOSECURITY cookie during this run. The rest of the run uses the new \
     one. The cookie read from Roblox Studio will expire; Studio renews its own session, so if a \
     later run says the session expired, open Studio once.";

/// One run's cookie: the value it started with and the one to send now.
///
/// The starting value is kept as a hash only, enough to recognise it when a
/// caller still holding it asks for a header. Its `Debug` says whether a
/// cookie is held and where it came from, never the value.
pub struct CookieHolder {
    held: Mutex<Option<Held>>,
}

impl std::fmt::Debug for CookieHolder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let held = self.lock();
        f.debug_struct("CookieHolder")
            .field("source", &held.as_ref().map(|h| h.source))
            .field("rotated", &held.as_ref().is_some_and(|h| h.warned))
            .finish()
    }
}

struct Held {
    original: [u8; 32],
    current: String,
    source: CookieSource,
    warned: bool,
}

fn strip(raw: &str) -> &str {
    raw.strip_prefix(".ROBLOSECURITY=").unwrap_or(raw)
}

fn hash(value: &str) -> [u8; 32] {
    *blake3::hash(value.as_bytes()).as_bytes()
}

impl CookieHolder {
    pub const fn new() -> Self {
        Self {
            held: Mutex::new(None),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Held>> {
        // A panic while holding the lock leaves the data as consistent as it
        // was: every write is a single assignment.
        self.held.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hold `raw` as the run's cookie. Holding the value already held keeps
    /// any rotation it went through; another value starts over. An empty
    /// value is not held.
    pub fn hold(&self, raw: &str, source: CookieSource) {
        let value = strip(raw);
        if value.trim().is_empty() {
            return;
        }
        let original = hash(value);
        let mut held = self.lock();
        if held.as_ref().is_some_and(|h| h.original == original) {
            return;
        }
        *held = Some(Held {
            original,
            current: value.to_string(),
            source,
            warned: false,
        });
    }

    /// The `Cookie:` header value for `raw`: the rotated value when `raw` is
    /// the held cookie, before or after a rotation, and `raw` itself
    /// otherwise. Users paste the value with or without the
    /// `.ROBLOSECURITY=` prefix; the header always has it once.
    pub fn header(&self, raw: &str) -> String {
        let value = strip(raw);
        let held = self.lock();
        let current = match held.as_ref() {
            Some(h) if h.original == hash(value) || h.current == value => h.current.as_str(),
            _ => value,
        };
        format!("{NAME}={current}")
    }

    /// Take a rotated cookie from a response's headers, if it carries one.
    ///
    /// Returns the warning to print the first time the held cookie rotates,
    /// and `None` every other time. Nothing happens when no cookie is held,
    /// when `url` is not a host the cookie is sent to (a Roblox host, or a
    /// loopback address for a local server), or when the `Set-Cookie`
    /// deletes the cookie rather than replacing it.
    pub fn observe(&self, url: &Url, headers: &HeaderMap) -> Option<&'static str> {
        if !accepts_cookie_from(url) {
            return None;
        }
        let rotated = headers
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(rotated_value)
            .next_back()?;
        let mut held = self.lock();
        let held = held.as_mut()?;
        if held.current == rotated {
            return None;
        }
        held.current = rotated.to_string();
        if held.warned {
            return None;
        }
        held.warned = true;
        Some(match held.source {
            CookieSource::Explicit => ROTATED_EXPLICIT,
            CookieSource::Studio => ROTATED_STUDIO,
        })
    }
}

impl Default for CookieHolder {
    fn default() -> Self {
        Self::new()
    }
}

/// Whether a `Set-Cookie` from `url` may replace the cookie: only from a host
/// the cookie is sent to, as a browser would decide. Another host could
/// otherwise swap in a session of its own choosing for the rest of the run.
fn accepts_cookie_from(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return ip.is_loopback();
    }
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host == "roblox.com" || host.ends_with(".roblox.com") || host == "localhost"
}

/// The new value in one `Set-Cookie` header, when it sets `.ROBLOSECURITY`
/// to something. An empty value or a `Max-Age` of zero or less deletes the
/// cookie, which a run has no use for: it keeps the value it has.
fn rotated_value(set_cookie: &str) -> Option<&str> {
    let mut parts = set_cookie.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    if name.trim() != NAME {
        return None;
    }
    let value = value.trim().trim_matches('"');
    if value.is_empty() {
        return None;
    }
    let deletes = parts.any(|attr| {
        attr.split_once('=').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("max-age")
                && v.trim().parse::<i64>().is_ok_and(|n| n <= 0)
        })
    });
    (!deletes).then_some(value)
}

/// The run's holder.
static HOLDER: CookieHolder = CookieHolder::new();

/// Hold `raw` as this run's cookie. Cookie resolution calls it, so a tool
/// that resolves its cookie through rbx-core needs no call of its own.
pub fn hold(raw: &str, source: CookieSource) {
    HOLDER.hold(raw, source);
}

/// The `Cookie:` header value to send for `raw`, rotation applied. Build it
/// per attempt, inside a retry closure, so a retry sent after a rotation
/// carries the new value.
pub fn header(raw: &str) -> String {
    HOLDER.header(raw)
}

/// Take a rotated cookie from `response`, warning on stderr the first time.
/// Call it on every response to a request that carried the cookie and did
/// not go through the retry functions, `api::send_with_csrf` or the session
/// check, which call it themselves.
pub fn observe(response: &Response) {
    observe_headers(response.url(), response.headers());
}

/// [`observe`] from a URL and headers, for a caller that has no `Response`.
pub fn observe_headers(url: &Url, headers: &HeaderMap) {
    if let Some(warning) = HOLDER.observe(url, headers) {
        eprintln!("warning: {warning}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    fn roblox() -> Url {
        Url::parse("https://develop.roblox.com/v2/places/1").unwrap()
    }

    fn set_cookie(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append(SET_COOKIE, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    const ROTATION: &str =
        ".ROBLOSECURITY=NEW; domain=.roblox.com; expires=Fri, 01 Jan 2027 00:00:00 GMT; path=/; secure; HttpOnly";

    #[test]
    fn a_header_has_the_prefix_once_whatever_was_pasted() {
        let h = CookieHolder::new();
        assert_eq!(h.header("ABC"), ".ROBLOSECURITY=ABC");
        assert_eq!(h.header(".ROBLOSECURITY=ABC"), ".ROBLOSECURITY=ABC");
    }

    #[test]
    fn a_rotation_is_sent_from_then_on_and_warns_once() {
        let h = CookieHolder::new();
        h.hold(".ROBLOSECURITY=OLD", CookieSource::Explicit);
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");

        assert_eq!(
            h.observe(&roblox(), &set_cookie(&[ROTATION])),
            Some(ROTATED_EXPLICIT)
        );
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=NEW");
        assert_eq!(h.header(".ROBLOSECURITY=OLD"), ".ROBLOSECURITY=NEW");
        assert_eq!(h.header("NEW"), ".ROBLOSECURITY=NEW");

        let again = ".ROBLOSECURITY=NEWER; path=/";
        assert_eq!(
            h.observe(&roblox(), &set_cookie(&[again])),
            None,
            "one warning per run"
        );
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=NEWER");
    }

    #[test]
    fn the_warning_names_what_the_source_needs() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Studio);
        let warning = h.observe(&roblox(), &set_cookie(&[ROTATION])).unwrap();
        assert_eq!(warning, ROTATED_STUDIO);
        assert!(ROTATED_EXPLICIT.contains("RBX_COOKIE"));
        assert!(!ROTATED_STUDIO.contains("RBX_COOKIE"));
        for w in [ROTATED_EXPLICIT, ROTATED_STUDIO] {
            assert!(!w.contains("NEW") && !w.contains("OLD"));
        }
    }

    #[test]
    fn the_same_value_sent_back_is_no_rotation() {
        let h = CookieHolder::new();
        h.hold("SAME", CookieSource::Explicit);
        assert_eq!(
            h.observe(&roblox(), &set_cookie(&[".ROBLOSECURITY=SAME; path=/"])),
            None
        );
        // Still free to warn about a real rotation later.
        assert!(h.observe(&roblox(), &set_cookie(&[ROTATION])).is_some());
    }

    #[test]
    fn another_cookie_a_deletion_or_another_host_changes_nothing() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Explicit);
        let ignored = [
            "rbx-ip2=1; path=/",
            ".ROBLOSECURITY=; expires=Thu, 01 Jan 1970 00:00:00 GMT",
            ".ROBLOSECURITY=GONE; Max-Age=0",
            ".ROBLOSECURITYX=NO; path=/",
        ];
        for v in ignored {
            assert_eq!(h.observe(&roblox(), &set_cookie(&[v])), None, "{v}");
        }
        for host in [
            "https://roblox.com.evil.test/",
            "https://notroblox.com/",
            "http://10.0.0.1/",
        ] {
            let url = Url::parse(host).unwrap();
            assert_eq!(h.observe(&url, &set_cookie(&[ROTATION])), None, "{host}");
        }
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");
    }

    #[test]
    fn a_local_server_and_the_bare_domain_are_accepted() {
        for host in [
            "http://127.0.0.1:4000/",
            "http://localhost/",
            "https://roblox.com/",
            "http://[::1]/",
        ] {
            assert!(accepts_cookie_from(&Url::parse(host).unwrap()), "{host}");
        }
    }

    #[test]
    fn nothing_held_means_nothing_to_rotate() {
        let h = CookieHolder::new();
        assert_eq!(h.observe(&roblox(), &set_cookie(&[ROTATION])), None);
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");
        h.hold("  ", CookieSource::Explicit);
        assert_eq!(h.observe(&roblox(), &set_cookie(&[ROTATION])), None);
    }

    #[test]
    fn holding_the_same_cookie_again_keeps_its_rotation() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Explicit);
        h.observe(&roblox(), &set_cookie(&[ROTATION]));
        h.hold(".ROBLOSECURITY=OLD", CookieSource::Explicit);
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=NEW");

        h.hold("OTHER", CookieSource::Explicit);
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");
        assert_eq!(h.header("OTHER"), ".ROBLOSECURITY=OTHER");
    }

    #[test]
    fn debug_never_shows_a_value() {
        let h = CookieHolder::new();
        h.hold("OLD-SECRET", CookieSource::Explicit);
        h.observe(
            &roblox(),
            &set_cookie(&[".ROBLOSECURITY=NEW-SECRET; path=/"]),
        );
        let shown = format!("{h:?}");
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(
            shown.contains("Explicit") && shown.contains("rotated: true"),
            "{shown}"
        );
    }

    #[test]
    fn the_last_rotation_in_one_response_wins() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Explicit);
        h.observe(
            &roblox(),
            &set_cookie(&[
                ".ROBLOSECURITY=FIRST; path=/",
                "rbx-ip2=1",
                ".ROBLOSECURITY=SECOND; path=/",
            ]),
        );
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=SECOND");
    }
}
