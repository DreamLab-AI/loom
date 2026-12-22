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
| `LOOM_ATTEST_EXPIRY_CALLERS` | unset | With signers and caller tokens on: the caller names that may record an unsigned `expired` outcome, with the case's signed request, after its deadline. Unset, every unsigned expiry is refused. |
| `LOOM_ATTEST_REQUESTERS` | unset | With signers on: the Nostr public keys that may have signed a case request (kind 31402). Set, a request signed by any other key is refused, with a decision or an expiry. Unset, the signer of a request is not checked and **no case is ever reported with `authority: "ledger"`**. |
| `LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER` | unset | **Development only.** `1` allows `authority: "ledger"` without a requester list, whoever signed the request. Each such case says so in its `reason`, and `verify` and `/loom/generation` name the rule. It has no effect while the list is set. Any value but `1` or `0` stops the process. |
| `LOOM_FACADE_BIND` | `0.0.0.0` | The address the listener binds. Independent of the others. |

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

This should be the same set of people as the forum's governance signers. Under
Agentbox that was `AGENTBOX_FORUM_GOVERNANCE_SIGNERS`. Agentbox is retired, and
Stratum has no such setting (2026-12-20). Nothing checks that the Loom's list
agrees with the forum's.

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

As the forum publishes it (`nostr-bbs-core` `governance.rs`, contract C5), and
as the retired Agentbox read it:

- The **`d` tag** is the case id **and** the proposal digest. The agent
  publishes the 31402 request under `d = <digest of the proposal>`, and the
  human's 31403 answers under the same `d`. **A 31403 has no separate digest
  field.** The digest is in the signed event only as the `d` tag.
- An **`e` tag** cites the 31402 request the decision answers: the tag marked
  `request`, else `appeal`, else the first with no marker. A supersession cites
  no request; its `e` tag is marked `supersedes`.
- The **content** is JSON whose `action` is the decision, read exactly as the
  forum reads it: one string `action`, in lower case; `promote` and `demote`
  also name their subject in `iri`. An `outcome` key is not read (it was, until
  22 December 2026, so `{"outcome":"promote"}` passed for a decision the forum
  finds none in).

So the checks are:

- `case_id` is in its one spelling (`canonical_case_id`): no surrounding
  whitespace, no `sha256:` prefix, lower case when it is 64 hex characters.
  Another spelling is `400`. Rows ledgered earlier under another spelling are
  read as the same case;
- the event has exactly one `d` tag, and `case_id` equals it exactly;
- `digest` equals the `d` tag, ignoring an optional `sha256:` prefix and, for a
  64-hex value, letter case (Agentbox sends `sha256:<hex>`; the tag holds the
  bare hex);
- the ids in the `e` tags read above are 64 lower-case hex (`422` otherwise);
- `outcome` is the one the signed action means:

| Signed `action` | `outcome` it authorises |
|---|---|
| `promote` | `promote` |
| `demote` | `demote` |
| `reject` | `reject` |
| `approve`, of a `content` or `schema` proposal | `promote` |
| `approve`, of a `demotion` proposal | `demote` |
| `approve`, when the Loom has not seen the proposal or its level is unknown | `approve` |
| `amend`, `delegate`, `precedent`, anything else | none: `403` |

An `approve` adopts whatever was proposed, so it cannot be named without the
proposal. It used to be recorded as `promote` always, an approved demotion
included. The row records the word that was signed (`event_action`) either way.

### The proposal: `request_event`

A decision is about a proposal, and the 31403 names it only by the event id in
its `e` tag. The caller may send that proposal, the case's complete signed
kind-31402, in `request_event`. The Loom then checks:

- the event is well formed, its id and signature hold, its kind is 31402 and
  its one `d` tag is this case and digest (`422`, `401`, `403` as above);
- if it declares a `stale_after`, the relay would enforce it: at the top level,
  whole Unix seconds or a date and time the forum reads, with a `level` tag
  (`422`). The Loom accepts exactly the forum's spellings: `YYYY-MM-DD`, then
  `T`, `t` or a space, `HH:MM:SS` (second up to 60), an optional fraction, and an
  offset, `Z`, `z` or `±HH:MM`. A time without an offset is refused, as the
  relay refuses it: the producer may have meant its local time. So is an expiry
  given only inside `fields` or only as `staleAfter`;
