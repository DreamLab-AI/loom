//! `AppState` — the composition-root bundle: one `Arc<dyn Port>` per hexagonal
//! port, plus the `Config`, the injection `InjectionPolicy` (the gate's
//! authority, read once from env) and the rolling confidence window `/health`
//! reports. Cloneable (an `Arc` inside), so axum can hand a cheap copy to every
//! handler.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use loom_domain::{
    EmbeddingProvider, GraphStore, InjectionDecision, LexicalIndex, ManifestSource, ModelBackend,
    VectorIndex,
};
use loom_scaffold::policy::InjectionPolicy;

use crate::access::{CallerPolicy, Security};
use crate::bundle::LoadedBundle;
use crate::config::Config;
#[cfg(feature = "attest")]
use crate::routes::decision_event::{AttestPolicy, RequesterPolicy};

/// How many of the most recent grounded requests the `/health` confidence block
/// summarises. A fixed window keeps the block O(1) in memory and makes
/// `mean_confidence` a *recent* signal rather than a since-boot average that a
/// long-lived node can never move.
pub const CONFIDENCE_WINDOW: usize = 1000;

/// The rolling record of the last [`CONFIDENCE_WINDOW`] injection decisions, one
/// `(decision, confidence)` pair per `/loom/scaffold` and `/v1/chat/completions`
/// request.
///
/// Telemetry must never break a request, so every operation degrades rather than
/// propagates: a poisoned lock (a panic while another handler held it) makes
/// `record` a no-op and `snapshot` return zeros. One uncontended `Mutex` touch
/// per request is far below the cost of the retrieval it measures.
#[derive(Debug, Default)]
pub struct ConfidenceWindow {
    inner: Mutex<VecDeque<(InjectionDecision, f64)>>,
}

impl ConfidenceWindow {
    /// Record one settled decision. Confidences are clamped into `[0, 1]` on the
    /// way in, so `mean_confidence` cannot leave the unit interval whatever a
    /// future scale hands us.
    pub fn record(&self, decision: InjectionDecision, confidence: f64) {
        let Ok(mut q) = self.inner.lock() else {
            return; // poisoned — drop the sample, never fail the request
        };
        if q.len() >= CONFIDENCE_WINDOW {
            q.pop_front();
        }
        let c = if confidence.is_finite() {
            confidence.clamp(0.0, 1.0)
        } else {
            0.0
        };
        q.push_back((decision, c));
    }

    /// Summarise the window for `/health`. Zeros (with the window size still
    /// reported, it being a constant rather than a measurement) on a poisoned
    /// lock.
    #[must_use]
    pub fn snapshot(&self) -> ConfidenceStats {
        let base = ConfidenceStats {
            window: CONFIDENCE_WINDOW,
            ..ConfidenceStats::default()
        };
        let Ok(q) = self.inner.lock() else {
            return base;
        };
        let mut stats = base;
        let mut total = 0.0_f64;
        for (decision, confidence) in q.iter() {
            stats.requests += 1;
            total += *confidence;
            match decision {
                InjectionDecision::Skipped => stats.skipped += 1,
                InjectionDecision::Scaled => stats.scaled += 1,
                InjectionDecision::Full => stats.full += 1,
                InjectionDecision::Verbatim => stats.verbatim += 1,
            }
        }
        stats.engaged = stats.requests - stats.skipped;
        if stats.requests > 0 {
            #[allow(clippy::cast_precision_loss)]
            {
                stats.mean_confidence = total / stats.requests as f64;
            }
        }
        stats
    }
}

/// The `/health` `confidence` block: how the gate has been deciding lately.
/// `requests` is the number of samples currently in the window (≤ `window`),
/// `engaged` the non-skipped ones, and the four decision counters partition
/// `requests` exactly.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ConfidenceStats {
    pub window: usize,
    pub requests: usize,
    pub engaged: usize,
    pub skipped: usize,
    pub scaled: usize,
    pub full: usize,
    pub verbatim: usize,
    pub mean_confidence: f64,
}

