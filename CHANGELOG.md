# Changelog

## [Unreleased]

## [0.5.2] - 2026-11-30

### Added

- `env::cookie_refused(explicit)` and `GlobalFlags::cookie_refused()` say whether `--cookie` / `RBX_COOKIE` is set and empty, the explicit "no cookie". A tool that needs a cookie and resolves none asks it to pick `session::EMPTY_COOKIE` over its usual "sign in to Studio" error.

### Fixed

- An empty or blank `RBX_COOKIE=` (or `--cookie ""`, or a bare `.ROBLOSECURITY=`) resolves to no cookie. `resolve_cookie` returned it as `Some("")`, which a tool could send as a `.ROBLOSECURITY=` header with no value. It still stops the chain before the Studio lookup, as documented, even with `--auto-cookie`.
- `session::EMPTY_COOKIE` no longer speaks of writing fields, and says that the empty value keeps a signed-in Studio out. The session check treats a bare `.ROBLOSECURITY=` as empty too.

## [0.5.1] - 2026-11-30

### Added

- `api::present_api_key(key)` gives the key a `GlobalFlags`-style option really carries: `None` when none was passed, and also when the value is empty or only whitespace. A tool that picks a backend by whether a key is present asks it instead of `is_some()`.

### Changed

- `cookie::release`, `cookie::test_lock` and `cookie::TestLock` are hidden from the docs. They stay public, for the tests of the tools built on rbx-core, and are test support only.

### Fixed

- `api::require_api_key` treats an empty or whitespace key as no key. `RBX_API_KEY=` set without a value now gives the "API key required" error instead of a request sent with an empty `x-api-key`, which Roblox refused with a 401.
- `universe::root_place_id` and `universe::list_places` build their `Cookie` header with `cookie::header` and send with `cookie::send`, like every other cookie request. A pasted value goes out with its `.ROBLOSECURITY=` prefix, the held cookie's rotation is applied, and a rotation in their answer is followed.
- A `Set-Cookie` whose `Expires` glues the time to the zone (`00:00:00GMT`, which RFC 6265 allows) is read. A deletion written that way was taken for a rotation.
- rbx-core's own `env::resolve_cookie` tests take the cookie test lock, so they no longer race the other tests that hold a cookie.

## [0.5.0] - 2026-11-30

### Added

- `cookie::send(request)` sends a request and, when it carried the held cookie, takes a rotated value from the answer. `cookie::execute(client, request)` does the same for a request already built. A request built inside an `api::execute_with_retry` closure is sent with `cookie::send` in that closure, so the retry after a rotation carries the new value.
- `cookie::release()` stops holding the run's cookie, and `cookie::test_lock()` serialises the tests of one binary that hold a cookie and releases it when dropped: the holder is process-wide and `cargo test` runs tests in parallel.

### Changed

- Breaking: `cookie::observe` and `cookie::observe_headers` are gone, replaced by `cookie::send`. They took a rotation from any answer of a Roblox host, including one to a request that carried no cookie or another one. A rotation is now taken only from the answer to a request that sent the held cookie, before or after its rotation. `CookieHolder::observe` takes the value that was sent.
- The retry functions no longer read a rotation from every answer: they cannot see the request. `api::send_with_csrf`, `api::execute_create_with_retry_policy` and the session check send through `cookie::execute` and still do.
- A cookie passed as a whole `Cookie` header (`a=b; .ROBLOSECURITY=<value>`), or with the name in another case or spaced out, is reduced to its `.ROBLOSECURITY` value instead of gaining a second prefix.
- The warning for a cookie read from Roblox Studio no longer says that Studio renews its own session, which is not verified: it says the cookie may expire, and to sign in to Studio again if requests start failing.

### Fixed

- A `Set-Cookie` that deletes `.ROBLOSECURITY` with an `Expires` in the past (`.ROBLOSECURITY=deleted; expires=Thu, 01 Jan 1970 00:00:00 GMT`) is no longer taken for a rotation. `Max-Age` wins when both are there, and an `Expires` that cannot be read is ignored, as RFC 6265 says.
- The docs of `CookieHolder` say that the current value is kept as it is, in memory, for the run: only the starting value is kept as a hash. They also name the one-cookie limit and what happens when two requests in flight are answered with different rotations.

## [0.4.0] - 2026-11-30

### Added

