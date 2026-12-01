# ADR-0122: Profiles extend each other

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-01
- **Deciders:** project owner
- **Related:** [ADR-0041](0041-a-profile-says-how-a-lane-runs-for-a-purpose.md) (profiles), [ADR-0058](0058-a-profile-can-leave-out-containers-and-services.md) (`skip`), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #661, pull requests #663 and #667

## Context

A downstream stack has nine profiles: a light default and one per domain.
Each repeated a `skip` list of 10 to 15 entries that differed from its
siblings by two or three names, and the same block of `env` overrides that
switch off integrations of skipped containers. Adding a container meant
editing all nine, and a missed one showed only when someone started that
profile.

## Decision

The owner approved the points in the conversation on **2026-12-01**, all
five:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | `[profiles.<name>] extends = "base"` or a list; resolved when the file loads into a flat profile, so daemon, hub, dashboard and `devstack check` see nothing new | Named fragments (`[profile_parts.*]`): a second notion beside "profile" | Low: the key goes, files write profiles out again |
| 2 | contract | `env` and `services.<svc>` (with its `env` and `forward`) merge key by key, the own value wins; `workers`, `data`, `command`, `description`, `autostart` and the parts of `need`: own value, else the inherited one; a list applies left to right, the profile itself last | A deep merge of `autostart` too (a selection, not a sum) | Low |
| 3 | contract | `skip` is the union of inherited and own entries; `unskip = [...]` takes inherited entries out; one that hits nothing inherited, or is in `skip` too, is an error | Replacing the list only, which keeps the repetition | Low |
| 4 | contract | An unknown base and a circle are errors of `devstack check`, with the chain in the path; a base stays a profile of its own, no "abstract" profile | `abstract = true` (can come later) | None |
| 5 | contract | The new keys are additive; `EXTENDS_SINCE = "0.56.0"` with a warning for an older `requires` | – | – |

Decided by the agent alone (not asked):

- A circle is reported at the profile whose `extends` closes it; a profile
  with a broken chain keeps only its own keys, so the rest is still checked.
- `unskip` in a profile without `extends` is an error.
- After the code review (#667): a profile that gives a service another
  `kind` takes none of the base's `run`, `stop`, `build`, `output`, `spa`,
  `forward`, `health` for it, only `cwd` and `env`; and
  `unskip = ["compose.<group>.<service>"]` takes one container out of an
  inherited `compose.<group>`.

## Built

- `crates/devstack-config/src/extends.rs`: `resolve` (called in `from_str`
  before validation), the merge rules, `split_group` for `unskip`.
- `crates/devstack-config/src/model.rs`: `Profile.extends`, `Profile.unskip`.
- `crates/devstack-config/src/validate.rs`: the `requires` warning.
- Tests in `crates/devstack-config/tests/profiles.rs`; `docs/stack-file.md`,
  the skill `devstack-config`.

## Consequences

- Each profile is checked as the stack its whole chain makes, so a problem
  in a base is reported for every profile that extends it.
- A file with `extends` or `unskip` should say `requires = "0.56.0"`.
