# ADR-0130: The pool speaks TLS with aws-lc-rs and a post-quantum key exchange

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-14
- **Deciders:** project owner
- **Related:** [ADR-0027](0027-trust-between-nodes.md) (pinned keys), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #720

## Context

devstack built every TLS connection with rustls on *ring*. rustls 0.23.48
deprecated *ring*'s provider for lacking a post-quantum key exchange, and
ureq 3.6.0 made aws-lc-rs the provider of its default `rustls` feature: taking
it as it came would have put a second crypto library into every binary
beside *ring*, with the pool's servers still on *ring*. The pool's links
carry worktree files, logs and tunnels between members, nodes and the
coordinator, often over the internet, where traffic recorded today could be
decrypted by a quantum computer later.

A spike measured the cost before the card: the release workflow built all
five targets (Windows, Linux musl x86_64 and aarch64, macOS arm64 and the
x86_64 cross build) without new tools; the archives grew by 2.5 to 4.8 %
(0.5 to 0.8 MB compressed); release build times stayed within their usual
spread; CI jobs took about one to one and a half minutes longer.

## Decision

The owner approved the points in the conversation on **2026-12-14**, all
four:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | trust | Every TLS connection of the pool (coordinator, nodes, members, tunnels) uses aws-lc-rs and prefers X25519MLKEM768; without it, an attacker who records the traffic today could decrypt it with a later quantum computer | *ring* without a post-quantum key exchange | Low: features and one function |
| 2 | trust | Hybrid, not exclusive: a peer without ML-KEM (a member on an older devstack) gets X25519, so mixed pools keep working | Post-quantum only, which would lock out older members | Medium: a later "post-quantum only" breaks older members |
| 3 | concept | One crypto provider for all of devstack's TLS and certificates: the pool's servers, the ureq clients on their default, the certificates rcgen makes; no second library | Taking ureq 3.6 alone (*ring* and aws-lc side by side) | Low |
| 4 | contract | Every binary contains aws-lc, a C library; building devstack needs a C compiler on every platform (on Windows with the NASM objects aws-lc-sys ships) | A pure Rust and assembly build with *ring* | Low: back to *ring* through the same place |

Decided by the agent alone (not asked):

- rustls with the feature `prefer-post-quantum`, so the hybrid group comes
  first in every client's offer.
- rcgen on aws-lc too, so that *ring* is not built at all.
- The test binaries on Windows now export symbols and the linker says so
  (`linker_messages`, one warning per test binary); it is noise, clippy and
  the CI do not fail on it, and nothing is done about it.

## Built

- `Cargo.toml`: rustls, tokio-rustls and rcgen with `aws-lc-rs` instead of
  `ring`; ureq 3.6 on its default.
- `crates/devstack-node/src/tls.rs`: `provider()` returns aws-lc-rs's,
  still the only place that names it; the test
  `the_pool_negotiates_a_post_quantum_key_exchange` makes a handshake with
  the pool's server and client configuration and asserts X25519MLKEM768.
- `docs/pool.md`: the key exchange.

## Consequences

- Recorded pool traffic is protected against a later quantum computer once
  both ends run this release; with an older member, the key exchange is
  X25519 as before.
- *ring* is gone from the build; a future rustls without it changes nothing.
- A machine that builds devstack from source needs a C compiler, as the
  release and CI runners already have.