- `cookie`: the run's `.ROBLOSECURITY` cookie, kept current when Roblox rotates it. Roblox may answer a request with a `Set-Cookie: .ROBLOSECURITY=...` (announced for 2026-05-01), and a client that keeps sending the old value can be refused later. Cookie resolution (`env::resolve_cookie`, so `GlobalFlags::resolve_cookie` too) holds the value it returns, `session::cookie_header` builds the header from the held value, rotation applied, and `cookie::observe` takes a rotated value from a response. The retry functions, `api::send_with_csrf` and the session check observe every response themselves, so a tool that builds its `Cookie` header with `session::cookie_header` inside its request closure sends the new value from the next request on. A tool that sends a cookie request with a bare `send()` calls `cookie::observe` on the response. The first rotation of a run prints one warning on stderr: a cookie from `--cookie` or `RBX_COOKIE` will expire and has to be replaced, and one read from Roblox Studio is renewed by Studio. The value itself is never printed, logged, or written anywhere, Studio's credential store included. A `Set-Cookie` is taken only from a Roblox host or a loopback address, and one that deletes the cookie (empty value, `Max-Age` of zero) is ignored.

### Changed

- `session::cookie_header` returns the rotated value when the raw value passed is the run's held cookie, before or after its rotation. Any other value is formatted as before.

## [0.3.0] - 2026-11-30

### Changed

- Breaking: reqwest moves from 0.12 to 0.13. Every reqwest type in the API is now the 0.13 one: the `reqwest::Client` that `api::build_client` and `api::build_client_with_user_agent` return, the `RequestBuilder` and `Response` that `api::send_with_csrf` and the retry functions take and give back, and the `StatusCode` of `api::ApiError`, `api::Refusal`, `api::api_status`, `api::is_api_status` and `api::roblox_error`. A dependent moves to reqwest 0.13 with this release, or ends up with two reqwest crates whose types do not mix. TLS is still rustls over the OS trust store, now checked by the OS verifier (`rustls-platform-verifier`) rather than with the roots read out of the store, and the crypto provider is aws-lc-rs rather than ring, which is what reqwest 0.13 builds rustls with. The proxy still comes from the environment variables only: reqwest's `system-proxy` feature stays off. The OS verifier also checks revocation where the OS does (Windows asks for the end certificate's revocation status, macOS may fetch OCSP or CRL data), so a network that blocks those endpoints can slow a handshake down. On Linux an empty CA store now fails when the client is built, with a message that names the ca-certificates package, instead of on the first request. On x86_64 Windows, aws-lc-sys links its prebuilt NASM objects (`prebuilt-nasm`), so no NASM install is needed.
- Breaking: toml moves from 0.8 to 1. `lockfile::LockfileMigration::apply` takes the toml 1 `toml::Value`, so a migration step is written against toml 1. A lockfile and `rbxplace.toml` are still read as whole documents: toml 1 parses a bare `toml::Value` as a single value, so both are now parsed as a `toml::Table`. toml 1 reads TOML 1.1, which accepts a little more than 1.0 (newlines and a trailing comma in inline tables, `\e`, times without seconds): a file that uses it does not load in a tool still on rbx-core 0.2.
- Breaking, with the `schema` feature only: schemars moves from 0.8 to 1, and the `JsonSchema` impls of `Owner`, `OwnerType`, `PlacesFile`, `PlacesCodegen` and `Environment` are those of schemars 1. A dependent that generates schemas from these types moves to schemars 1.

## [0.2.0] - 2026-11-11

### Added

- `GlobalFlags` implements `Default`: what a run with no flag and no environment variable parses to, `rbxplace.toml` for `--places` and every other field unset. A dependent that builds the struct by hand, in a test or for a command that does not parse it, can write `GlobalFlags { env: Some(..), ..Default::default() }`, and a field added to the struct then no longer breaks that literal.
- `api::get_without_credentials(url)` sends a GET with no credential and follows every redirect, to another origin included, for a download from the address an API answered with, such as a CDN. It uses a client of its own that follows no redirect, and counts the hops itself: ten redirects at most, so eleven requests. A redirect from https to http is refused. The response that ends the chain comes back whatever its status, and no error it returns names a URL, since a signed one is a working download link: a hop is named by its host.

### Changed

