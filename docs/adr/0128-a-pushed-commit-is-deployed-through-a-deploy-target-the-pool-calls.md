# ADR-0128: A pushed commit is deployed through a deploy target the pool calls

- **Status:** Accepted (card in #702; points 2 and 4-7 re-cut and approved again the same day; point 7 amended 2026-12-11); built
- **Date:** 2026-12-11
- **Deciders:** project owner
- **Related:** [ADR-0003](0003-changes-flow-through-candidates.md) (candidates), [ADR-0013](0013-schema-changes-hold-promotion.md) (a held candidate), [ADR-0031](0031-a-coordinator-places-lanes.md) (the coordinator), [ADR-0033](0033-a-node-decides-what-runs-on-it.md) (who, which repositories), [ADR-0051](0051-a-pool-can-grow-by-nodes-a-provisioner-makes.md) (a service the coordinator calls), [ADR-0067](0067-a-change-at-runtime-says-who-made-it.md) (who did what), [ADR-0073](0073-a-pool-tells-its-members-what-changed-over-one-stream.md) (the event stream), [ADR-0088](0088-a-lane-shows-how-far-its-branch-is-ahead-and-behind.md) (local refs only), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #701, pull requests #702 to #705 and #707

## Context

A team that builds software for its customers often runs it for them too:
each customer's application in its own environments, `staging` and
`production`. The customer's developers use devstack. What they needed: from
devstack (the CLI, the dashboard, their coding agent) deploy a commit they
have pushed to an environment, see whether it went through, read its log,
and roll back, without ever holding a credential of the hosting.

The problem statement listed "production deployment" as a non-goal. How a
team deploys is its own: an image built in CI and pulled on a host, a
workflow, a PaaS, a control plane of its own. devstack cannot know these,
and should not be what production depends on. A first cut of the card had
devstack run an agent on the host that built and ran the commit; checked
against an operator's own plan it would have built on a production host and
duplicated the operator's agent, so its points 2 and 4 to 7 were cut again.

## Decision

The owner approved the points in the conversation on **2026-12-10**: points
1 and 3 as first shown, points 2 and 4 to 7 re-cut and approved again the
same day. Point 7 was amended on **2026-12-11**: the coordinator
authenticates with a bearer token, as it does to the provisioner.

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | concept | The non-goal "production deployment" is replaced by: devstack carries a pushed commit into an environment, it is not a hosting platform | Deploys wholly outside devstack; devstack as an orchestrator production depends on | High |
| 2 | term | A **deploy target** is a service the pool calls over a fixed protocol (deploy, status, log, confirm, rollback); devstack ships the protocol and its clients, not a hosting agent, and an operator's control plane implements it | A devstack agent that builds and runs on the host, beside the operator's own | Medium |
| 3 | contract | The stack file declares environments by name (`[environments.<name>]`: deployment Compose files without the dev overlay, `keep`, `entry`, `health`, `confirm`, `hold_if_changed`); it names no host, secret or grant, so a public repository can carry it | Targets defined only outside the repository; hosts and tokens in the stack file | Medium |
| 4 | trust | The pool grants deploys (members or tags × repository × environment × ref pattern, off by default); the target resolves the commit from a source it trusts itself (its own repository access, or an image whose revision is that commit) and never takes a tree or an image from the member | Grants on each target or in the stack file; uploading a tree or an image | High |
| 5 | trust | Where and how a deployment is built, and what it may run (hardening, isolation), is the target's: at least the node's model check, never the member's choice | Running whatever Compose a branch brings; the member choosing the build host | Medium |
| 6 | concept | A deployment's states are a candidate's (`building`, `starting`, `held`, `live`, `failed`); `confirm` and `hold_if_changed` hold it until a person confirms, which an agent cannot do, and a rollback returns to an earlier deployment | A state machine per adapter; unattended agent deploys to production | Medium |
| 7 | contract | An admin registers a target in the pool (its address and a bearer token the coordinator keeps, as with the provisioner), the pool's journal records every deploy, confirmation and rollback with who asked, and `deploy`, `deploy_status`, `deploy_logs` and `rollback` are offered on the CLI and over MCP | Credentials of the hosting on members' machines; an audit log only the target keeps | Medium |

Decided by the agent alone (not asked), each named in its pull request:

- **Stack file:** `keep` (a database must not run twice while a deployment
  starts beside the live one), `entry` (what a proxy switches), `project`
  and `services` beyond the card's list; `hold_if_changed` reuses ADR-0013's
  name. Nothing in the table expands.
- **Targets and grants:** a target serves one repository and names its
  environments; grants live on it (`who` × `environments` × `refs`, `*`
  matching any text). A target or an environment without a grant answers a
  member `404`. Confirming needs a grant for the held deployment's branch
  there; rolling back a grant for the environment. `http://` only on the
  coordinator's loopback. Errors: not reached or refusing the coordinator is
  `502`, the target's own refusal `409` with its sentence.
- **States** add `queued` and `replaced` to the card's five.
- **Finding the target** from a tree: its remote's path (`owner/name`), as
  pool skills match repositories (ADR-0079). What a tree deploys is read
  from local refs only (ADR-0088): HEAD's full id and the branch on the
  remote, refused when detached, without an upstream or ahead of it.
- **"Only a person confirms":** `devstack deploy confirm` refuses without a
  terminal and has no `--yes`; no MCP tool confirms; the dashboard asks
  before it sends. An agent typing into a terminal it controls is the same
  line `run_command`'s confirmation draws.
- **The event stream** has a `deploy` part per member (ADR-0073): the
  targets granted to them and a count of what went to each. A deployment's
  later states are the target's: the dashboard asks every 3 s only while one
  is under way.
- **The reference target** `devstack node deploy-target` is no hosting
  agent: per environment it runs the operator's command with the commit,
  branch and environment in its environment, one at a time, and reports its
  output and exit; `confirm = true` holds every deploy there; a rollback
  runs the same command with the earlier commit. It checks no
  `hold_if_changed`: that needs the commit's files, which a control plane
  reads and a command adapter does not. A program named with a path is the
  config file's folder's (on Windows `NoDefaultCurrentDirectoryInExePath`
  keeps a shell from looking in the current folder).

## Alternatives considered

- **Deploys stay wholly in the operator's CI.** devstack then offers nothing
  between "I pushed" and "it runs": no grant by the pool, no confirmation a
  person gives, no record in the pool of who deployed where.
- **A devstack agent on the host** (the first cut): it built and ran the
  commit beside the operator's own agent, on a production host, with access
  to the repository there. Rejected when checked against an operator's plan.
- **A pure MCP upstream per operator** (ADR-0069): agents get tools, but no
  CLI and dashboard of devstack's, no grant by the pool, and no confirmation
  an agent cannot give.
- **Mutual TLS to the target**: a stronger binding, but every target would
  have to verify client certificates; the provisioner's bearer token is what
  the pool already does (point 7, amended).

## Consequences

- devstack's scope grows by a protocol and its clients, not by hosting: an
  environment keeps running without devstack.
- An operator who already deploys writes a command (or implements the
  protocol in its control plane) and an admin registers the target; members
  then deploy with `devstack deploy to <env>`, the dashboard or their agent.
- A deployment's live state is only as fresh as the target answers; a
  target that pushes its changes to the coordinator would end the
  dashboard's polling, not in this decision.
- A compromised target, or one an admin points at the wrong place, runs
  what it wants in its environments: whoever runs it is a root of trust, as
  the provisioner is (ADR-0051 point 1).

## Enforced by

`crates/devstack-config/src/{model,validate}.rs` (`Environment`, its checks,
`ENVIRONMENTS_SINCE`); `crates/devstack-node/src/deploy.rs` (targets,
grants, the protocol, `serving`, `status`, `tree::head`, the mock target),
`coordinator.rs` (`/v1/deploy…`, `/v1/admin/deploy-targets`, the audit
actions `deploy`, `deploy-confirm`, `deploy-rollback`, `deploy-target`,
`deploy-target-remove`, the `deploy` event part), `deployadapter.rs` (the
reference target); `crates/devstack/src/deploycmd.rs` and `mcp.rs` (the CLI
and the MCP tools); `crates/devstack-hub/src/deploys.rs`;
`ui/src/components/StackDeploy.vue`, `PoolDeployTargets.vue`. Tests:
`crates/devstack-config/tests/stack_files.rs`
(`an_environment_says_what_runs…`, `a_wrong_environment_is_refused`),
`crates/devstack-node/tests/deploy.rs`, `tests/deployadapter.rs`,
`deploy::tree::tests::only_a_pushed_head_is_deployed`,
`ui/src/components/StackDeploy.test.ts`.