- with a `level` tag, its content is a JSON object (`422`);
- with `LOOM_ATTEST_REQUESTERS` set, one of its keys signed it (`403`
  `requester_not_allowed`; `503` when the set was never loaded);
- it is **the very event the decision cites** (`403`). For a supersession, which
  cites none, that is the request its chain began with.

Nothing is written when a check fails. When all pass, the row keeps the
proposal's facts, and the Loom can say whether the decision **adopts** it, by
the forum's rule: `approve` adopts a `content`, `schema` or `demotion`
proposal, `promote` a `content` or `schema` one, `demote` a `demotion`; an `iri`
in the decision must be the proposal's subject, byte for byte; nothing else
adopts anything. The subject is read as the forum's client reads it, for a
request on the `ontology-governance` panel: the content's `iri`, else a
`context_url` tag that is a `urn:` IRI.

Send the request with the first delivery of a decision where you can. The Loom
also finds the request itself when an earlier row of the case (an expiry that
counts, or a decision this one supersedes) recorded it. Without the request the
decision is ledgered as before, and `verify` leaves it to the relay until a later
delivery brings it (see "A repeated event").

**Which code decides.** The contract's one author is the forum's crate
`nostr-bbs-core`. The Loom restates five of its rules in
`crates/loom-facade/src/routes/proposal.rs`, to keep the crate's dependency tree out
of the service (release 1.0.0-beta.26 is the first with all of them). They were
checked against **revision 1.1** of the governance contract; `GET /loom/generation`
names the revision and commit under `attest.governance_contract`. The forum's
shared vectors are copied under `crates/loom-facade/tests/fixtures/governance-contract/`, pinned by
commit and SHA-256, and posted through the real route by
`tests/decision_proposal.rs`. When the contract moves on, take the new vectors
first and make the rules pass them.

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
  "event_created_at": 1790000060,
  "event_supersedes": null,
  "event_request": "…the id of the 31402 it cites…",
  "event_iri": "urn:ngm:class:…",
  "proposal": {
    "event_id": "…the same id…", "signed_by": "<64-hex public key>",
    "signer_checked": false, "level": "content",
    "subject": "urn:ngm:class:…", "stale_after": 1791244800
  }
}
```

- `event_request` is `null` when the event cites none. `event_iri` is there when
  the content names one, and `proposal` when the Loom has verified the request.
- The row's own `passed` is `true` only for a `promote` that the Loom checked
  adopts its proposal and was signed in time. It used to be `true` for every
  promote.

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
    {"seq": 0, "entry_id": "…", "case_id": "4f1c…6f",
     "event_id": "…", "event_sha256": "…", "signer": "human:…",
     "outcome": "promote", "action": "promote", "request": "…",
     "subject": "urn:ngm:class:…",
     "proposal": {"event_id": "…", "signed_by": "…", "signer_checked": true,
                  "level": "content", "subject": "urn:ngm:class:…", "stale_after": null},
     "adopts": true, "event_created_at": 1797865009, "in_force": true},
    {"seq": 1, "entry_id": "…", "case_id": "4f1c…6f",
     "event_id": "…", "event_sha256": "…", "signer": "human:…",
     "outcome": "reject", "action": "reject", "request": "…",
     "event_created_at": 1797865109, "in_force": false,
     "relay_would_refuse": "case_already_decided"}
  ],
  "cases": [
    {"case_id": "4f1c…6f", "conflicting": false, "outcome": "promote",
     "authority": "relay",
     "reason": "the ledger holds 1 event(s) the relay would refuse, judged in the Loom's own arrival order, which need not be the relay's",
     "standing": [{"signer": "human:…", "outcome": "promote", "event_id": "…",
                   "event_created_at": 1797865009, "entry_id": "…", "seq": 0}],
     "chain": [{"signer": "human:…", "outcome": "promote", "event_id": "…",
                "event_created_at": 1797865009, "entry_id": "…", "seq": 0}],
     "chain_length": 1, "refused_count": 1,
     "refused": [{"signer": "human:…", "outcome": "reject", "event_id": "…",
                  "event_created_at": 1797865109, "entry_id": "…", "seq": 1,
                  "relay_would_refuse": "case_already_decided"}]}
  ],
  "page": {"offset": 0, "limit": 100, "signed_total": 2, "cases_total": 1,
           "next_offset": null}
}
```

