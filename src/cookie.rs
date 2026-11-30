//! The `.ROBLOSECURITY` cookie of a run, kept current when Roblox rotates it.
//!
//! Roblox may answer any cookie request with a `Set-Cookie: .ROBLOSECURITY=...`
//! that replaces the value sent, and a client that keeps sending the old one
//! can be refused later in the same run. So the run holds one cookie here:
//! [`hold`] registers the value resolution produced, every request builds its
//! `Cookie:` header with [`header`] (which `session::cookie_header` calls), and
//! every cookie request is sent with [`send`], which takes a rotated value from
//! the answer. `api::send_with_csrf`, `api::execute_create_with_retry_policy`
//! and the session check send through it themselves. A request built inside
//! an `api::execute_with_retry` closure calls [`send`] in that closure.
//!
//! A rotation is taken only from the answer to a request that carried the
//! held cookie, from a Roblox host or a loopback address. Anything else could
//! swap in a session of its own choosing for the rest of the run.
//!
//! One cookie per run: holding another value replaces the one held. Two
//! requests in flight with the same value can each be answered with a
//! different rotation, and the answer read last wins; Roblox has given no sign
//! that either is then refused.
//!
//! The values live in memory for the run and go nowhere else: never printed,
//! logged, or written back to where the cookie came from (the Studio credential
//! store belongs to Studio). What is printed, once, is a warning that the
//! stored cookie was rotated and will stop working.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::header::{HeaderMap, COOKIE, SET_COOKIE};
use reqwest::{Client, Request, RequestBuilder, Response, Url};

const NAME: &str = ".ROBLOSECURITY";

/// Where the run's cookie came from, which decides what the warning says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieSource {
    /// `--cookie` or `RBX_COOKIE`: the user stored it and has to refresh it.
    Explicit,
    /// The signed-in Roblox Studio.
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
     one. The cookie read from Roblox Studio may expire: if requests start failing, sign in to \
     Roblox Studio again.";

/// One run's cookie: the value it started with and the one to send now.
///
/// The starting value is kept as a hash, enough to recognise it when a caller
/// still holding it asks for a header. The value to send now is kept as it
/// is, in memory, for the run. Its `Debug` says whether a cookie is held and
/// where it came from, never a value.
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

impl Held {
    fn is(&self, value: &str) -> bool {
        self.original == hash(value) || self.current == value
    }
}

