# Caller tokens and signed attestations

Two opt-in protections for the Loom façade (`loom-facade`). Both are **off unless
configured**: with neither variable set the node behaves exactly as it did
before they existed, and tests pin that (`tests/caller_tokens.rs`,
`tests/signed_attest.rs`).

| Variable | Default | What it turns on |
|---|---|---|
| `LOOM_AUTH_TOKENS_FILE` | unset | Every route except `GET /health` needs a bearer token. |
| `LOOM_CORS_ORIGINS` | unset | Origins allowed cross-origin while tokens are on. Ignored while they are off. |
| `LOOM_ATTEST_SIGNERS` | unset | `POST /loom/attest` needs the human's signed Nostr decision event. |
| `LOOM_FACADE_BIND` | `0.0.0.0` | The address the listener binds. Independent of the other three. |

An empty value counts as unset. A value that is present but cannot be honoured
stops the process at start with a non-zero exit and a message naming the
variable; it is never read as "off".

The two protections answer different questions. A caller token says *which
service is calling*. A signed attestation says *which human decided*. Neither
stands in for the other, and they can be turned on separately or together.

## 1. Caller tokens

### The token file

`LOOM_AUTH_TOKENS_FILE` names a text file with one caller per line:

```
# name      scope   sha256 of the token, hex
agentbox    attest  5f2b…64 hex characters…9c1e
dashboard   read    0a77…64 hex characters…e3b0
```

- Three fields separated by spaces or tabs. Blank lines and lines starting with
  `#` are skipped.
- **name**: letters, digits, `.`, `_`, `-`. It appears in debug logs, so choose
  one that identifies the service.
- **scope**: `read` or `attest`. `attest` includes everything `read` allows.
- **hash**: the SHA-256 of the token, 64 hex characters, either case. The file
  never holds a token itself.

The file is refused, and the process exits, if it:

- cannot be opened or read, or is not a regular file;
- is accessible by group or others (any of the mode bits `077`), so `chmod 600`
  or `chmod 400` it;
- has a line that is not three fields, an unknown scope, a hash that is not 64
  hex characters, a name outside the allowed characters, or a name or hash that
  already appeared;
- declares no caller at all.

A refused line is reported by its line number and never quoted, because the
usual mistake is pasting the token where its hash belongs.

The file is read once, at start. Changing it needs a restart.

### Making a token and its hash

```sh
# 32 random bytes as 64 hex characters. Keep this; give it to the caller.
TOKEN=$(openssl rand -hex 32)

# Its hash. This is what goes in the file.
printf %s "$TOKEN" | sha256sum | cut -d' ' -f1
```

Use `printf %s`, not `echo`: `echo` appends a newline and the hash would be of
a different string. The token is compared exactly as sent, so any string works,
but a random one of this length is what keeps a stolen token file from being
useful: the hash of a short or guessable token can be reversed by trying
candidates.

```sh
install -m 600 /dev/null /etc/loom/tokens
printf 'agentbox attest %s\n' "$(printf %s "$TOKEN" | sha256sum | cut -d' ' -f1)" >> /etc/loom/tokens
```

In a container the file must be readable by the image's user (uid 65532 in the
shipped image) and by nobody else. A compose `secrets:` entry is mounted
world-readable (`0444`) by default and will be refused; give it `mode: 0400`
and the right `uid`.

### What a client sends

```
Authorization: Bearer <token>
```

on every request except `GET /health`. The scheme name is case-insensitive; the
token is taken exactly as sent.

### Status codes

| Situation | Status | Notes |
|---|---|---|
| `GET /health` | as before | Never asks for a token, so liveness probes keep working. |
| No `Authorization`, wrong scheme, empty or unknown token | `401` | With `WWW-Authenticate: Bearer`. Body `{"error":"unauthenticated",…}`. |
| Known token, scope `read`, on `POST /loom/attest` | `403` | Body `{"error":"forbidden",…}`. |
| Known token with enough scope | as before | The route answers exactly as it does on an open node. |
| Any path that is not a route | `401` without a token | An unauthenticated caller cannot tell routes from non-routes. |

Only `POST /loom/attest` needs `attest`. Every other route, including
`GET /loom/attest/verify`, `/mcp` and `/v1/chat/completions`, needs `read`.

### What is compared, and how