`signed` and `cases` come a page at a time: `?limit=` (1 to 200, default 100) and
`?offset=` apply to both lists, `page.next_offset` is the next offset or `null`,
and `?case_id=` asks for one case. A `limit` outside that range is `400`. `ok`,
`length` and every standing are worked out from the whole ledger whatever the
page. One case lists at most 50 decisions in `chain` (the newest) and in
`refused` (the first); `chain_length` and `refused_count` are the full counts.

Fetch each `event_id` from the relay, check it is a kind-31403 by that key,
and compare its hash. A ledger with no signed row has no `signed`, `cases` or
`page` key. With signers off and no requester setting there is no `requester_rule`
either, and the answer is byte-for-byte what it was.

### A repeated event

Sending the same event again (same `id`) does not append a decision. The answer is
`200` rather than `201`, with the `entry_id` of the row written the first time and
the current `chain_head`. Simultaneous deliveries of one event produce one row.

**A repeat that brings the request.** When the ledger does not hold the request
the decision cites, a repeat may carry it in `request_event`. It passes every
check of a first delivery (another request than the one cited is `403`, and
nothing is written). The Loom then appends one more row, and `verify` judges the
decision with the request, so its case can go from `relay` to `ledger`:

```json
{"entry_id": "…the decision's own row…", "chain_head": "…",
 "upgrade": {"recorded": true, "entry_id": "…the new row…"}}
```