/// The bare cookie value out of what a user passed.
///
/// Users paste the value alone, `.ROBLOSECURITY=<value>`, or a whole `Cookie`
/// header copied from a browser (`a=b; .ROBLOSECURITY=<value>`). When some
/// `;`-separated pair is named `.ROBLOSECURITY` (any case, spaces around it
/// allowed), its value is the cookie; otherwise the whole input, trimmed, is.
pub(crate) fn strip(raw: &str) -> &str {
    raw.split(';')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case(NAME))
        .map(|(_, value)| value)
        .unwrap_or(raw)
        .trim()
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

    /// Stop holding a cookie: later headers are built from what callers pass.
    pub fn release(&self) {
        *self.lock() = None;
    }

    /// The `Cookie:` header value for `raw`: the rotated value when `raw` is
    /// the held cookie, before or after a rotation, and `raw` itself
    /// otherwise. Users paste the value with or without the
    /// `.ROBLOSECURITY=` prefix; the header always has it once.
    pub fn header(&self, raw: &str) -> String {
        let value = strip(raw);
        let held = self.lock();
        let current = match held.as_ref() {
            Some(h) if h.is(value) => h.current.as_str(),
            _ => value,
        };
        format!("{NAME}={current}")
    }

    /// Take a rotated cookie from the answer to a request that sent `sent`
    /// (the `.ROBLOSECURITY` value it carried).
    ///
    /// Returns the warning to print the first time the held cookie rotates,
    /// and `None` every other time. Nothing happens when no cookie is held,
    /// when `sent` is neither the held cookie nor its current value, when
    /// `url` is not a host the cookie is sent to (a Roblox host, or a loopback
    /// address for a local server), or when the `Set-Cookie` deletes the
    /// cookie rather than replacing it.
    pub fn observe(&self, url: &Url, headers: &HeaderMap, sent: &str) -> Option<&'static str> {
        if !accepts_cookie_from(url) {
            return None;
        }
        let now = unix_now();
        let rotated = headers
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|v| rotated_value(v, now))
            .next_back()?;
        let mut held = self.lock();
        let held = held.as_mut()?;
        if !held.is(strip(sent)) || held.current == rotated {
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
/// the cookie is sent to, as a browser would decide.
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

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The new value in one `Set-Cookie` header, when it sets `.ROBLOSECURITY`
/// to something that lasts. An empty value deletes the cookie, and so does a
/// `Max-Age` of zero or less or, with no `Max-Age`, an `Expires` in the past
/// (`now`, in Unix seconds): a run has no use for those and keeps the value it
/// has. An `Expires` that cannot be read is ignored, as RFC 6265 says.
fn rotated_value(set_cookie: &str, now: i64) -> Option<&str> {
    let mut parts = set_cookie.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    if name.trim() != NAME {
        return None;
    }
    let value = value.trim().trim_matches('"');
    if value.is_empty() {
        return None;
    }
    let mut max_age = None;
    let mut expires = None;
    for attr in parts {
        let Some((k, v)) = attr.split_once('=') else {
            continue;
        };
        let k = k.trim();
        if k.eq_ignore_ascii_case("max-age") {
            max_age = v.trim().parse::<i64>().ok().or(max_age);
        } else if k.eq_ignore_ascii_case("expires") {
            expires = cookie_date(v).or(expires);
        }
    }
    let deletes = match (max_age, expires) {
        (Some(age), _) => age <= 0,
        (None, Some(at)) => at <= now,
        (None, None) => false,
    };
    (!deletes).then_some(value)
}

/// Read a cookie date (RFC 6265 section 5.1.1) into Unix seconds.
///
/// Lenient as the RFC asks: the tokens can come in any order and with any
/// delimiters, so `Thu, 01 Jan 1970 00:00:00 GMT`, the older
/// `Thursday, 01-Jan-70 00:00:00 GMT` and `Thu, 01 Jan 1970 00:00:00GMT` all
/// read.
fn cookie_date(text: &str) -> Option<i64> {
    let (mut time, mut day, mut month, mut year) = (None, None, None, None);
    for token in text
        .split(|c: char| !c.is_ascii_alphanumeric() && c != ':')
        .filter(|t| !t.is_empty())
    {
        if time.is_none() && token.contains(':') {
            // The RFC lets anything that is not a digit follow the time, so
            // `00:00:00GMT` arrives as one token: read only its leading
            // digits and colons.
            let hms_text = token
                .split(|c: char| !c.is_ascii_digit() && c != ':')
                .next()
                .unwrap_or_default();
            let mut hms = hms_text.split(':').map(|n| n.parse::<i64>().ok());
            if let (Some(Some(h)), Some(Some(m)), Some(Some(s)), None) =
                (hms.next(), hms.next(), hms.next(), hms.next())
            {
                time = Some(h * 3600 + m * 60 + s);
                continue;
            }
        }
        let digits = token.bytes().all(|b| b.is_ascii_digit());
        if day.is_none() && digits && token.len() <= 2 {
            day = token.parse::<i64>().ok();
        } else if month.is_none() && token.len() >= 3 {
            const MONTHS: [&str; 12] = [
                "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
            ];
            let head = token[..3].to_ascii_lowercase();
            if let Some(i) = MONTHS.iter().position(|m| *m == head) {
                month = Some(i as i64 + 1);
                continue;
            }
            if year.is_none() && digits && token.len() == 4 {
                year = token.parse::<i64>().ok();
            }
        } else if year.is_none() && digits && (2..=4).contains(&token.len()) {
            year = token.parse::<i64>().ok();
        }
    }
    let mut year = year?;
    if (70..=99).contains(&year) {
        year += 1900;
    } else if (0..=69).contains(&year) {
        year += 2000;
    }
    let (day, month, time) = (day?, month?, time?);
    if !(1..=31).contains(&day) || year < 1601 {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + time)
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The `.ROBLOSECURITY` value a request's `Cookie` headers carry.
fn sent_value(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| {
            v.split(';')
                .filter_map(|pair| pair.split_once('='))
                .any(|(name, _)| name.trim().eq_ignore_ascii_case(NAME))
        })
        .map(|v| strip(v).to_string())
}

/// The run's holder.
static HOLDER: CookieHolder = CookieHolder::new();

/// Hold `raw` as this run's cookie. Cookie resolution calls it, so a tool
/// that resolves its cookie through rbx-core needs no call of its own.
pub fn hold(raw: &str, source: CookieSource) {
    HOLDER.hold(raw, source);
}

/// Stop holding the run's cookie. For a test that held one, so the tests
/// after it start from nothing.
///
/// Test support only, hidden from the docs: a tool never needs it.
#[doc(hidden)]
pub fn release() {
    HOLDER.release();
}

/// Serialises the tests of one binary that hold the run's cookie, and
/// releases it when dropped. Take it with [`test_lock`].
///
/// The holder is process-wide and `cargo test` runs a binary's tests in
/// parallel, so a test that holds `A` while another holds `B` would see its
/// cookie replaced halfway. Every test that holds a cookie, directly or
/// through `env::resolve_cookie`, takes the lock first.
///
/// Test support only, hidden from the docs. Public because the tests of the
/// tools built on rbx-core take it too.
#[doc(hidden)]
#[must_use = "the lock is released as soon as the guard is dropped"]
pub struct TestLock {
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Drop for TestLock {
    fn drop(&mut self) {
        HOLDER.release();
    }
}

impl std::fmt::Debug for TestLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestLock")
    }
}