The presented token is hashed with SHA-256 (`sha2`) and the hash is compared
with every entry in the file, each comparison in constant time (`subtle`) and
with no early exit.

### Logging

A token or a hash is never written to a log or an error message. At start the
node logs the caller **names** and whether tokens are required. Per request, at
`debug` level, it logs the caller name, scope, method and path
(`RUST_LOG=loom_facade=debug`).

### CORS

While tokens are off, CORS is permissive (`Access-Control-Allow-Origin: *`), as
it always was. Once tokens are on there is no wildcard:

- with `LOOM_CORS_ORIGINS` unset, no origin is allowed, so a web page on
  another origin cannot read a response;
- `LOOM_CORS_ORIGINS=https://forum.example.org,https://ops.example.org` allows
  exactly those origins, by name, to use `GET` and `POST` and to send
  `Authorization` and `Content-Type`. Each entry must be a plain `http://` or
  `https://` origin; a `*` anywhere is refused at start.

A browser's preflight (`OPTIONS`) carries no token and is answered by the CORS
layer.

### Binding to loopback

`LOOM_FACADE_BIND=127.0.0.1` makes the listener reachable only from the same
host (or the same network namespace), for a node that sits behind a local
proxy. The port still comes from `LOOM_FACADE_PORT`. A value that is not an IP
address stops the process. Note that a loopback bind also cuts off anything
that reaches the node through port forwarding from another address, such as
Profile A's LAN DNAT.

## 2. Signed attestations

### The roster