/// The port bundle behind an `Arc` so `AppState` clones are pointer-cheap.
pub struct AppStateInner {
    pub retriever: Arc<dyn LexicalIndex>,
    /// The session-manifest port (ADR-140 D2). In the composition root this is
    /// the SAME object as `retriever` behind a second trait — one index cannot
    /// describe a corpus it is not serving — but it is held as its own port so
    /// the manifest can later come from an exposure-profile-aware source (D7)
    /// without touching the retrieval seam.
    pub manifest: Arc<dyn ManifestSource>,
    pub semantic: Arc<dyn VectorIndex>,
    pub graph: Arc<dyn GraphStore>,
    pub embedder: Arc<dyn EmbeddingProvider>,
    pub backend: Arc<dyn ModelBackend>,
    /// The ACTIVATED bundle (ADR-135 closeout) — a concrete type rather than
    /// `Arc<dyn GenerationStore>` because the serving identity is not an
    /// interchangeable policy: a node either loaded one verified bundle or it is
    /// not serving. The `GenerationStore` impl is still there for port
    /// conformance; the richer `identity()`/`disk_matches_loaded()` surface is
    /// what `/health` and the grounding envelope actually read.
    pub generation: Arc<LoadedBundle>,
    /// The confidence gate's authority — its `min_inject_score` is the lexical
    /// hot-path short-circuit in the fusion pipeline (§6 step 2).
    pub policy: InjectionPolicy,
    pub config: Config,
    /// Rolling per-request gate telemetry, summarised by `/health`.
    pub confidence: ConfidenceWindow,
    /// The governance ledger `POST /loom/attest` appends to (ADR-141).
    ///
    /// ONE instance per process, not one per request: `ChainedLedger` serialises
    /// its appends with an internal lock, and two handles over the same file
    /// would each compute against a stale chain head. It is built from
    /// `config.ledger_path` here rather than passed in, so the ports the
    /// constructor takes stay the hexagonal ring and nothing else.
    #[cfg(feature = "attest")]
    pub ledger: std::sync::Arc<loom_attest_proofgate::ChainedLedger>,
    /// Who may call (`LOOM_AUTH_TOKENS_FILE`). [`CallerPolicy::Open`] unless a
    /// token file is configured.
    pub callers: CallerPolicy,
    /// Origins allowed cross-origin while callers need a token
    /// (`LOOM_CORS_ORIGINS`). Unused while the policy is open.
    pub cors_origins: Vec<axum::http::HeaderValue>,
    /// Whether `POST /loom/attest` demands a signed decision
    /// (`LOOM_ATTEST_SIGNERS`).
    #[cfg(feature = "attest")]
    pub attest_policy: AttestPolicy,
    /// Who may record an unsigned expiry while signers are on
    /// (`LOOM_ATTEST_EXPIRY_CALLERS`). `None`: nobody, as before 2026-12-20.
    #[cfg(feature = "attest")]
    pub expiry_callers: Option<crate::access::ExpiryCallers>,
    /// Whose case requests this node relies on (`LOOM_ATTEST_REQUESTERS`).
    #[cfg(feature = "attest")]
    pub attest_requesters: RequesterPolicy,
    /// Makes "is this decision event already ledgered, else append" one step,
    /// so two deliveries of the same event cannot both append.
    #[cfg(feature = "attest")]
    pub attest_gate: tokio::sync::Mutex<()>,
}

/// Whether the governance ledger route is open to the network
/// ([`AppState::attest_exposure`]). `GET /health`, which needs no token,
/// reports only [`open_to_network`](Self::open_to_network); the `reason`
/// sentence is for the start-up log.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AttestExposure {
    /// `true` when signers and caller tokens are both off and the listener is
    /// not on loopback.
    pub open_to_network: bool,
    /// Why, naming the two settings and the bind address; `null` when not
    /// open. Never sent to an unauthenticated client.
    pub reason: Option<String>,
}

/// Cheap-to-clone handle to the port bundle (axum extension state).
#[derive(Clone)]
pub struct AppState(pub Arc<AppStateInner>);