static TEST_LOCK: Mutex<()> = Mutex::new(());

/// Take the [`TestLock`]: wait for any other test holding a cookie, start
/// from no cookie held, and release it again when the guard is dropped.
///
/// Test support only, hidden from the docs.
#[doc(hidden)]
pub fn test_lock() -> TestLock {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    HOLDER.release();
    TestLock { _guard: guard }
}

/// The `Cookie:` header value to send for `raw`, rotation applied. Build it
/// per attempt, inside a retry closure, so a retry sent after a rotation
/// carries the new value.
pub fn header(raw: &str) -> String {
    HOLDER.header(raw)
}

/// Send `request`, and when it carried the held cookie, take a rotated value
/// from the answer, warning on stderr the first time. A request with no
/// cookie, or another one, is sent as `RequestBuilder::send` would.
pub async fn send(request: RequestBuilder) -> reqwest::Result<Response> {
    let (client, request) = request.build_split();
    execute(&client, request?).await
}

/// [`send`] for a request already built.
pub async fn execute(client: &Client, request: Request) -> reqwest::Result<Response> {
    let sent = sent_value(request.headers());
    let response = client.execute(request).await?;
    if let Some(sent) = sent {
        if let Some(warning) = HOLDER.observe(response.url(), response.headers(), &sent) {
            eprintln!("warning: {warning}");
        }
    }
    Ok(response)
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
        ".ROBLOSECURITY=NEW; domain=.roblox.com; expires=Fri, 01 Jan 2100 00:00:00 GMT; path=/; secure; HttpOnly";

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
            h.observe(&roblox(), &set_cookie(&[ROTATION]), "OLD"),
            Some(ROTATED_EXPLICIT)
        );
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=NEW");
        assert_eq!(h.header(".ROBLOSECURITY=OLD"), ".ROBLOSECURITY=NEW");
        assert_eq!(h.header("NEW"), ".ROBLOSECURITY=NEW");

        let again = ".ROBLOSECURITY=NEWER; path=/";
        assert_eq!(
            h.observe(&roblox(), &set_cookie(&[again]), "NEW"),
            None,
            "one warning per run"
        );
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=NEWER");
    }

    #[test]
    fn a_request_that_did_not_carry_the_held_cookie_rotates_nothing() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Explicit);
        for sent in ["", "SOMEONE-ELSE"] {
            assert_eq!(h.observe(&roblox(), &set_cookie(&[ROTATION]), sent), None);
        }
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");
        // The prefixed form of the held value is the held value.
        assert!(h
            .observe(&roblox(), &set_cookie(&[ROTATION]), ".ROBLOSECURITY=OLD")
            .is_some());
    }

    #[test]
    fn the_warning_names_what_the_source_needs() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Studio);
        let warning = h
            .observe(&roblox(), &set_cookie(&[ROTATION]), "OLD")
            .unwrap();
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
            h.observe(
                &roblox(),
                &set_cookie(&[".ROBLOSECURITY=SAME; path=/"]),
                "SAME"
            ),
            None
        );
        // Still free to warn about a real rotation later.
        assert!(h
            .observe(&roblox(), &set_cookie(&[ROTATION]), "SAME")
            .is_some());
    }

    #[test]
    fn another_cookie_a_deletion_or_another_host_changes_nothing() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Explicit);
        let ignored = [
            "rbx-ip2=1; path=/",
            ".ROBLOSECURITY=; expires=Thu, 01 Jan 1970 00:00:00 GMT",
            ".ROBLOSECURITY=deleted; expires=Thu, 01 Jan 1970 00:00:00 GMT; path=/",
            ".ROBLOSECURITY=deleted; expires=Thursday, 01-Jan-70 00:00:01 GMT",
            ".ROBLOSECURITY=GONE; Max-Age=0",
            ".ROBLOSECURITY=GONE; expires=Fri, 01 Jan 2100 00:00:00 GMT; Max-Age=-1",
            ".ROBLOSECURITYX=NO; path=/",
        ];
        for v in ignored {
            assert_eq!(h.observe(&roblox(), &set_cookie(&[v]), "OLD"), None, "{v}");
        }
        for host in [
            "https://roblox.com.evil.test/",
            "https://notroblox.com/",
            "http://10.0.0.1/",
        ] {
            let url = Url::parse(host).unwrap();
            assert_eq!(
                h.observe(&url, &set_cookie(&[ROTATION]), "OLD"),
                None,
                "{host}"
            );
        }
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");
    }

    #[test]
    fn max_age_wins_over_a_past_expires_and_a_bad_date_is_ignored() {
        let now = unix_now();
        let kept = [
            ".ROBLOSECURITY=V; expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=3600",
            ".ROBLOSECURITY=V; expires=not a date",
            ".ROBLOSECURITY=V; expires=Fri, 01 Jan 2100 00:00:00 GMT",
        ];
        for v in kept {
            assert_eq!(rotated_value(v, now), Some("V"), "{v}");
        }
    }

    #[test]
    fn cookie_dates_read_in_both_common_spellings() {
        assert_eq!(cookie_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(cookie_date("Thursday, 01-Jan-70 00:00:01 GMT"), Some(1));
        assert_eq!(
            cookie_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        assert_eq!(
            cookie_date("Fri, 01 Jan 2100 00:00:00 GMT"),
            Some(4_102_444_800)
        );
        assert_eq!(cookie_date("tomorrow"), None);
    }

    #[test]
    fn a_time_glued_to_its_zone_still_reads_and_still_deletes() {
        assert_eq!(cookie_date("Thu, 01 Jan 1970 00:00:00GMT"), Some(0));
        assert_eq!(
            cookie_date("Sun, 06 Nov 1994 08:49:37GMT"),
            Some(784_111_777)
        );
        let now = unix_now();
        assert_eq!(
            rotated_value(
                ".ROBLOSECURITY=deleted; expires=Thu, 01 Jan 1970 00:00:00GMT",
                now
            ),
            None
        );
        assert_eq!(
            rotated_value(
                ".ROBLOSECURITY=V; expires=Fri, 01 Jan 2100 00:00:00GMT",
                now
            ),
            Some("V")
        );
    }

    #[test]
    fn a_pasted_value_a_prefixed_one_and_a_whole_header_give_the_same_cookie() {
        for raw in [
            "VALUE",
            " VALUE ",
            ".ROBLOSECURITY=VALUE",
            ".roblosecurity = VALUE",
            "rbx-ip2=1; .ROBLOSECURITY=VALUE; other=2",
        ] {
            assert_eq!(strip(raw), "VALUE", "{raw}");
            assert_eq!(
                CookieHolder::new().header(raw),
                ".ROBLOSECURITY=VALUE",
                "{raw}"
            );
        }
        // A value with an `=` in it and no `.ROBLOSECURITY` pair is kept whole.
        assert_eq!(strip("abc=="), "abc==");
    }

    #[test]
    fn the_sent_value_is_read_out_of_the_cookie_header() {
        let mut h = HeaderMap::new();
        h.append(
            COOKIE,
            HeaderValue::from_static("rbx-ip2=1; .ROBLOSECURITY=VALUE; other=2"),
        );
        assert_eq!(sent_value(&h).as_deref(), Some("VALUE"));
        assert_eq!(sent_value(&HeaderMap::new()), None);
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
        assert_eq!(h.observe(&roblox(), &set_cookie(&[ROTATION]), "OLD"), None);
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");
        h.hold("  ", CookieSource::Explicit);
        assert_eq!(h.observe(&roblox(), &set_cookie(&[ROTATION]), "  "), None);
    }

    #[test]
    fn holding_the_same_cookie_again_keeps_its_rotation_and_release_forgets_it() {
        let h = CookieHolder::new();
        h.hold("OLD", CookieSource::Explicit);
        h.observe(&roblox(), &set_cookie(&[ROTATION]), "OLD");
        h.hold(".ROBLOSECURITY=OLD", CookieSource::Explicit);
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=NEW");

        h.hold("OTHER", CookieSource::Explicit);
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=OLD");
        assert_eq!(h.header("OTHER"), ".ROBLOSECURITY=OTHER");

        h.observe(&roblox(), &set_cookie(&[ROTATION]), "OTHER");
        h.release();
        assert_eq!(h.header("OTHER"), ".ROBLOSECURITY=OTHER");
    }

    #[test]
    fn debug_never_shows_a_value() {
        let h = CookieHolder::new();
        h.hold("OLD-SECRET", CookieSource::Explicit);
        h.observe(
            &roblox(),
            &set_cookie(&[".ROBLOSECURITY=NEW-SECRET; path=/"]),
            "OLD-SECRET",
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
            "OLD",
        );
        assert_eq!(h.header("OLD"), ".ROBLOSECURITY=SECOND");
    }
}