`LOOM_ATTEST_SIGNERS` is a comma-separated list of Nostr public keys, each 64
hex characters (the x-only key, as it appears in an event's `pubkey`):

```
LOOM_ATTEST_SIGNERS=<64 hex characters>,<64 hex characters>
```

`npub1…` is **not** accepted: the façade depends on no bech32 decoder. Convert
with any Nostr tool (`nak decode npub1…`). An item that is not 64 hex
characters, or is not a point on the curve, stops the process, as does a list
with no key in it.

This should be the same set of people as Agentbox's
`AGENTBOX_FORUM_GOVERNANCE_SIGNERS`. The two lists are configured separately
and nothing checks that they agree.

### What a client sends

The same body as before, plus the complete signed event:

```json
{
  "case_id": "4f1c…6f",
  "digest": "sha256:4f1c…6f",
  "outcome": "promote",
  "signer": "human:npub1…",
  "at": "2026-09-22T12:00:00Z",
  "decision_event": {
    "id": "…64 hex…",
    "pubkey": "…64 hex…",
    "created_at": 1790000060,
    "kind": 31403,
    "tags": [["d", "4f1c…6f"], ["e", "…the 31402's id…"]],
    "content": "{\"action\":\"promote\",\"iri\":\"urn:ngm:class:…\"}",
    "sig": "…128 hex…"
  }
}
```

`decision_event` is the kind-31403 `ActionResponse` exactly as the human signed
it and the relay delivered it: all seven fields, hex in lower case. Extra
fields a relay or client added are ignored.

While the roster is **unset**, `decision_event` is ignored whatever it holds.
A client can therefore start sending it before the Loom starts demanding it.

### What is verified, in order

Each step runs only if the one before it passed.

| # | Check | Failure |
|---|---|---|
| 1 | `decision_event` is present and is a well-formed event: seven fields of the right types, `id` and `pubkey` 64 lower-case hex, `sig` 128. | `422` |
| 2 | `id` equals the NIP-01 hash: SHA-256 of the compact JSON array `[0, pubkey, created_at, kind, tags, content]`. | `401` |
| 3 | `sig` is a valid BIP-340 Schnorr signature over the 32 bytes of `id` by `pubkey`. | `401` |
| 4 | `kind` is `31403`. | `403` |
| 5 | `pubkey` is on the roster. | `403` |
| 6 | The event binds this attestation (below). | `403` |

Error bodies are `{"error": "...", "detail": "..."}` with `error` one of
`decision_event_malformed` (422), `decision_event_unverified` (401) and
`decision_event_not_authorised` (403). The `401` for a bad id or signature
carries **no** `WWW-Authenticate` header, which tells it apart from a missing
caller token. No refusal writes a row.

Signature checking is done by `k256` (RustCrypto), the crate and version the
forum's `nostr-bbs-core` signs and verifies with, and hashing by `sha2`. The
tests check both against published material: BIP-340 test vectors 0, 1, 4
(valid) and 5, 6, 7 (invalid), and two signed events from rust-nostr's own test
suite.

### The binding: where a 31403 carries the case, the digest and the outcome

As the forum publishes it (`nostr-bbs-core` `governance.rs`, contract C5) and
Agentbox reads it (`local-process-manager.js`):

- The **`d` tag** is the case id **and** the proposal digest. The agent
  publishes the 31402 request under `d = <digest of the proposal>`, and the
  human's 31403 answers under the same `d`. **A 31403 has no separate digest
  field.** The digest is in the signed event only as the `d` tag.
- The **content** is JSON whose `action` is the decision. Older publishers
  wrote `outcome` instead; `action` is read first.

So the checks are:

- the event has exactly one `d` tag, and `case_id` equals it exactly;
- `digest` equals the `d` tag, ignoring an optional `sha256:` prefix and, for a
  64-hex value, letter case (Agentbox sends `sha256:<hex>`; the tag holds the
  bare hex);
- `outcome` is the one the signed action means:

| Signed `action` | `outcome` it authorises |
|---|---|
| `promote` | `promote` |
| `demote` | `demote` |
| `reject` | `reject` |
| `approve` | `promote` |
| `amend`, `delegate`, `precedent`, anything else | none: `403` |

`approve` is the forum's answer to an ontology amendment, which Agentbox
applies as a promotion and ledgers as `promote`. The row records the word that
was actually signed (`event_action`), so an `approve` is never passed off as a
`promote`.

### What the row records

`signer` is derived from the verified key. The `signer` in the request body is
ignored. The row's `detail` (a JSON string, as before) becomes:

```json
{
  "digest": "sha256:4f1c…6f",
  "signer": "human:<64-hex public key>",
  "at": "2026-09-22T12:00:00Z",
  "event_id": "…the event's id…",
  "event_sha256": "…",
  "event_action": "promote",
  "event_created_at": 1790000060
}
```

- `signer` is `human:` followed by the **hex** key, not an `npub`, for the same
  reason the roster is hex. The corpus pages name the same person as
  `human:npub1…`; the two are the same key in two encodings.
- `event_sha256` is the SHA-256 of the event as compact JSON holding exactly
  the seven NIP-01 fields in the order `id, pubkey, created_at, kind, tags,
  content, sig`. The id already fixes everything except the signature; this
  fixes which signature was presented. For an ordinary event it can be
  reproduced with
  `jq -cj '{id,pubkey,created_at,kind,tags,content,sig}' event.json | sha256sum`
  (`jq` and the façade can differ on how they escape unusual control
  characters; compare `event_id` first).

### Cross-checking against the relay

`GET /loom/attest/verify` still answers `{"ok": …, "length": …}`. When the
ledger holds rows written from a verified event it also lists them:

```json
{
  "ok": true,
  "length": 2,
  "signed": [
    {"seq": 1, "entry_id": "…", "case_id": "4f1c…6f",
     "event_id": "…", "event_sha256": "…", "signer": "human:…"}
  ]
}
```

Fetch each `event_id` from the relay, check it is a kind-31403 by that key,
and compare its hash. A ledger with no signed row has no `signed` key, so the
answer is byte-for-byte what it was.

### A repeated event

Sending the same event again (same `id`) does not append. The answer is `200`
rather than `201`, with the `entry_id` of the row written the first time and
the current `chain_head`. Simultaneous deliveries of one event produce one row.

### Existing ledgers

The chain format is unchanged: `detail` was always an opaque string inside the
hash, and only its contents grew. A ledger written before this feature verifies
as it did, and signed rows chain onto it. Rows written while the roster was
unset stay what they were: the caller's unverified claim. They can be told
apart because they have no `event_id` and are not in `signed`.

## 3. What Agentbox must change

These are for a follow-up in the Agentbox repository; nothing there has been
changed. Line numbers are for `agentbox` at `a61b6e9b2`.

**Caller token** — `management-api/lib/ontology-apply.js`, `attest()`:

- line 906, the `headers` object: add `Authorization: \`Bearer ${token}\``
  when a token is configured (for example from `LOOM_ATTEST_TOKEN`, or a file
  named by `LOOM_ATTEST_TOKEN_FILE`). The token needs scope `attest`.
- lines 910–911 report every non-2xx as `loom attest <status>`. That still
  works, since the ledger never blocks a decision, but logging the response
  body's `error` would show at once whether a `401` was the token or the event.

**Signed event** — the 31403 has to reach `attest()`:

- `management-api/adapters/orchestrator/local-process-manager.js` lines
  467–486, the object passed to `applyOntologyDecision`: add
  `decisionEvent: event` (the 31403 as received: `id`, `pubkey`, `created_at`,
  `kind`, `tags`, `content`, `sig`). Line 482 passes only `event.id` today.
- same file, line 477: `caseId: caseId || dTag` sends the `case_id` from the
  event's *content* when there is one. The Loom checks `case_id` against the
  `d` tag, so send `caseId: dTag`. The two are equal under contract C5; if they
  ever differ the attestation is refused with `403`.
- `management-api/lib/ontology-apply.js` lines 411, 561 and 693 (the three
  destructurings of `decision`): also take `decisionEvent`.
- lines 438–451, 627–630 and 742–745 (the three `attest(` calls): add
  `decision_event: decisionEvent` to the body. `signer` may stay; it is
  ignored once the roster is set.
- `digest: canonicalDigest(digest)` needs no change: `sha256:<hex>` and the
  bare `d` tag compare equal.
- `outcome` needs no change, including the `approve` path
  (`_ontologyApprove`, lines 380–417), which sends `promote` for a signed
  `approve`.

Order of roll-out: Agentbox can send `decision_event` and a token at any time,
because an unconfigured Loom ignores both. Turn the Loom's settings on
afterwards.

## 4. What is not verified, and known limits

- **The digest is taken on trust as far as the `d` tag.** The Loom checks that
  the request's digest is the value the human signed as `d`. It never sees the
  proposal, so it cannot check that `d` really is the hash of what was applied.
  Agentbox checks that before it writes (`canonicalDigest(proposal.digest)`
  against the `d` tag).
- **The 31402 request is not seen.** The Loom does not check the `e` tag, the
  panel, or that an `approve` answered an ontology amendment rather than some
  other case. A listed signer's `approve` on any case can be ledgered as a
  `promote` for that case's `d`. The row says `event_action: "approve"`.
- **The subject IRI is not bound.** The content's `iri` is signed but is not in
  the request and is not compared or recorded.
- **`at` is not verified.** It is recorded as sent. The event's own
  `created_at` is recorded beside it as `event_created_at`, and is not checked
  against the clock, so an old decision can be ledgered late (but only once).
- **`expired` cannot be attested while the roster is set.** Nobody signs an
  expiry, so there is no event to send. Agentbox does not send `expired`
  today.
- **Self-signed decisions.** Agentbox refuses a decision signed by its own
  key. The Loom only knows the roster; do not list an agent's key in it.
- **Revocation is by restart.** Both the token file and the roster are read at
  start. There is no expiry or rotation mechanism; rotate by editing the file
  and restarting.
- **Tokens are bearer secrets over plain HTTP.** The façade does not terminate
  TLS. On an untrusted network put it behind a TLS proxy or bind it to
  loopback.
- **`GET /health` stays open** and still reports the node's configuration and
  generation. It does not say whether tokens or the roster are on; the start-up
  log does.
- **No rate limiting.** Failed attempts are not counted or slowed.
- **The generation reloader does not send a token yet.**
  `reload_published_generation` proves a reload by calling
  `GET /loom/generation` without `Authorization`. With tokens on, its probe
  gets `401` and the reload is reported as unproved. Give it a token before
  turning tokens on for a node that uses it. `loom-client` does send one
  (2026-12-18): `LoomClientBuilder::bearer_token`, or `LOOM_AUTH_TOKEN` read by
  `LoomClient::from_env`. `loom-bench` builds its client without a token and
  still needs an open node. The same goes for the live contract
  test (`tests/contract_live.rs`, pointed at a node with `LOOM_URL`). The
  dream-cycle checkers (`confidence-check`, `graph-check`, `generation-check`)
  read only `/health` and are unaffected.
- **A mixed ledger.** Rows from before the roster was set, or from a period
  with it unset, are unverified. `signed` in the verify answer lists exactly
  the verified ones.
- **Permissions are Unix mode bits.** The token file check does not look at
  ownership or ACLs.