- The decision's row is not touched. The new row has the predicate
  `governance-decision-upgrade:<outcome>` and records `upgrades_event`,
  `upgrades_entry`, `upgraded_by` (the caller's name, `null` with tokens off) and
  the `proposal`. It has no `event_id`: it is not a second decision, and a reader
  of `ledger.jsonl` must not count it as one. The entry's own `ts` says when.
- `verify` shows it as `signed[].upgraded` (`entry_id`, `at`, `by`).
- It only ever raises what is said. The answer is
  `"upgrade": {"recorded": false, "reason": "…"}` when the decision does not adopt
  that request (a rejection never does), when by that request any decision of the
  case was signed too late or adopts nothing, or when the row is too old to say
  which request it cites.
- That "any decision" includes one that is **already out of force**, for example a
  second first-order decision (`case_already_decided`) that the request shows was
  signed late. Nothing would be lost by the upgrade then, but it is refused all the
  same, and the case stays with the relay.
- **A finding.** When the request shows that the relay refuses *this* decision
  (`proposal_expired`, `decision_level_mismatch`), or that it changes nothing
  (`adopts_nothing`), a row with the predicate `governance-decision-finding:<outcome>`
  records that, once; the answer names it in `upgrade.finding_entry_id`. `verify`
  shows it as `signed[].finding` (`finding`, `request`, `entry_id`, `at`, `by`) and
  in the case's `reason`. `outcome` and `in_force` stay as first recorded, because a
  later delivery takes nothing out of force: **do not act on a decision that has a
  `finding`** without asking the relay.
- Once the request is held, further repeats append nothing and have no `upgrade`
  key, however many arrive at once.

### Existing ledgers

The chain format is unchanged: `detail` was always an opaque string inside the
hash, and only its contents grew. A ledger written before this feature verifies
as it did, and signed rows chain onto it. Rows written while the roster was
unset stay what they were: the caller's unverified claim. They can be told
apart because they have no `event_id` and are not in `signed`.

## 3. What Agentbox must change

> **Note, 2026-12-20.** Agentbox is retired, and Stratum replaced it as the estate's agent
> runtime. The follow-up below was never made, so no client sends `decision_event` to
> `/loom/attest` today. Stratum (`origin/main` `1cef320`) has no counterpart to
> `ontology-apply.js` or to `AGENTBOX_FORUM_GOVERNANCE_SIGNERS`. Its gateway reaches the
> Loom only through the model route `loom` and the read-only tool route `loom-tools`
> (`deploy/gcpu/loom-routes.toml`), which take `read` tokens, never `attest`. Whichever
> component applies forum decisions next has to make the changes this section
> describes. The section is kept as the record of what the Loom expects.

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
  the request's digest is the value the human signed as `d`. It does not see the
  change that was applied, so it cannot check that `d` really is the hash of what was applied.
  Agentbox checks that before it writes (`canonicalDigest(proposal.digest)`
  against the `d` tag).
- **The 31402 request is seen only when the caller sends it.** Without it the
  Loom records which request the decision cites and which subject it names, and
  checks neither: `authority` is `relay`. With it, the Loom has checked the
  signed request against the signed decision (section 2). It still cannot tell
  whether the relay holds that request, or, without `LOOM_ATTEST_REQUESTERS`,
  whether its signer (`proposal.signed_by`) is anybody the forum knows; it then
  reports `authority: "relay"`.
- **Nothing is checked about the corpus.** No row says that the change was
  applied, or that what was applied is what was proposed.
- **`at` is not verified.** It must be an RFC 3339 date and time with an offset,
  at most 64 bytes (`400` otherwise, signers on or off), and is recorded as sent.
  `case_id`, `digest` and `signer` are at most 256 bytes. The event's own
  `created_at` is recorded beside it as `event_created_at`. It
  is checked against the clock only in the direction the Loom can establish:
  more than seven days ahead is refused (see the next item).
- **An unsigned expiry is refused while the roster is set, unless an
  operator names who may record one.** Nobody signs an expiry. With
  `LOOM_ATTEST_EXPIRY_CALLERS` unset, an `expired` request with no
  `decision_event` is refused with 422, as it was before 20 December 2026.
  With it set (comma-separated caller names, each listed in the token file with
  the `attest` scope, or the process does not start), the request is ledgered
  only when every one of these holds, and otherwise refused:
  - caller tokens are on (else 403 `expiry_needs_caller_authentication`; the
    start-up log warns of this combination);
  - the authenticated caller is named (else 403 `expiry_caller_not_allowed`);
  - `request_event` carries the case's complete signed kind-31402 request:
    its id and signature verify (else 401), its `d` tag is the `case_id` and
    the `digest` (else 403), and its content's `stale_after` is one the forum
    reads (section 2), beside a `level` tag (else 422). The Loom keeps no record of cases, so
    this is how it knows the case exists and when it expires. Unless
    `LOOM_ATTEST_REQUESTERS` is set (below) it does not check who signed the
    request, or that the relay holds it;
  - with `LOOM_ATTEST_REQUESTERS` set, the request's signer is one of its keys
    (else 403 `expiry_requester_not_allowed`, nothing written; set but not
    loaded, 503 `attest_requesters_not_loaded`);
  - that `stale_after` has passed by the service's own clock (else 409
    `expiry_not_due`).
  The row admits nothing (`passed: false`, `detail.signed: false`, no signer,
  no event id, so it is not in `verify`'s `signed` list) and records
  `expired_by` (the caller), `request_event_id`, `request_signed_by`,
  `request_signer_checked`, `stale_after` and the request's facts as
  `proposal`. It is refused with 409 `expiry_refused_signed_case` when the case
  already has a signed decision, unless that decision was signed after the
  deadline or cites no request: neither decides the case. The same expiry twice is one row;
  an expiry over another request of the case is another row. An `expired` request that
  carries a decision event is still 403: no signed action stands for an expiry.
- **Which decisions an expiry touches.** Only one that cites the very request the
  expiry was recorded for. Its deadline is never applied to a decision that cites
  another request, or none. It counts only while its caller is named in
  `LOOM_ATTEST_EXPIRY_CALLERS` and, with a requester list, its request's signer is
  on it: both are judged again by the present settings each time the ledger is
  read. `cases[].expiries` lists each expiry with `applies` and, when `false`, the
  `reason`; a case left to the relay repeats that in its own `reason`. Before this
  rule, a caller entitled to record expiries could hold a genuine decision out of
  force with a request of its own making. **Renaming a caller, or taking it off the
  setting, therefore stops its old expiries counting**: a late decision that arrived
  before the expiry and without its request then reads as in force again, with
  `authority: "relay"`. Under its new name the caller can record the expiry again.
- **What an expiry attests, exactly.** That a named, authenticated caller
  presented a syntactically valid signed kind-31402 request for this case id
  whose stated `stale_after` had passed by this service's clock. Nothing about
  who signed the request. The Loom has no proposer roster and cannot see the
  relay, so without `LOOM_ATTEST_REQUESTERS` any key (a fresh one included) can
  sign a request for any case id and any deadline, and an authorised caller can
  record an expiry for a case that does not exist: the expiry is the caller's
  word, and the start-up log says so. With `LOOM_ATTEST_REQUESTERS` set, the
  request must be signed by a configured key, which narrows who can have
  authored the deadline; it still does not show that the relay holds the
  request or that the case is open. `request_event_id` on an expiry row
  identifies the event that was *presented*, not its author's standing;
  `request_signed_by` is the key that signed it and `request_signer_checked`
  says whether it was matched against the set. Nothing in this service reads an
  expiry row as evidence about a case's requester: `GET /loom/attest/verify`
  lists only signed rows (an expiry shows only in `length`), `GET /health` and
  the MCP tools do not read the ledger, and the chat and search routes never
  do. A consumer outside the Loom that reads `ledger.jsonl` must not treat
  `request_event_id` as provenance or an `expired` row as closing a case. Who
  may record an expiry at all is still the owner's decision (ADR-141, LOOM-EXPIRY).
- **`created_at` may not be more than seven days ahead of the clock.** The
  forum relay refuses an event whose `created_at` is more than
  `MAX_CREATED_AT_DRIFT_SECS` (604 800 s) from its own clock **at the moment it
  receives the event** (nostr-rust-forum at
  **6cb84b88**: `crates/nostr-bbs-core/src/event.rs:28`;
  `relay_do/nip_handlers.rs:46`, `timestamp_drift_ok` at `:2277-2282`,
  `now.abs_diff(created_at) <= bound`; only a sealed kind-42 original is exempt
  from the past bound, never a 31403). That receipt time is no later than the
  Loom's now, so the Loom can establish a refusal in one direction only: an
  event dated more than seven days *ahead* of the Loom's clock was ahead of
  every moment the relay could have received it, and can never have been
  accepted. `POST /loom/attest` refuses it: `422`
  `decision_event_created_at_out_of_window`, nothing recorded. An event dated
  more than seven days in the *past* may have been accepted on time and be
  reaching the Loom late (a backfill, a rebuilt ledger, a replay), so it is
  accepted and recorded as before. A repeat of an event the ledger already
  holds is answered `200` with its row.
- **Every signed decision is recorded; `verify` is the ledger's view, and the
  relay is the authority.** Both of two contradictory events, a second
  successor, a supersession of an event the Loom was never sent, are ledgered
  (201): the ledger is a record. Only the same event id twice is de-duplicated
  (200). Chain order is the Loom's *arrival* order, not the relay's, and
  `GET /loom/attest/verify` never reports as in force a decision the relay
  would not have accepted. The rules it applies are the forum's (line numbers
  below are those of nostr-rust-forum **6cb84b88**):
  - *The marker.* A superseding 31403 carries an `e` tag whose **fourth
    element** is `supersedes`: `["e", <event id>, <relay hint>, "supersedes"]`;
    the first such tag names the target
    (`nostr-bbs-core/src/governance.rs:1379-1392`,
    `extract_e_tag_with_marker`). Any other position, or a `p` tag, is not a
    supersession. The Loom records it on the row as `supersedes`
    (`event_supersedes` in the ledger detail: the target's id, or `null` for a
    first-order decision). See "Ledgers written before this version" below for
    the rows that lack the key.
  - *First-order.* A 31403 with no marker on a case that already has a first-
    order decision is refused by the relay as `case_already_decided`
    (`governance.rs:1566`, `:1656-1700`; `relay_do/decision_gate.rs`). The
    Loom marks the later row `relay_would_refuse: "case_already_decided"`
    ("already" means earlier in the Loom's ledger order, not the relay's).
    The first chain's head stays the `outcome` and the later row is never in
    force, but the case reports `authority: "relay"`: an appeal (a kind-31402
    the Loom does not ledger) can reopen a case so that the relay takes a fresh
    first-order decision, and the Loom cannot see appeals.
  - *Supersession.* In the relay's order (`governance.rs:1524-1555`): the
    target must be held (`supersession_target_missing`), belong to the case the
    event's `d` names (`supersession_case_mismatch`), and have no other
    successor, so a decision is superseded at most once and only the head of
    the chain can be (`supersession_target_already_superseded`,
    `governance.rs:1477`). The Loom marks each with the same token, and a
    target the Loom marked refused counts as not held.
  - *The request.* A first-order decision that cites no request is refused by the
    relay as `decision_cites_no_request`. The Loom marks it with that token.
  - *Expiry.* A decision signed after its proposal's `stale_after` is refused by
    the relay as `proposal_expired`: a first-order one whatever it says, a
    rejection included (the proposal closes without a decision), and a
    supersession unless it rejects. The event's own signed `created_at` counts,
    not when it was delivered, and the expiry second itself is in time. The Loom
    marks the row `relay_would_refuse: "proposal_expired"`. The deadline is that
    of the request the decision cites, when the Loom has verified it; otherwise
    the one kept by an expiry recorded for that same request. An expiry of a
    different request sets no deadline here. When a listed requester signed that
    request, the case is the relay's to settle, and says so.
  - *Verb.* A `promote` of a `demotion`, a `demote` of a `content` or `schema`
    proposal, and either on an unknown level are refused by the relay as
    `decision_level_mismatch` (contract amendment 1.1). The Loom marks the row with
    that token when it has verified the request, and the case stays open for the
    right decision. An older relay stored such a decision and closed the case with
    it, so a case that holds one reports `authority: "relay"`.
  - *Storage.* The relay keeps one 31403 per `(kind, signer, d)`, the greatest
    `created_at`, ties to the lowest id (`relay_do/storage.rs:38-47`). A
    supersession that would lose to the same signer's stored event on that case
    is not stored, and the relay answers `error: failed to save event`
    (`relay_do/supersession_gate.rs:259-271`; the slot is given back). The Loom
    marks it `supersession_not_stored`. So a same-signer supersession dated
    *earlier* than its predecessor is one the relay does not keep: the
    predecessor stays in force.
  - *The outcome in force* is the head of the chain from the case's root
    (the first first-order decision) along accepted supersessions. Its row has
    `in_force: true`. `cases[]` gives it as `outcome` and `standing` (a
    one-element list), the chain as `chain` (root first), and the events
    the relay would refuse as `refused`. `conflicting` is always `false`.
    `outcome` is `null` when the decision in force does not adopt its proposal
    and does not reject it either (a decision about another subject): the relay
    records such a decision, and it changes nothing.
  - **`authority`.** `ledger` means that the Loom itself checked the decision in
    force against the proposal it answers, and that nothing it knows of puts the
    answer in doubt. Every one of these holds:
    1. the ledger's chain verifies (`ok: true`);
    2. the decision cites a signed 31402 that the Loom verified, and adopts it:
       the verb fits its level and the subject is its subject;
    3. it was signed before the proposal expired;
    4. the chain is one signer's own decisions, all about that one request, and
       that signer did not sign the request;
    5. `LOOM_ATTEST_REQUESTERS` is set and one of its keys signed the request. A
       signature shows which key signed and nothing about the key, so without a
       list anybody could sign the request that a decision is checked against, and
       the reason is "no requester list configured";
    6. nothing in the case was refused in an order that only the relay knows, and
       no expiry that counts relied on another request signed by a listed key.

    With `LOOM_INSECURE_DEV_TRUST_ANY_REQUESTER=1` and no list, 5 is not checked and
    `ledger` carries a `reason` that begins "development only". Development sign-off
    is allowed, never silently: treat that `reason` as "not signed off". `verify`
    also states the rule in force as `requester_rule` (`listed`, `unset`,
    `development_any_key`, `not_loaded`), and so does `GET /loom/generation` under
    `attest`. No other answer of the Loom carries an `authority`.

    `relay` means anything else, and `reason` says what: most often that the
    request was never presented to the Loom. A rejection is always `relay`: it
    adopts nothing, so there is no change for the Loom to have checked. So is
    every case whose rows were written before the Loom recorded the request.
  - **What `ledger` does not mean.** It is a statement about signed bytes the
    Loom holds, not about the relay. The list that follows is still the relay's
    alone, for a case with `authority: "ledger"` too: before acting on one, a
    consumer that needs those facts asks the relay.
  - **What the Loom cannot establish.** Whether a signer's role permits a
    supersession; whether the relay received events in the Loom's order;
    whether the relay accepted the root at all (the case existing, being open,
    not self-review, the outcome's detail, a high-tier case needing a human);
    a case reopened by an appeal (a kind-31402 with an `e` tag marked
    `appeal`; `governance.rs:1395`, `:1730-1786`), after which the relay takes a
    fresh first-order decision because the case is `reopened`
    (`CASE_STATES_OPEN_TO_DECISION`, `governance.rs:1597`, `:1671`). The Loom
    does not read appeals and would mark that decision `case_already_decided`; and anything the relay holds that was never sent
    to the Loom. Settle those against the relay's decision chain.
  - **Later the same day.** `authority: "ledger"` also requires
    `LOOM_ATTEST_REQUESTERS`. An expiry counts only for the request it was
    recorded for, so a decision that read `proposal_expired` because of an expiry on
    another request reads as in force: `outcome`, `in_force`, `chain` and `refused`
    all move. A verb opposite to its proposal is refused
    (`decision_level_mismatch`), not in force. Added: `requester_rule`,
    `signed[].upgraded`, `signed[].finding` and `cases[].expiries`, and `upgrade` in
    the answer to `POST /loom/attest`.
  - **Changes of meaning in the response, 22 December 2026.** `authority:
    "ledger"` now requires the checked proposal; it used to be given to any
    single signer's undisputed chain, whatever it cited. `outcome` can be
    `approve`, or `null` beside a decision in force. A decision signed after the
    deadline is no longer in force. `case_id` is given in its one spelling. The
    lists are paged. Added: `signed[].action`, `request`, `subject`, `proposal`
    and `adopts`, `cases[].chain_length` and `refused_count`, and `page`.
  - **Changes of meaning in the response, 21 December 2026.** `in_force` is now the
    chain head, not "the signer's newest event"; `cases[].standing` holds one
    entry, not one per signer; `cases[].conflicting` is always `false` (a
    higher-rank supersession used to read as `conflicting: true` with no
    outcome). Added: `signed[].supersedes`, `signed[].relay_would_refuse`,
    `cases[].chain`, `cases[].refused`, `cases[].authority`, `cases[].reason`.
  - **Which relay this models.** The rules above are those of nostr-rust-forum's
    `main` at **138f63a8** (22 December 2026, contract revision 1.1), which contains 6cb84b88. A live
    relay running an older build keeps different rules: before 6cb84b88 there was
    no `case_already_decided` gate, so a same-signer second first-order decision
    was accepted and the newest `created_at` of that signer was the one stored;
    the refusal of late decisions is more recent still. `verify` then names the first
    decision where that relay holds the second. The Loom cannot see which build a
    relay runs; ask the relay which decision stands.
  - **Ledgers written before this version.** Rows written by the Loom at
    `origin/main` (7350f79 and earlier) record `event_id`, `event_sha256`,
    `event_action` and `event_created_at`, but not `event_supersedes` and not
    the signed event. Rows written now always carry `event_supersedes` (`null`
    for a first-order decision), so a row without the key is an old row. What
    `verify` does with one:
    1. If the row also keeps the complete signed event under `decision_event`
       (the Loom never wrote this; an operator may have added it) and that
       event has the row's `event_id` and `event_sha256`, the `supersedes`-marked
       `e` tag is read from it and the row is judged like any other.
    2. Otherwise the row cannot be told from a first-order decision. If it is
       the only decision of its case, it is read as one. If the case holds any
       other decision, the case reports `outcome: null`, an empty `standing`
       and `chain`, no row `in_force`, and `authority: "relay"` with a `reason`
       starting "recorded before this version: the relay is the authority".
       Before this rule, `verify` read such a supersession as a second
       first-order decision and named the **first** outcome, which is the one
       the relay had replaced.
    3. A row without `event_request` does not say which request it answers. Its
       case reports `authority: "relay"`, and an `approve` it recorded as a
       promotion reads `outcome: "approve"`, since it may have approved a
       demotion.
  - **The date bound, at read time.** A row whose event `created_at` is more
    than seven days after the moment the row was ledgered (the entry's `ts`) is
    marked `relay_would_refuse: "decision_event_created_at_out_of_window"` and
    is never in force, whatever its rank: it is skipped before any other rule,
    so it neither decides the case nor can be superseded. `POST` refuses such an
    event; this applies the same bound to rows ledgered before `POST` did. A
    refusal for a date is a fact about the clock, so it does not by itself make
    the case's `authority` `relay`. The same goes for `proposal_expired` and
    `decision_cites_no_request`, which follow from the event alone.
  Pinned by `a_second_first_order_decision_by_the_same_signer_is_recorded_but_never_in_force`,
  `the_loom_reads_its_own_arrival_order_for_two_first_order_decisions`,
  `a_second_signers_first_order_decision_on_a_decided_case_is_not_in_force`,
  `a_supersession_by_a_different_signer_is_the_head_with_the_relay_as_authority`,
  `an_event_dated_far_in_the_future_is_refused_and_nothing_is_recorded`,
  `only_a_date_more_than_seven_days_ahead_is_refused`,
  `an_event_dated_thirty_days_ago_is_recorded_and_stays_in_force`,
  `a_same_signer_supersession_dated_before_its_predecessor_is_one_the_relay_does_not_store`,
  `at_equal_created_at_a_same_signer_supersession_is_stored_only_with_the_lower_event_id`,
  `a_two_hop_chain_by_one_signer_is_followed_to_its_head`,
  `a_second_supersession_of_the_same_predecessor_is_marked_and_not_in_force`,
  `a_supersession_of_an_event_the_ledger_does_not_hold_is_marked_and_names_no_outcome`,
  `a_supersession_that_arrives_before_its_target_says_the_order_may_differ_at_the_relay`,
  `a_supersession_naming_a_decision_of_another_case_is_marked`,
  `the_supersedes_marker_is_read_as_the_relay_reads_it`,
  `an_old_supersession_whose_signed_event_is_kept_is_recovered_and_honoured`,
  `a_kept_event_that_is_not_the_one_the_row_names_is_not_trusted`,
  `an_old_supersession_with_no_stored_event_names_no_outcome_and_leaves_it_to_the_relay`,
  `a_lone_old_row_is_still_read_as_the_decision_in_force`,
  `a_promote_dated_decades_ahead_is_never_in_force_and_the_later_reject_is`,
  `a_decision_dated_inside_the_bound_at_the_time_it_was_ledgered_stays_in_force`,
  `a_row_written_now_records_event_supersedes_so_it_is_never_read_as_an_old_row`, and
  `two_contradictory_signed_decisions_for_one_case_are_both_ledgered_and_readers_see_both`,
  and, for the proposal, the deadline, the spellings and the pages, by
  `tests/decision_proposal.rs`.
- **A decision signed in time replaces an expiry; a late one does not.** A valid
  signed decision for a case that has an expiry row is ledgered either way. When
  it was signed before the proposal expired, however late it was delivered, its
  detail names the expiry row in `replaces_expiry` and the case's outcome is the
  signed decision; the expiry row stays in the chain as history. When it was
  signed after the deadline it is recorded, never in force, and the expiry
  stands. (Until 22 December 2026 it replaced the expiry too, which the forum's
  relay does not do.)
- **Self-signed decisions.** The relay refuses a decision by the key that signed
  the request. The Loom records one and reports `authority: "relay"` for it, when
  it has seen the request. Do not list an agent's key in the roster.
- **Revocation is by restart.** Both the token file and the roster are read at
  start. There is no expiry or rotation mechanism; rotate by editing the file
  and restarting.
- **Tokens are bearer secrets over plain HTTP.** The façade does not terminate
  TLS. On an untrusted network put it behind a TLS proxy or bind it to
  loopback.
- **`GET /health` stays open** and still reports the node's configuration and
  generation. It does not say whether tokens or the roster are on, with one
  exception: `attest_exposure`, a plain boolean (since 2026-12-21; it was an
  object `{"open_to_network", "reason"}`). `true` means: `LOOM_ATTEST_SIGNERS`
  and `LOOM_AUTH_TOKENS_FILE` are both unset **and** `LOOM_FACADE_BIND` is not a
  loopback address (127.0.0.0/8 or `::1`), so `POST /loom/attest` will ledger
  what any client that can reach the port sends. `false` means at least one of
  those holds. It is computed from this node's own configuration only, so it is
  **not a reachability test**: behind a reverse proxy or port forward that
  sends traffic to a loopback bind, `attest_exposure` reads `false` while the
  route is in fact reachable by whoever can reach the proxy. Treat `false` as
  "not open by this node's own settings", never as "closed". `/health` carries
  no sentence, no setting name, no bind address, no secret and no caller name:
  it needs no token, so it is not told to the people the sentence describes.
  The detailed warning (the two settings, the bind address and what to set)
  is in the start-up log only; no authenticated route repeats it, because with
  tokens off, which is the state in question, no route is authenticated. The
  shipped `deploy/compose.profile-a.yml` reads `true` until an operator sets
  one of them. `/health` also reports build and data-directory paths
  (`build.ruvector_path`). Of the graph it gives counts and one fixed sentence when
  the graph did not load; the text of a statement that was left out or refused is
  only in `GET /loom/generation`, shortened.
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
