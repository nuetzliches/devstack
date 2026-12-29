# ADR-0135: The sidebar has sections the user makes, filled by hand or by a rule

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-29
- **Deciders:** project owner
- **Related:** [ADR-0084](0084-the-sidebar-orders-stacks-by-name-or-last-opened.md) (the order; point 3 amended here), [ADR-0086](0086-favourite-stacks-list-first.md) (favourites; point 1 amended here), [ADR-0102](0102-the-stacks-list-orders-by-last-commit-hides-stacks-and-filters.md) (the snapshot, hiding, the filter), [ADR-0109](0109-the-order-of-the-stacks-is-one-choice-for-the-sidebar-and-the-start-page.md), [ADR-0126](0126-the-hubs-summary-carries-each-trees-state.md) (the dots)

## Context

With twenty stacks and more, the sidebar is one long list. Favourites lift a
few to the top and hiding takes some out; what is left has no structure, and
the word "offline" on nearly every row takes the width the names need. The
owner asked for a way to group the stacks, and to have groups that fill
themselves by state.

## Decision

The owner approved the points in the conversation on **2026-12-29**, from
mocks of framed groups, flat sections and a division by state alone:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | term | The user makes and names **sections**; each is filled either by hand or by a rule. | "Group", which means Compose and service groups; built-in sections. | Low: UI code and texts. |
| 2 | concept | There are three rules: "Running" (all that runs, failing or not), "Recently opened" and "Recently edited" (the first 5 of each). | Filters the user combines; a section for all that needs attention. | Low: rules can be added. |
| 3 | concept | Each stack is listed once, in the first section that takes it: Running, Favourites, Recently opened, Recently edited, the ones filled by hand by name, Other. | Listing a stack twice; an order of the sections of one's own. | Low: an own order can be added. |
| 4 | concept | With "Running", a stack that starts or stops changes its section at once; this amends ADR-0084 point 3, only for who made that section. | A change on reload or on a click. | Low: UI code only. |
| 5 | concept | A stack is assigned by hand in its menu, "Move to section…"; favourites get a heading, which amends ADR-0086 point 1. | Dragging; favourites without a heading. | Low: UI code only. |
| 6 | contract | Sections, rules, assignments and what is folded live in the browser's `localStorage`. | The hub, for every browser of the machine. | Medium: moving them to the hub later loses them unless they are carried over. |
| 7 | concept | Sections are the sidebar's only; the start page and the stack switcher stay as they are. | Sections everywhere. | Low: can be extended. |

Decided on its own, not on the card:

- While there is no section, the list has no heading, not for favourites
  either: who makes none sees no change but the missing "offline".
- A stack counts as running while its daemon runs, while it starts, and while
  the shown stack restarts, so a restart does not send its row away and back.
- The recent rules take the first 5 of all listed stacks, those a section
  further up lists included. A start then moves one row, not a second one that
  fills the gap; the section may show fewer than 5. They go by the page's
  snapshot, as the orders do, and the heading's update button also shows when
  only a section would change.
- An assignment outlasts the rules: a stack that stops returns to its section.
  Assigning one that a section further up lists says so.
- A section without a stack has no heading but stays; the "New section" dialog
  lists those, to be renamed or removed. Each rule exists once.
- A folded section shows its count and the worst dot of its stacks. A route to
  a stack opens its section; the filter shows its matches whatever is folded.
- "offline" is gone from the row; the empty dot and the tooltip say it, and
  the word stays for screen readers. "idle" and "not set up" stay.

As built:

1. **The division.** `divideStacks` (`ui/src/lib/stackSections.ts`) divides
   the ordered list; each part keeps that order. It runs before the filter, so
   typing moves no stack to another section.
2. **Keys.** `devstack.sidebar.sections` (id, name, rule),
   `devstack.sidebar.sectionOf` (stack id to section id) and
   `devstack.sidebar.sectionsFolded`. A section with a rule this version does
   not know is left out. Removing a stack from the dashboard drops its
   assignment.
3. **Making one.** "New section…" in the sidebar's order menu, or in "Move to
   section…", which makes one filled by hand with the stack in it
   (`ui/src/components/StackSectionDialog.vue`). A heading's menu renames and
   removes it; removing keeps its stacks.

## Consequences

- With a "Running" section, a stack another program starts or stops moves a
  row while the user looks at the list. Who does not want that makes none.
- Each browser has its own sections, as it has its own favourites.
- The start page lists favourites first and knows no section: the two pages
  share the order (ADR-0109), not the division.

## Enforced by

- `ui/src/lib/stackSections.test.ts`, `ui/src/components/Sidebar.test.ts`
  (the tests under "sections").
