# ADR-0134: A member reaches its coordinator, and a node, at several addresses

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-29
- **Deciders:** project owner
- **Related:** [ADR-0027](0027-trust-between-nodes.md) (a node is known by its key, wherever it is reached), [ADR-0031](0031-a-coordinator-places-lanes.md) (joining; data goes directly), [ADR-0034](0034-a-machine-can-belong-to-several-pools.md) (a membership per pool), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md), [ADR-0113](0113-the-share-switch-runs-the-node-agent.md) (the address toward the coordinator)

## Context

A membership held one address, the one the machine joined at, and nothing
changed it. When the coordinator's IP changed, a member was cut off: joining
again at the new address failed too, since the coordinator's certificate
names only the addresses given to `devstack node init`. A member outside the
coordinator's network, connected over a mesh VPN, needs another address for
the same coordinator, and for the nodes, as its lanes' data goes to them
directly.

## Decision

The owner approved the points in the conversation on **2026-12-29**, points
1–6:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | concept | A membership has an ordered list of addresses of one coordinator; key, approval and name stay | A second membership for the second address: a new approval, the machine in the pool twice | Medium: members' files hold lists |
| 2 | trust | Whatever address is dialled, the certificate must come from the pool's CA **and** name the host the machine joined at. If this were wrong, another member could answer as the coordinator | The CA alone (it signs members' certificates too, good for servers); a new server certificate at each change of address | Low |
| 3 | concept | devstack uses the first address that answers, and changes by itself when it goes | Switching by hand; recognising the network | Low |
| 4 | contract | `devstack pool address [<url>…] [--pool <name>]` shows or replaces the list; `member.json` gets optional fields, and an older devstack uses the first address | Joining again at the new address | Medium |
| 5 | term | The pool area shows the addresses, marks the one in use and changes them | The CLI only | Low |
| 6 | contract | Nodes report further addresses too, and the requester uses the first that answers | Setting each node to its VPN address once | High: the pool protocol |

Decided by the agent alone, told the owner before: an address that does not
answer is kept with a warning (the VPN's is entered in the office), one where
something else answers is refused; a write goes to another address only when
no connection came about.

Decided by the agent alone while building:

- The addresses are asked at once; one further up the list may answer 300 ms
  later and still wins. The answer is kept per process: for good for the
  first, five minutes for another, until it fails.
- An address the list already had is kept even when something else answers
  there: in another network the office's address may be a stranger's machine.
- The share switch gives the node one address toward each of the
  coordinator's, and starts the agent again when those change. An agent that
  only lets its lanes finish is told one, as it may be of an earlier release.
- The coordinator passes on at most seven further addresses of a node, only
  `https://<host>[:<port>]`, and none of a machine no admin granted.
- With several addresses, or one the certificate does not name, a request
  does not go through an HTTP proxy.

## Alternatives considered

- **A new certificate for the coordinator at each change.** It needs someone
  on the coordinator, and a member could still not be told the new address.
  It remains the way for machines that *join* at a new address, which this
  does not cover: a joining machine has no earlier name to check.
- **One VPN address for everybody.** Works today without any of this, and
  every member needs the VPN then, in the office too.

## Consequences

- A coordinator can move without its members asking to join again; each
  member changes its own address.
- An older coordinator drops a node's further addresses, an older requester
  does not read them: both use the first.

## Enforced by

`crates/devstack-node/src/tls.rs` (`dial`, `find`: which address answers, the
name checked), `crates/devstack-node/src/member.rs` (`Membership::addresses`,
`name_checked`, `Local::set_addresses`, `through`),
`crates/devstack-node/src/coordinator.rs` (`NodeRef::also_at`, `report`),
`crates/devstack-hub/src/nodehost.rs` (`node_apis`),
`ui/src/components/PoolAddresses.vue`; tests in
`crates/devstack-node/tests/addresses.rs` and `node.rs`.