- The clients from `api::build_client` and `api::build_client_with_user_agent` follow a redirect only while it stays on the origin the request was sent to (scheme, host and port). The same host moving from http to https is a change of origin too: reqwest drops the `Cookie` on that hop, and a cookie request taken through it would be refused as if the session had expired. At a redirect to another origin they stop and hand back the 3xx, which the retry layer reports as an `ApiError` with that status. The body of such a 3xx is never kept, since it can name the target with its signature: the error says `redirected to <host>, which was not followed`, and so do a `Refusal` from `api::send_with_csrf` and the warning of a session check. reqwest's default policy, which they used, drops `Authorization` and `Cookie` on a redirect to another host and forwards every other header, so an Open Cloud endpoint that redirected elsewhere would have sent the `x-api-key` with it. A request with no credential that has to follow such a hop, a download from a CDN, goes through `api::get_without_credentials`. `build_client_with_user_agent` falls back to a `build_client` client when its builder fails, not to a client with reqwest's defaults.
- `api::download_asset` and `api::download_asset_from` no longer take a `reqwest::Client`: `download_asset(api_key, asset_id)` and `download_asset_from(api_key, asset_id, base)`. They send both requests with a client of their own that follows no redirect, and follow the redirects one hop at a time, so where the key goes no longer depends on the client a caller passes. The key goes with a redirect of the lookup only while it stays on the lookup's origin, and is dropped for the rest of the chain once a hop leaves it.
- `api::execute_create_with_retry_policy` takes a closure that builds the request, `|| client.post(&url).json(&body)`, as `api::send_with_csrf` does, instead of one that sends it: a closure written `|| async { Ok(builder.send().await?) }` becomes `|| builder`. Knowing the request's URL is what lets it see that the client followed a redirect, a `POST` answered with a 302 on its own origin and sent on as a `GET`. A failure after such a hop is a write that may have landed for `api::may_have_landed`, and so for `api::unconfirmed`, whatever its status: the request that failed is not the write. The error says so above the status.

### Fixed

- The `Debug` of `GlobalFlags` shows the API key and the cookie as `Some(<redacted>)` or `None`, so a `{:?}` of the flags in an error or a log no longer prints either credential. The `Debug` of `api::CsrfToken` no longer prints the token it holds. The `Debug` of `GlobalFlags` names every field without `..`, so a field added to the struct does not compile until its redaction is decided.
- `api::may_have_landed`, and so `api::unconfirmed`, count a redirect as a write that may have landed: a create that the shared clients' policy stopped at a redirect to another origin, or that a client's policy refused as an error (too many redirects), gets the caller's advice to check before running it again.
- `api::download_asset` and `api::download_asset_from` check the status of every hop. A CDN that does not answer with a success is an error that gives its status alone, instead of its body returned as the asset: an error page saved as an image and hashed into a lockfile. The download from the CDN carries no key and follows its redirects to another host. No error prints a CDN body, the body of a refusal from wherever the lookup was redirected, serde's text for an answer from there that does not parse (it quotes values out of the body), or the signed URL the delivery API answered with, including when that answer has no `location` to read, and the delivery answer's `Debug` shows its `location` as `<redacted>`.

## [0.1.4] - 2026-11-10

### Added

- `api::needs_scope` puts the scope a refused call needed on top of a 403, since Roblox answers `Scope not authorized` without naming it. Any other error passes through as it is.
- `newer`: the refusal a `sync` gives before it writes over a value changed on Roblox since the lockfile was written. `report` lists the values under their env and names both ways out (the pull, or `--overwrite-newer`), and `pull_hint_for` spells that pull for the run's target. `pull_hint_for` takes the caller's whole pull command, binary included, so the hint names the tool that is running. The name differs from the `pull_hint` that took a bare subcommand (`"meta"`), so a call written for that one fails to compile instead of printing a command with no binary in it. When `--overwrite-newer` was passed, the line that says what is replaced goes to stderr, so a `--json` document on stdout stays whole.

### Fixed