impl AppState {
    /// Assemble from already-constructed ports — the seam the router tests build
    /// their in-memory app through (fixture index, stub/absent accelerators).
    ///
    /// One argument per hexagonal port + config + policy; the arity IS the ring.
    /// `manifest` is usually the same object as `retriever` (see the field doc).
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        retriever: Arc<dyn LexicalIndex>,
        manifest: Arc<dyn ManifestSource>,
        semantic: Arc<dyn VectorIndex>,
        graph: Arc<dyn GraphStore>,
        embedder: Arc<dyn EmbeddingProvider>,
        backend: Arc<dyn ModelBackend>,
        generation: Arc<LoadedBundle>,
        policy: InjectionPolicy,
        config: Config,
    ) -> Self {
        Self(Arc::new(AppStateInner {
            retriever,
            manifest,
            semantic,
            graph,
            embedder,
            backend,
            generation,
            policy,
            #[cfg(feature = "attest")]
            ledger: std::sync::Arc::new(loom_attest_proofgate::ChainedLedger::with_path(
                config.ledger_path.clone(),
            )),
            // A configured setting starts out `Unloaded`, not off: until
            // `with_security` installs what start-up loaded, the router
            // refuses rather than serve as if nothing had been asked for.
            callers: if config.auth_tokens_file.is_some() {
                CallerPolicy::Unloaded
            } else {
                CallerPolicy::Open
            },
            cors_origins: Vec::new(),
            #[cfg(feature = "attest")]
            attest_policy: if config.attest_signers.is_some() {
                AttestPolicy::Unloaded
            } else {
                AttestPolicy::Unsigned
            },
            #[cfg(feature = "attest")]
            expiry_callers: None,
            #[cfg(feature = "attest")]
            attest_requesters: if config.attest_requesters.is_some() {
                RequesterPolicy::Unloaded
            } else {
                RequesterPolicy::Unset
            },
            #[cfg(feature = "attest")]
            attest_gate: tokio::sync::Mutex::new(()),
            config,
            confidence: ConfidenceWindow::default(),
        }))
    }

    /// Install the security settings start-up loaded
    /// ([`Security::load`]). Call it on the freshly built state, before the
    /// router is.
    ///
    /// A setting the configuration asks for but `security` does not carry
    /// stays refused, never open.
    ///
    /// # Panics
    /// When the state has already been cloned: the policy a router enforces
    /// must not change underneath it.
    #[must_use]
    pub fn with_security(mut self, security: Security) -> Self {
        let inner = Arc::get_mut(&mut self.0)
            .expect("with_security is called on a freshly built state, before any clone");
        if let Some(tokens) = security.callers {
            inner.callers = CallerPolicy::Required(tokens);
        }
        inner.cors_origins = security.cors_origins;
        #[cfg(feature = "attest")]
        if let Some(roster) = security.attest_signers {
            inner.attest_policy = AttestPolicy::Signed(roster);
        }
        #[cfg(feature = "attest")]
        {
            inner.expiry_callers = security.expiry_callers;
            if let Some(set) = security.attest_requesters {
                inner.attest_requesters = RequesterPolicy::Listed(set);
            } else if security.insecure_dev_trust_any_requester
                && matches!(inner.attest_requesters, RequesterPolicy::Unset)
            {
                inner.attest_requesters = RequesterPolicy::AnyKeyForDevelopment;
            }
        }
        self
    }

    /// Whether `POST /loom/attest` can be reached by anyone who can reach the
    /// listener and will ledger whatever it is sent: the decision signers
    /// (`LOOM_ATTEST_SIGNERS`) and the caller tokens (`LOOM_AUTH_TOKENS_FILE`)
    /// are both off, and `LOOM_FACADE_BIND` is not a loopback address. A bind
    /// that is not an IP address counts as non-loopback (the binary refuses it
    /// at start). Reads the configuration only: no secret, no caller name.
    #[must_use]
    pub fn attest_exposure(&self) -> AttestExposure {
        #[cfg(feature = "attest")]
        {
            let signers_off = matches!(self.attest_policy, AttestPolicy::Unsigned);
            let tokens_off = matches!(self.callers, CallerPolicy::Open);
            let loopback = self
                .config
                .facade_bind
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
            if signers_off && tokens_off && !loopback {
                return AttestExposure {
                    open_to_network: true,
                    reason: Some(format!(
                        "listening on {} with LOOM_ATTEST_SIGNERS and LOOM_AUTH_TOKENS_FILE \
                         both unset: any client that can reach this port can record any \
                         outcome, as any signer, in the governance ledger",
                        self.config.facade_bind
                    )),
                };
            }
        }
        AttestExposure {
            open_to_network: false,
            reason: None,
        }
    }

    /// Whether the semantic fallback may run at all: the master switch AND a
    /// ready index (either alone is not enough — §6 step 3).
    #[must_use]
    pub fn semantic_fallback_enabled(&self) -> bool {
        self.0.config.semantic_fallback
    }
}

impl std::ops::Deref for AppState {
    type Target = AppStateInner;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
