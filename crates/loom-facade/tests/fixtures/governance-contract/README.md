# Shared governance vectors

Copied byte for byte from `contracts/governance/v1/` of the public repository
`DreamLab-AI/nostr-rust-forum`, whose crate `nostr-bbs-core` is the only author
of the contract. Never edit them here.

- Source commit: `138f63a8dc64356ed19ce0b0d0875ee2e7b8fab6`
- Contract revision: `1.1` (`manifest.json`). `GET /loom/generation` reports the
  revision and commit under `attest.governance_contract`.
- Hashes: `SHA256SUMS`. `tests/decision_proposal.rs` pins the same hashes and
  the commit, and fails when a file differs from them.

To take a newer version, copy the files from the forum at a named commit, then
update the commit here, the pins in the test and `CONTRACT_REVISION` and
`CONTRACT_COMMIT` in `src/routes/proposal.rs`.