- `lockfile::write_private` removes a file it created when any step fails, not only the write: a filesystem that refuses the permission change, or a failed read, left an empty file behind, and an empty lockfile is refused for having no version where an absent one is the ordinary start. The file is removed only while it holds nothing but what the call wrote: one that another process opened and wrote to in the meantime is left in place, and the error says so. A write stopped by a reader holding the new file is still retried in that case, from the start.
- `lockfile::write_private` says so when the old content cannot be put back after a failed write: the error now reads that the file may be inconsistent, with the write's own error as its cause. That second failure was dropped, and the error read as if the file had been left as it was. A write stopped by a reader holding the file is still retried in that case, from the start.
- On Windows, `lockfile::write_private` runs `icacls` once per file per process, and again only for a file the write created, instead of on every write and every retry. A tool that saves once per key no longer starts a process per key. A file that was already there is still restricted on its first write, and so is one that `lockfile::write` replaced since. A file is known by its canonical path, so a relative name that comes to mean another file after a change of directory is not taken for the one restricted before.
- `lockfile::write` reads the age of a file beside the lockfile only when its name is that of a staged copy. It read the metadata of every file in the directory, on every write.
- `api::execute_create_with_retry_policy` retries a failure to connect, which sent nothing, as it retries a 429. A timeout once connected, and any other transport failure after the request left, still come back on the first occurrence, as a write that may have landed.
- `api::may_have_landed`, and so `api::unconfirmed`, no longer take an answer turned into an error on the caller's side for a write that may have landed: a status from `error_for_status` (a 5xx still counts), a redirect the client's policy refused, a body that could not be decoded.
- `api::ConfigsClient::publish`, `overwrite_draft` and `restore_revision` are sent once after a 5xx or a timeout, which may hide a write that went through, and the error then says to check the revisions, or read the draft back, before running the command again. They were resent like a read. A 429 and a failure to connect are still retried.
- The doc of `api::execute_json` says its retries cover the send and the status only: the body read after them is not retried.
- A long wait before a retry says what Roblox answered: `Rate limited by Roblox` after a 429, `Roblox answered 503 Service Unavailable, retrying` after a 5xx. Every wait called itself a rate limit, and so did the refusal to wait when the server asks for too long. A status with no standard name, such as the 520 or 522 of a CDN, prints as its code alone rather than `<unknown status code>`.
- Messages that every tool shows name none: a lockfile from a newer version says to update the tool that wrote it, not `rbx`, and the warning for an unknown `rbxplace.toml` key says it was ignored by this build of rbx-core, whose version it prints. It said `rbx` with rbx-core's version, which matches no `rbx` release. The crate and module docs no longer describe the crate as part of one binary.
- The doc of `api::execute_with_retry_policy` says which requests it is for: reads, and writes whose second arrival the caller accepts, such as a `DELETE`. It still resends only after a timeout or a failure to connect, never after a connection that dropped once the request arrived.
- The doc of `lockfile::write` names where a rename cannot happen and the write fails: a directory the user cannot create files in, and a lockfile bind-mounted on its own into a container.
- The doc of `lockfile::write_private` says that a process killed during the write, or before the file is cut to length, can leave new and old content mixed, as a power cut can.

## [0.1.3] - 2026-11-10

### Added

- `api::unconfirmed` attaches a caller's advice to a failed write that may still have been applied, and `api::may_have_landed` is the test it rests on: a 5xx, or a transport failure once the request has left. A refusal is an answer and a failure to connect sent nothing, so neither counts.

### Fixed

- `lockfile::write` replaces the file in one step: the content is staged in a sibling file, flushed, and renamed over it. A run that is killed partway, or a disk that fills, leaves the lockfile as it was. Writing in place truncated it first and could leave it empty, which reads as every id it tracked never having been created. A staged copy left by a killed run is removed by the next write.
- `lockfile::write_private` no longer empties the file before it writes. The content goes over the old one, the file is cut to length afterwards, and the old content is put back if a step fails, so a full disk leaves the file as it was. It is written in place on purpose: a staged copy would be a second file holding the secret, under a name the ignore rule for the first does not cover.

## [0.1.2] - 2026-11-09

### Added

- `THIRD-PARTY-NOTICES.md` carries the MIT notices of the Asphalt and Tarmac code that `alpha_bleed` adapts.

## [0.1.1] - 2026-11-08

### Fixed

- The hint after a missing scope names `rbx-apikey introspect` and `rbx-apikey resolve`. It still named `rbx apikey`, a subcommand that left rbx-deploy for a tool of its own.

## [0.1.0] - 2026-11-08

First release as a repository of its own. The crate lived inside the rbx-deploy workspace until now; its history came with it.

- Versioned on its own, at 0.1.0, and consumed by git tag instead of by the `main` branch of another repository.
- The two tests that walked the whole rbx-deploy workspace (binary names, environment variable names) stay with rbx-deploy.
