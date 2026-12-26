//! loom-facade binary — the thin composition-root over the library: build the
//! `AppState` from env, layer the router, bind `LOOM_FACADE_BIND` (default
//! every interface) on `LOOM_FACADE_PORT` (default 8080; Profile A DNATs
//! `:8084` to this), serve. All wiring lives in the library so the router is
//! oneshot-testable in-memory.

use std::net::{IpAddr, SocketAddr};

use anyhow::Context as _;
use tracing_subscriber::EnvFilter;

use loom_facade::access::CallerPolicy;

/// `loom-facade --build-info` prints the release receipt and exits.
///
/// The receipt (ADR-137 closeout) is the artefact CI keeps: it binds the Loom
/// revision, the SIBLING `RuVector` revision and features, the compiler, and the
/// effective configuration this process resolved. A Loom commit sha alone does
/// not identify the build, because `ruvector-core` is a path dependency with no
/// lockfile revision — so a release that cannot print a complete receipt is a
/// release that cannot be reproduced, and this exits non-zero to say so.
fn print_build_info() -> anyhow::Result<std::process::ExitCode> {
    let build = loom_facade::BuildInfo::current();
    let receipt = build.with_effective_config(&loom_facade::Config::from_env());
    println!("{}", serde_json::to_string_pretty(&receipt)?);
    Ok(if build.source_identity_complete() {
        std::process::ExitCode::SUCCESS
    } else {
        eprintln!(
            "incomplete source identity: loom={:?} ruvector={:?}",
            build.loom_revision, build.ruvector_revision
        );
        std::process::ExitCode::FAILURE
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<std::process::ExitCode> {
    if std::env::args().any(|a| a == "--build-info") {
        return print_build_info();
    }

    // env-filter tracing; default to `info` when RUST_LOG is unset.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    // The security settings are read before anything is loaded, and a
    // setting that is present but cannot be honoured stops the process: a
    // token file nobody could read must not turn into a node with no tokens.
    let config = loom_facade::Config::from_env();
    let bind: IpAddr = config.facade_bind.parse().with_context(|| {
        format!(
            "LOOM_FACADE_BIND refused: {:?} is not an IP address (for example 127.0.0.1)",
            config.facade_bind
        )
    })?;
    let security = loom_facade::Security::load(&config)?;

    // Activation is the other fatal startup step: a bundle that did not verify
    // must stop the process, not bind a port over content it cannot vouch for.
    let state = loom_facade::try_app_state(config)?.with_security(security);
    report_security(&state);
    let port = state.config.facade_port;
    let profile = state.config.deploy_profile.clone();
    let app = loom_facade::build_router(state);

    let addr = SocketAddr::new(bind, port);
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(%addr, profile = %profile, "loom-facade listening");
    axum::serve(listener, app).await?;
    Ok(std::process::ExitCode::SUCCESS)
}

/// Say at start what is on and what is off, with caller names and key counts
/// and never a token or a hash.
fn report_security(state: &loom_facade::AppState) {
    match &state.callers {
        CallerPolicy::Required(tokens) => tracing::info!(
            callers = ?tokens.names().collect::<Vec<_>>(),
            cors_origins = state.cors_origins.len(),
            "caller tokens REQUIRED on every route but GET /health"
        ),
        CallerPolicy::Open | CallerPolicy::Unloaded => {
            tracing::info!("caller tokens off (LOOM_AUTH_TOKENS_FILE unset): every route is open");
            if state.config.cors_origins.is_some() {
                tracing::warn!(
                    "LOOM_CORS_ORIGINS is set but has no effect while caller tokens are off: \
                     CORS stays permissive"
                );
            }
        }
    }
    // The two settings that keep the ledger route closed are both off, and the
    // listener is not on loopback: say so where an operator will read it.
    if let Some(reason) = state.attest_exposure().reason {
        tracing::warn!(
            "POST /loom/attest IS OPEN TO THE NETWORK: {reason}. Set LOOM_ATTEST_SIGNERS \
             (the humans' public keys) and/or LOOM_AUTH_TOKENS_FILE (caller tokens), or bind \
             LOOM_FACADE_BIND to 127.0.0.1"
        );
    }
    #[cfg(feature = "attest")]
    if let loom_facade::routes::decision_event::AttestPolicy::Signed(roster) = &state.attest_policy
    {
        use loom_facade::routes::decision_event::RequesterPolicy;

        tracing::info!(
            signers = roster.len(),
            "POST /loom/attest REQUIRES a signed kind-31403 decision by a listed key"
        );
        match &state.attest_requesters {
            policy @ RequesterPolicy::Listed(_) => {
                tracing::info!("{policy}");
                if state.config.insecure_dev_trust_any_requester.as_deref() == Some("1") {
                    tracing::warn!(
                        "LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER has no effect while \
                         LOOM_ATTEST_REQUESTERS is set; unset it"
                    );
                }
            }
            policy => tracing::warn!("{policy}"),
        }
        match (&state.expiry_callers, &state.callers) {
            (None, _) => tracing::info!(
                "an unsigned `expired` outcome is refused (LOOM_ATTEST_EXPIRY_CALLERS unset)"
            ),
            (Some(allowed), CallerPolicy::Required(_)) => {
                tracing::info!(
                    callers = ?allowed.names().collect::<Vec<_>>(),
                    "an unsigned `expired` outcome is recorded only for these callers, with a \
                     syntactically valid signed case request, after its stale_after"
                );
                if matches!(state.attest_requesters, RequesterPolicy::Unset) {
                    tracing::warn!(
                        "LOOM_ATTEST_REQUESTERS unset: an unsigned `expired` outcome is the \
                         named caller's word. The Loom cannot tell who signed the case request \
                         or that the relay holds it, so the row attests only that a named \
                         caller presented a validly signed request whose deadline has passed"
                    );
                }
            }
            (Some(_), CallerPolicy::Open | CallerPolicy::Unloaded) => tracing::warn!(
                "LOOM_ATTEST_EXPIRY_CALLERS is set but caller tokens are off: every unsigned \
                 `expired` outcome is refused"
            ),
        }
    } else {
        tracing::info!(
            "signed attestations off (LOOM_ATTEST_SIGNERS unset): POST /loom/attest \
             ledgers what it is sent"
        );
    }
}
