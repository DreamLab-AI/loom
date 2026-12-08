//! The caller guard — the middleware half of [`crate::access`].
//!
//! Two layers, because the two questions are asked in different places:
//!
//! - [`require_caller`] wraps the whole router. It answers "who is this?",
//!   lets `GET /health` through unasked, and attaches the [`Caller`] to the
//!   request. No known token: 401 with `WWW-Authenticate: Bearer`.
//! - [`require_attest_scope`] wraps only `POST /loom/attest`. It answers "may
//!   they write the ledger?" from the attached caller. Wrong scope: 403.
//!
//! The scope check hangs on the route itself rather than on a path compared
//! as text, so it cannot drift from what the router actually mounts.

use axum::extract::{Request, State};
use axum::http::header::{AUTHORIZATION, WWW_AUTHENTICATE};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;

use crate::access::CallerPolicy;
#[cfg(feature = "attest")]
use crate::access::{Caller, Scope};
use crate::state::AppState;

/// The one route that never asks for a token: a liveness probe has none.
const OPEN_PATH: &str = "/health";

/// Identify the caller, or refuse.
pub(super) async fn require_caller(
    State(st): State<AppState>,
    mut request: Request,
    next: Next,
) -> Response {
    let tokens = match &st.callers {
        CallerPolicy::Open => return next.run(request).await,
        CallerPolicy::Required(tokens) => tokens,
        CallerPolicy::Unloaded => {
            if is_open_route(&request) {
                return next.run(request).await;
            }
            return not_loaded();
        }
    };
    if is_open_route(&request) {
        return next.run(request).await;
    }
    let Some(caller) = bearer_token(request.headers()).and_then(|token| tokens.identify(token))
    else {
        return unauthenticated();
    };
    // The name only: never the token, never its hash.
    tracing::debug!(
        caller = %caller.name,
        scope = caller.scope.as_str(),
        method = %request.method(),
        path = %request.uri().path(),
        "caller authenticated"
    );
    request.extensions_mut().insert(caller);
    next.run(request).await
}

/// Let the request through only for a caller that may attest.
///
/// Compiled with the route it guards: without the `attest` feature there is
/// no ledger write, and so nothing a `read` token is kept from.
#[cfg(feature = "attest")]
pub(super) async fn require_attest_scope(
    State(st): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    match &st.callers {
        CallerPolicy::Open => next.run(request).await,
        CallerPolicy::Unloaded => not_loaded(),
        CallerPolicy::Required(_) => match request.extensions().get::<Caller>() {
            Some(caller) if caller.scope.allows(Scope::Attest) => next.run(request).await,
            Some(caller) => {
                tracing::debug!(caller = %caller.name, "caller lacks the attest scope");
                forbidden("this token's scope is `read`; `POST /loom/attest` needs `attest`")
            }
            // `require_caller` wraps every route, so this is a wiring fault.
            // Refuse: an unidentified request must not reach the ledger.
            None => forbidden("no authenticated caller on this request"),
        },
    }
}

fn is_open_route(request: &Request) -> bool {
    request.method() == Method::GET && request.uri().path() == OPEN_PATH
}

/// The token in `Authorization: Bearer <token>`, exactly as sent. The scheme
/// name is case-insensitive (RFC 9110 §11.1); the token is not trimmed.
fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("Bearer") && !token.is_empty()).then_some(token)
}

fn unauthenticated() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(WWW_AUTHENTICATE, "Bearer")],
        Json(json!({
            "error": "unauthenticated",
            "detail": "this node needs `Authorization: Bearer <token>`",
        })),
    )
        .into_response()
}

#[cfg(feature = "attest")]
fn forbidden(detail: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "error": "forbidden", "detail": detail })),
    )
        .into_response()
}

fn not_loaded() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "error": "caller_tokens_not_loaded",
            "detail": "LOOM_AUTH_TOKENS_FILE is set but the tokens were never loaded \
                       into this node; refusing rather than serving open",
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(value: &str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert(AUTHORIZATION, value.parse().expect("header value"));
        map
    }

    #[test]
    fn the_token_is_what_follows_the_scheme() {
        assert_eq!(bearer_token(&headers("Bearer abc")), Some("abc"));
        assert_eq!(bearer_token(&headers("bearer abc")), Some("abc"));
        assert_eq!(bearer_token(&headers("BEARER a b")), Some("a b"));
        for none in ["Bearer", "Bearer ", "Basic abc", "abc", "Bearerabc"] {
            assert_eq!(bearer_token(&headers(none)), None, "{none:?}");
        }
        assert_eq!(bearer_token(&HeaderMap::new()), None);
    }
}
