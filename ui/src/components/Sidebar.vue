<script setup lang="ts">
// Stacks and their worktrees (lanes, ADR-0024) as a sidebar: every stack the
// hub knows, by name or by when this browser last opened each, as the user
// chooses (#377; a click opens the stack's page, ADR-0081), and under
// each all of its trees, named by their branch: the lane `main` (the main
// working tree) first, then the others by name, started or not (of a stack
// whose daemon does not run, the hub lists them, ADR-0078); a click opens
// the lane's views. The highlight follows the route. Nothing moves when
// something starts or stops. A tree's state is its dot, as a
// stack's is. A stack's worktrees
// fold only with its toggle (or the header's fold all), never by navigating.
// The header also stops every running stack at once. The shown stack's lanes
// come live from its stream; the others' are read when the hub's list of
// stacks changes or it says a stack's worktrees did (no polling, ADR-0021,
// ADR-0078). A stack's menu (its
// "…" button, or a right click) starts, stops and removes it. A star marks a
// favourite: favourites list first (ADR-0086). The user can divide the list
// into sections, filled by hand or by a rule (ADR-0135).
import { storeToRefs } from 'pinia';
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue';
import { useRoute, useRouter } from 'vue-router';
import { api, paths, sharedId, v1 } from '@/api';
import type { LaneView, StackEntry } from '@/api/types';
import { act } from '@/lib/actions';
import { laneLabel, lastTab, MAIN, nodeLabel, runCounts, runsAnything, started } from '@/lib/lanes';
import { laneView, stackPage } from '@/lib/stackRoutes';
import { persist } from '@/lib/persist';
import { statusBucket } from '@/lib/status';
import {
  filterStacks,
  forgetFavourite,
  forgetHidden,
  forgetOpened,
  noteOpened,
  useFavourites,
  useHidden,
  useStackOrdering,
} from '@/lib/stackOrder';
import { divideStacks, forgetSection, useSections, type SectionPart, type StackSection } from '@/lib/stackSections';
import { useHub } from '@/stores/hub';
import { connectedTo, usePool } from '@/stores/pool';
import { useStack } from '@/stores/stack';
import { SHIFT_SKIP_HINT, useUi } from '@/stores/ui';
import AddStackDialog from './AddStackDialog.vue';
import GuestTile from './GuestTile.vue';
import ShareSwitch from './ShareSwitch.vue';
import Icon from './icons/Icon.vue';
import ShiftHint from './ShiftHint.vue';
import StackOrderMenu from './StackOrderMenu.vue';
import StackSectionDialog from './StackSectionDialog.vue';

const hub = useHub();
const stack = useStack();
const ui = useUi();
const router = useRouter();
const route = useRoute();
// The pool (ADR-0032): always in reach, with the requests waiting for an
// admin as a badge.
const pool = usePool();
onBeforeUnmount(pool.watch());
const poolHint = computed(() => {
  const o = pool.overview;
  if (!o) return '';
  if (!o.joined) return 'not joined';
  if (o.me?.state === 'pending') return 'waiting';
  const n = o.nodes ?? [];
  return `${n.filter((x) => x.online).length}/${n.length}`;
});
// Lanes others share with this machine (ADR-0035), listed as the stacks are;
// a click opens the lane read only, as one's own is shown (ADR-0040).
const sharedLanes = computed(() =>
  [...pool.shared].sort((a, b) => `${a.repo} ${a.lane} ${a.owner_name}`.localeCompare(`${b.repo} ${b.lane} ${b.owner_name}`)),
);
function sharedTitle(l: (typeof pool.shared)[number]): string {
  const node = l.pool === 'default' ? l.node.name : `${l.pool}:${l.node.name}`;
  const here = l.services.filter((s) => s.forwarded).map((s) => `${s.name} on localhost:${s.forwarded}`);
  // ADR-0053: nothing of it is forwarded here until one connects.
  const conn = here.length ? `connected: ${here.join(', ')}` : 'not connected: none of its ports is open here';
  return `${l.repo} · ${l.lane}\nshared by ${l.owner_name}, runs on ${node} · read only\n${conn}`;
}
const adding = ref(false);
/** Stacks whose worktrees are folded away: the toggle, and a stack whose last tree stopped. */
const collapsed = ref<Record<string, boolean>>(persist.get<Record<string, boolean>>('sidebar.collapsed') ?? {});
function toggle(id: string) {
  collapsed.value[id] = !collapsed.value[id];
  persist.set('sidebar.collapsed', collapsed.value);
}
/** Every stack's worktrees folded at once. */
function collapseAll() {
  for (const s of hub.stacks) collapsed.value[s.id] = true;
  persist.set('sidebar.collapsed', collapsed.value);
}
const allFolded = computed(() => hub.stacks.every((s) => collapsed.value[s.id]));
// A route to a lane (a link, a reload, a lane picked elsewhere) opens its
// stack, so the highlighted row is in sight. Only when the lane changes: a
// stack folded by hand while its lane shows stays folded across its tabs.
watch(
  // A string, not a pair: a new array would count every tab switch as a change.
  () => (typeof route.params.stack === 'string' && typeof route.params.lane === 'string' ? `${route.params.stack}/${route.params.lane}` : ''),
  () => {
    const id = route.params.stack;
    if (typeof id !== 'string' || typeof route.params.lane !== 'string' || !collapsed.value[id]) return;
    collapsed.value[id] = false;
    persist.set('sidebar.collapsed', collapsed.value);
  },
  { immediate: true },
);
// A stack folds away once its last tree stopped and its daemon ended with it
// (ADR-0095); not for a reload, which starts it again at once.
watch(
  () => Object.fromEntries(hub.stacks.map((s) => [s.id, s.running])) as Record<string, boolean>,
  (now, before) => {
    let folded = false;
    for (const [id, running] of Object.entries(now)) {
      if (running || before?.[id] !== true || collapsed.value[id]) continue;
      if (stack.id === id && stack.busy.stack === 'restart') continue;
      collapsed.value[id] = true;
      folded = true;
    }
    if (folded) persist.set('sidebar.collapsed', collapsed.value);
  },
);
/** The stacks that run, and are not stopping already. */
const runningStacks = computed(() => hub.stacks.filter((s) => s.running && !hub.stopping[s.id]));

// By name or by last opened, never by state: a start or a stop moves nothing
// in the list. Last opened is the snapshot taken when the page loaded or the
// choice was made, so opening a stack does not move it under the pointer.
// Favourites come first, and a star moves its stack at once.
const favourites = useFavourites();
// Last edited is a snapshot too: a commit moves no row while the page is open.
// The order is one choice with the start page's (StackOrderMenu, lib/stackOrder.ts).
const ordering = useStackOrdering(() => hub.stacks);
const ordered = computed(() => ordering.sort(hub.stacks));

// Hide (this browser only): a hidden stack leaves the list and waits under
// "Hidden"; it stays registered, which "Remove" does not.
const hidden = useHidden();
const showHidden = ref(false);
// The filter (the label opens it): stack name, repository folder, worktree.
// Kept in the ui store: the sidebar is mounted again, or the page reloaded,
// while the hub loads or updates; the filter stays as typed.
const { filterOpen: searching, filterQuery: query } = storeToRefs(ui);
const filterEl = ref<HTMLInputElement | null>(null);
const words = computed(() => query.value.toLowerCase().split(/\s+/).filter(Boolean));
const worktreeLabels = (s: StackEntry) => lanesOf(s).flatMap((l) => [laneLabel(l), l.name]);
const matched = computed(() => filterStacks(ordered.value, query.value, worktreeLabels));
/** The stacks listed: the filter's, the hidden ones apart. */
// A stack that runs is never listed as hidden: it would be missed.
const isHidden = (s: StackEntry) => hidden.has(s.id) && !s.running;
const stacks = computed(() => matched.value.stacks.filter((s) => !isHidden(s)));
const hiddenStacks = computed(() => matched.value.stacks.filter(isHidden));

// The sections (this browser only): each stack once, in the first that takes
// it. Divided before the filter, so typing moves no stack to another section.
const sections = useSections();
/** It runs, or is on its way up: a reload keeps it under "running", its daemon being away for a moment. */
const runsNow = (s: StackEntry) => s.running || !!hub.starting[s.id] || (stack.id === s.id && stack.busy.stack === 'restart');
const divide = (times: { opened: Record<string, number>; edited: Record<string, number> }) =>
  divideStacks(
    ordered.value.filter((s) => !isHidden(s)),
    sections.list.value,
    { running: runsNow, favourite: (s) => favourites.has(s.id), assigned: (s) => sections.of(s.id)?.id ?? null, ...times },
  );
const divided = computed(() => divide(ordering.snapshot.value));
/** The times known now would list a stack elsewhere: the heading offers to take them (ADR-0102, addendum 2026-11-23). */
const stale = computed(() => {
  if (ordering.stale.value) return true;
  if (!sections.list.value.some((s) => s.rule === 'opened' || s.rule === 'edited')) return false;
  const places = (parts: SectionPart<StackEntry>[]) => parts.map((p) => `${p.key}:${p.stacks.map((s) => s.id).join(',')}`).join(';');
  return places(divided.value) !== places(divide(ordering.live.value));
});
const partOf = (id: string) => divided.value.find((p) => p.stacks.some((s) => s.id === id)) ?? null;
/** The sections without a heading now: the dialog lists them, or they could not be removed. */
const unseen = computed(() => sections.list.value.filter((s) => !divided.value.some((p) => p.key === s.id)));
type Dotted = 'err' | 'warn' | 'on' | null;
/** What a folded section says of its stacks: the worst of their dots, nothing while none runs. */
function partDot(list: StackEntry[]): Dotted {
  const dots = list.map(stackDot);
  return (['err', 'warn', 'on'] as const).find((d) => dots.includes(d)) ?? null;
}
type Part = SectionPart<StackEntry> & { folded: boolean; count: number; dot: Dotted };
/** The list in parts: the sections (one without a heading while there is none), then the hidden stacks, folded until opened. */
const groups = computed<Part[]>(() => {
  const kept = new Set(stacks.value.map((s) => s.id));
  const filtering = words.value.length > 0;
  const parts = divided.value
    .map((p) => ({ ...p, stacks: p.stacks.filter((s) => kept.has(s.id)) }))
    .filter((p) => p.stacks.length)
    .map((p) => {
      // What the filter found shows, whatever is folded.
      const folded = p.name !== null && !filtering && sections.isFolded(p.key);
      return { ...p, folded, count: p.stacks.length, dot: folded ? partDot(p.stacks) : null, stacks: folded ? [] : p.stacks };
    });
  const hiddenPart = { key: 'hidden', name: 'Hidden', section: null, folded: !showHidden.value, count: hiddenStacks.value.length, dot: null, stacks: showHidden.value ? hiddenStacks.value : [] };
  return hiddenPart.count ? [...parts, hiddenPart] : parts;
});
function togglePart(p: Part) {
  if (p.key === 'hidden') showHidden.value = !showHidden.value;
  // Open for the filter only: a click would change what shows after it.
  else if (!words.value.length) sections.fold(p.key, !p.folded);
}
function unfoldPartOf(id: string) {
  const p = partOf(id);
  if (p) sections.fold(p.key, false);
}
// A route to a stack (a link, a reload, a stack picked elsewhere) opens its
// section, so its row is in sight; folded by hand after that, it stays so.
watch(
  () => (typeof route.params.stack === 'string' && hub.entry(route.params.stack) ? route.params.stack : ''),
  (id) => {
    if (id) unfoldPartOf(id);
  },
  { immediate: true },
);
/** A worktree matched, not the stack: only the matching worktrees show, open. */
const lanesMatch = (s: StackEntry) => matched.value.byWorktree.has(s.id);
const lanesShown = (s: StackEntry) =>
  lanesMatch(s) ? lanesOf(s).filter((l) => words.value.some((w) => [laneLabel(l), l.name].some((t) => t.toLowerCase().includes(w)))) : lanesOf(s);
function toggleSearch() {
  if (searching.value) return closeSearch();
  searching.value = true;
  void nextTick(() => filterEl.value?.focus());
}
function closeSearch() {
  searching.value = false;
  query.value = '';
}
// A stack shown is opened; the hub's list may arrive after the route.
watch(
  () => [route.params.stack, hub.stacks.length] as const,
  ([id]) => {
    if (typeof id === 'string' && hub.entry(id)) noteOpened(id);
  },
  { immediate: true },
);

/**
 * The worktrees of every stack, kept across navigation: replaced when news
 * arrives (the shown stack's stream, a read when the hub's list changes),
 * never emptied by a switch, so nothing folds or flickers.
 */
const known = ref<Record<string, LaneView[]>>({});
watch(
  () => [stack.lanesOf, stack.lanes] as const,
  ([sid, list]) => {
    // A daemon on its way out tells an empty list: a stopped stack's
    // worktrees come from the hub instead (below, and `loadAll`).
    if (sid && hub.entry(sid)?.running) known.value[sid] = list;
  },
  { immediate: true },
);
// The shown stack while it does not run: its worktrees as the hub lists them (ADR-0078).
watch(
  () => [stack.offlineLanesOf, stack.running, stack.offlineLanes] as const,
  ([sid, running, list]) => {
    // Only a list read for this stack: while a switch loads, the one before
    // is another stack's (its group would fold for a moment).
    if (sid && sid === stack.id && !running) known.value[sid] = list;
  },
  { immediate: true },
);
async function loadAll(list: StackEntry[]) {
  for (const s of list) {
    try {
      // A stack whose daemon runs knows its lanes; of one that does not, the
      // hub lists the worktrees, as lanes not started (ADR-0078).
      const res = await api().request<LaneView[]>('GET', s.running ? paths.api(s.id, v1.lanes) : paths.worktrees(s.id));
      // The shown stack's list comes from its stream: a read that started
      // before a change and answers after it must not overwrite it.
      if (res.ok && Array.isArray(res.body) && stack.lanesOf !== s.id) known.value[s.id] = res.body;
    } catch {
      /* keep what is known */
    }
  }
}
watch(
  () => hub.stacks.map((s) => `${s.id}:${s.running}`).join(','),
  () => void loadAll(hub.stacks),
  { immediate: true },
);
// A worktree added, removed or switched to another branch, in any stack
// (the hub looks, ADR-0078): that stack's lanes again.
watch(
  () => ({ ...hub.worktrees }),
  (now, before) => {
    const changed = hub.stacks.filter((s) => before && now[s.id] !== before[s.id]);
    if (changed.length) void loadAll(changed);
  },
);

/** Every worktree of a stack, by name: a lane that starts or stops keeps its place. */
function lanesOf(s: StackEntry): LaneView[] {
  return [...(known.value[s.id] ?? [])].sort((a, b) => laneLabel(a).localeCompare(laneLabel(b)));
}

/**
 * A tree's state comes live from the hub for every stack (ADR-0126): whether it runs
 * (the `summary` event's `trees`) and what needs attention in it (the
 * `attention` event: a failure red, a candidate held for promote yellow).
 * The sidebar kept the main tree's state as last seen while it was shown,
 * and counted a stack not shown yet as running while its daemon did: a
 * stack whose daemon ran for a lane showed `main` green until opened. A
 * candidate that builds or starts colours nothing: every save would flicker.
 * The hub's items are the only rule for red, the shown tree's too (point
 * 6): the sidebar's own read of its stream also counted a service the user
 * stopped or one held back by another's failure, and an unhealthy service
 * was red only while its tree was shown.
 */
const treeOf = (s: StackEntry, lane: string | null) => hub.glances[s.id]?.trees?.find((t) => t.lane === lane) ?? null;
function attentionIn(s: StackEntry, lane: string | null): 'err' | 'warn' | null {
  const items = hub.attention.filter((i) => i.stack === s.id && i.lane === lane);
  if (items.some((i) => i.level === 'error')) return 'err';
  return items.length ? 'warn' : null;
}
/**
 * Whether the main working tree runs something: the hub's word; before it
 * has one (an older hub, its stream not followed yet), the store's for the
 * stack shown, which does not count a service the main tree keeps for its
 * lanes (a singleton, ADR-0080); else while its daemon runs.
 */
function mainRuns(s: StackEntry): boolean {
  const t = treeOf(s, null);
  // The hub counts native services only: a tree without any runs by its
  // containers, which the store sees (code review before 0.58.0, finding 2).
  if (t && t.total > 0) return t.active;
  if (s.id === stack.id && stack.running && stack.mainView) return stack.mainActive;
  return s.running;
}
type Dot = 'on' | 'off' | 'warn' | 'err' | 'unknown';
/** Its daemon runs but nothing else: the main tree idle, no lane started. */
const stackIdle = (s: StackEntry) => s.running && !mainRuns(s) && !(known.value[s.id] ?? []).some(started);
/**
 * All of a stack's trees in one dot, for when they are not listed under it
 * (folded, or none): a failed start, else the worst of its trees' dots
 * (`mainDot`, `laneDot`), whose red and yellow come from the hub's
 * attention items, never from a tree's own stream (ADR-0126 point 6).
 */
function stackDot(s: StackEntry): Dot {
  if (!hub.reachable) return 'unknown';
  if (s.start_error) return 'err';
  // The worst of its trees' dots, as they show unfolded.
  const dots = [mainDot(s), ...(known.value[s.id] ?? []).map((l) => laneDot(s, l))];
  return (['err', 'warn', 'on'] as Dot[]).find((d) => dots.includes(d)) ?? 'off';
}
/** Its trees are listed under it (`main` at least): their dots say it, the stack's own would repeat them. */
const expanded = (s: StackEntry) => !collapsed.value[s.id] || lanesMatch(s);
function mainDot(s: StackEntry): Dot {
  if (!hub.reachable) return 'unknown';
  // A stack that does not run runs nothing, whatever was seen last.
  if (!s.running) return 'off';
  return attentionIn(s, null) ?? (mainRuns(s) ? 'on' : 'off');
}
const servedBy = (s: StackEntry) => (known.value[s.id] ?? []).find((l) => l.owns_main) ?? null;
/**
 * How many of a lane's services run: the shown lane's from its own stream,
 * which the list (the main tree's, not followed meanwhile) lags behind.
 */
function laneRuns(s: StackEntry, l: LaneView): number {
  if (s.id !== stack.id || stack.lane !== l.name || !stack.live || !stack.services.length) return l.running;
  return stack.services.filter((x) => statusBucket(x) !== 'idle').length;
}
/** How many of a lane's containers run, and of all: the shown lane's from its stream, as `laneRuns` does. */
function laneContainers(s: StackEntry, l: LaneView): [number, number] {
  if (s.id !== stack.id || stack.lane !== l.name || !stack.live || !stack.view) return [l.containers_running ?? 0, l.containers ?? 0];
  const all = stack.view.infra.flatMap((g) => g.containers).filter((c) => c.managed !== false);
  return [all.filter((c) => c.state === 'running').length, all.length];
}
/** A lane's state as a dot, like a stack's: the words are in its tooltip. */
function laneDot(s: StackEntry, l: LaneView): Dot {
  if (!hub.reachable) return 'unknown';
  if (l.moving?.error) return 'err';
  // The shown lane's own services, from its stream.
  // (A lane not started has no stream: the one shown is the main tree's.)
  if (!started(l)) return 'off';
  const attention = attentionIn(s, l.name);
  if (attention === 'err') return 'err';
  if (attention || l.node_error || l.notices?.length) return 'warn';
  const [cr, c] = laneContainers(s, l);
  // The hub's word whether it runs (its containers it does not count), else the list's.
  const t = treeOf(s, l.name);
  // A lane without native services runs by its containers, as `mainRuns` says.
  const runs = t && t.total > 0 ? t.active || cr > 0 : runsAnything({ running: laneRuns(s, l), services: l.services, containersRunning: cr, containers: c });
  return runs ? 'on' : 'warn';
}
function laneCounts(s: StackEntry, l: LaneView): string {
  const [cr, c] = laneContainers(s, l);
  return runCounts({ running: laneRuns(s, l), services: l.services, containersRunning: cr, containers: c });
}
function laneTitle(s: StackEntry, l: LaneView): string {
  const where = l.node ? `runs on ${nodeLabel(l)}` : `ports +${l.port_offset}`;
  if (l.moving?.error) return `${l.path}\n${l.moving.error}`;
  if (l.moving) return `${l.path}\n${l.moving.what}`;
  if (!started(l)) return `${l.path}\nnot started`;
  return `${l.path}\n${laneCounts(s, l)} · ${where}${l.owns_main ? ' · serves the main ports' : ''}`;
}

// Choosing where to go closes the drawer of a narrow screen.
function openStack(s: StackEntry) {
  ui.drawerOpen = false;
  endSearchAt(s);
  void router.push(stackPage(s.id));
}

// A lane (`null`: main) on the tab shown last. One not started is shown
// with its start options (here, a node, the pool), never started by
// navigating to it.
function openLane(s: StackEntry, lane: string | null) {
  ui.drawerOpen = false;
  endSearchAt(s);
  void router.push(laneView(s.id, lane, lastTab(route.name)));
}

// A stack or worktree picked from the filtered list ends the filter: the
// whole list shows again, scrolled so the pick stays in view.
function endSearchAt(s: StackEntry) {
  if (!searching.value) return;
  unfoldPartOf(s.id);
  closeSearch();
  void nextTick(() => document.querySelector(`.sidebar [data-stack="${s.id}"]`)?.scrollIntoView?.({ block: 'nearest' }));
}

const isCurrent = (s: StackEntry) => s.id === stack.id;
/** The stack's page is shown. */
const pageShown = (s: StackEntry) => route.name === 'stack' && route.params.stack === s.id;
/** That lane's views are shown (`main` for the main working tree). */
const laneShown = (s: StackEntry, lane: string) => route.params.stack === s.id && route.params.lane === lane;

// ------------------------------------------------------------ stack menu

/** A stack's menu; `moving`: its list of sections instead. */
const menu = ref<{ s: StackEntry; x: number; y: number; moving?: boolean } | null>(null);
/** The menu of a section's heading. */
const partMenu = ref<{ section: StackSection; x: number; y: number } | null>(null);
const menuEl = ref<HTMLElement | null>(null);
function openMenu(s: StackEntry, e: MouseEvent) {
  partMenu.value = null;
  menu.value = { s, ...menuPlace(e) };
  settleMenu();
}
function openPartMenu(section: StackSection, e: MouseEvent) {
  menu.value = null;
  partMenu.value = { section, ...menuPlace(e) };
  settleMenu();
}
function showSectionsMenu() {
  menu.value!.moving = true;
  settleMenu();
}
function menuPlace(e: MouseEvent): { x: number; y: number } {
  const at = e.type === 'contextmenu' ? { x: e.clientX, y: e.clientY } : (e.currentTarget as HTMLElement).getBoundingClientRect();
  const x = 'right' in at ? at.left : at.x;
  const y = 'bottom' in at ? at.bottom + 2 : at.y;
  return { x, y };
}
function settleMenu() {
  void nextTick(() => {
    // Inside the window, and its first entry focused for the keyboard.
    const el = menuEl.value;
    const m = menu.value ?? partMenu.value;
    if (!el || !m) return;
    const r = el.getBoundingClientRect();
    m.x = Math.max(4, Math.min(m.x, window.innerWidth - r.width - 4));
    m.y = Math.max(4, Math.min(m.y, window.innerHeight - r.height - 4));
    el.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus();
  });
}
function closeMenu() {
  menu.value = null;
  partMenu.value = null;
}
function onDown(e: PointerEvent) {
  if (menuEl.value && !menuEl.value.contains(e.target as Node)) closeMenu();
}
function onKey(e: KeyboardEvent) {
  if (e.key === 'Escape') {
    e.preventDefault();
    closeMenu();
  }
}
watch(() => !!(menu.value ?? partMenu.value), (m, before) => {
  if (m && !before) {
    document.addEventListener('pointerdown', onDown, true);
    document.addEventListener('keydown', onKey);
    window.addEventListener('blur', closeMenu);
  } else if (!m) {
    document.removeEventListener('pointerdown', onDown, true);
    document.removeEventListener('keydown', onKey);
    window.removeEventListener('blur', closeMenu);
  }
});
onBeforeUnmount(closeMenu);

async function stopStack(s: StackEntry) {
  closeMenu();
  // The shown stack's own stop knows its lanes and says what stays.
  if (isCurrent(s)) return void stack.stopStack();
  const ok = await ui.confirm({
    title: `Stop all of ${s.name}`,
    text: 'Every tree of this stack stops, main and its lanes, with their services and containers; its daemon ends with the last. Their volumes stay.',
    confirmLabel: 'Stop all',
    danger: true,
  });
  if (!ok) return;
  const r = await act({ label: `Stop ${s.name}`, path: paths.down(s.id, true, false, true), success: 'Stopping every tree…' });
  if (r.ok) hub.markStopping(s.id);
}
/** Stop all is sending its stops. */
const stoppingAll = ref(false);
/** Every stack that runs, after one question; the shown one is no exception. */
async function stopAll() {
  const list = runningStacks.value;
  if (!list.length) return;
  const ok = await ui.confirm({
    title: 'Stop all stacks',
    text: `${list.map((s) => s.name).join(', ')}: every tree of ${list.length === 1 ? 'this stack' : 'these stacks'} stops, main and its lanes, with their services and containers; their daemons end with them. Their volumes stay.`,
    confirmLabel: 'Stop all',
    danger: true,
  });
  if (!ok || stoppingAll.value) return;
  stoppingAll.value = true;
  try {
    for (const s of list) {
      const r = await act({ label: `Stop ${s.name}`, path: paths.down(s.id, true, false, true), success: `Stopping ${s.name}…` });
      if (r.ok) hub.markStopping(s.id);
    }
  } finally {
    stoppingAll.value = false;
  }
}
async function removeStack(s: StackEntry) {
  closeMenu();
  const ok = await ui.confirm({
    title: `Remove ${s.name}`,
    text: `It leaves the dashboard; its files and its stack file stay. It is listed again the next time it starts (devstack up in ${s.repo}).`,
    confirmLabel: 'Remove',
    danger: true,
  });
  if (!ok) return;
  const res = await act({ label: `Remove ${s.name}`, method: 'DELETE', path: paths.forget(s.id), success: `${s.name} removed from the dashboard` });
  if (!res.ok) return;
  persist.forgetStack(s.id);
  forgetOpened(s.id);
  forgetFavourite(s.id);
  forgetHidden(s.id);
  forgetSection(s.id);
  delete known.value[s.id];
  if (isCurrent(s)) void router.push('/');
}
/** Out of the list until shown again; a running stack stays (it would be missed). */
function hideStack(s: StackEntry) {
  closeMenu();
  hidden.hide(s.id);
  ui.toast('info', `${s.name} hidden`, 'Listed under Hidden at the end of the list (this browser only).');
  if (isCurrent(s)) void router.push('/');
}
function showStack(s: StackEntry) {
  closeMenu();
  hidden.show(s.id);
}
async function copyPath(s: StackEntry) {
  closeMenu();
  try {
    await navigator.clipboard.writeText(s.repo);
    ui.toast('info', 'Copied', s.repo);
  } catch {
    ui.toast('info', s.repo, 'Copying is not allowed here.');
  }
}
function toggleFavourite(s: StackEntry) {
  closeMenu();
  favourites.toggle(s.id);
}

// -------------------------------------------------------------- sections

/** The dialog that makes a section (with a stack to move into it) or renames one. */
const sectionDialog = ref<{ section: StackSection | null; stack: StackEntry | null } | null>(null);
function newSection(s: StackEntry | null) {
  closeMenu();
  sectionDialog.value = { section: null, stack: s };
}
function renameSection(section: StackSection) {
  closeMenu();
  sectionDialog.value = { section, stack: null };
}
function moveTo(s: StackEntry, section: StackSection | null) {
  closeMenu();
  sections.assign(s.id, section?.id ?? null);
  if (section) moved(s, section);
}
/** Opens the section the stack went to; says so when a section further up lists it for now. */
function moved(s: StackEntry, section: StackSection) {
  const at = partOf(s.id);
  if (at && at.key !== section.id) ui.toast('info', `${s.name} belongs to ${section.name}`, `It stays under ${at.name} as long as that takes it.`);
  else sections.fold(section.id, false);
}
function sectionMade(section: StackSection) {
  const s = sectionDialog.value?.stack;
  if (s) moved(s, section);
  // Nothing shows of an empty section: say where it went.
  else if (!partOfSection(section)) {
    ui.toast('info', `${section.name} added`, section.rule ? 'It shows as soon as a stack belongs to it.' : 'It shows once you move a stack into it: "Move to section…" in the stack\'s menu.');
  }
}
const partOfSection = (section: StackSection) => divided.value.some((p) => p.key === section.id);
async function removeSection(section: StackSection) {
  closeMenu();
  const names = hub.stacks.filter((s) => sections.of(s.id)?.id === section.id).map((s) => s.name);
  // A rule's section is made again in a moment; the stacks sorted into one by hand are not.
  if (names.length) {
    sectionDialog.value = null;
    const ok = await ui.confirm({
      title: `Remove the section ${section.name}`,
      text: `${names.join(', ')}: ${names.length === 1 ? 'this stack stays' : 'these stacks stay'} in the list, in no section of yours.`,
      confirmLabel: 'Remove',
      danger: true,
    });
    if (!ok) return;
  }
  sections.remove(section.id);
}
</script>

<template>
  <aside class="sidebar" aria-label="Stacks and worktrees" data-testid="sidebar">
    <div class="head head-row">
      <button
        type="button"
        class="head-label"
        :aria-expanded="searching"
        :title="searching ? 'Close the filter' : 'Filter by stack or worktree'"
        aria-label="Filter the stacks"
        data-testid="sidebar-filter-toggle"
        @click="toggleSearch"
      >
        Stacks<Icon name="search" :size="12" class="head-search" :class="{ on: searching }" />
      </button>
      <StackOrderMenu v-slot="o" menu-test-id="sidebar-order-menu" sections @new-section="newSection(null)">
        <button
          :ref="o.setButton"
          type="button"
          class="head-btn"
          :class="{ open: o.open }"
          :title="o.title"
          aria-label="Order of the stacks"
          aria-haspopup="menu"
          :aria-expanded="o.open"
          data-testid="sidebar-order"
          @click="o.toggle"
        >
          <Icon name="arrowUpDown" :size="14" />
        </button>
      </StackOrderMenu>
      <button
        v-if="stale"
        type="button"
        class="head-btn"
        title="The order has changed: update it"
        aria-label="Update the order of the stacks"
        data-testid="sidebar-order-refresh"
        @click="ordering.refresh()"
      >
        <Icon name="restart" :size="14" />
      </button>
      <button
        type="button"
        class="head-btn"
        title="Fold all stacks"
        aria-label="Fold all stacks"
        :disabled="allFolded"
        data-testid="sidebar-fold-all"
        @click="collapseAll()"
      >
        <Icon name="chevronsUp" :size="14" />
      </button>
      <button
        type="button"
        class="head-btn"
        :title="`Stop all stacks… (${SHIFT_SKIP_HINT})`"
        aria-label="Stop all stacks"
        :disabled="!runningStacks.length || stoppingAll"
        data-testid="sidebar-stop-all"
        @click="stopAll()"
      >
        <span v-if="stoppingAll" class="spinner sm" aria-hidden="true" /><template v-else><Icon name="power" :size="14" /><ShiftHint corner /></template>
      </button>
      <button type="button" class="head-btn" title="Add a stack…" aria-label="Add a stack" data-testid="sidebar-add-stack" @click="adding = true">
        <Icon name="plus" :size="14" />
      </button>
    </div>
    <div v-if="searching" class="filter-row">
      <span class="search">
        <Icon name="search" :size="13" class="muted" />
        <input
          ref="filterEl"
          v-model="query"
          class="input"
          placeholder="Filter stacks and worktrees"
          aria-label="Filter stacks and worktrees"
          data-testid="sidebar-filter"
          @keydown.esc.prevent="closeSearch"
        />
      </span>
    </div>
    <ul class="stacks">
      <template v-for="g in groups" :key="g.key">
      <li v-if="g.name !== null" class="part" :class="{ first: g === groups[0] }" :data-part="g.key">
        <div class="part-row" @contextmenu="g.section && ($event.preventDefault(), openPartMenu(g.section, $event))">
          <button
            type="button"
            class="item part-toggle"
            :aria-expanded="!g.folded"
            :title="g.key === 'hidden' ? 'Stacks hidden in this browser' : g.section?.rule ? 'Filled automatically' : undefined"
            :data-testid="g.key === 'hidden' ? 'sidebar-hidden-toggle' : 'sidebar-section'"
            @click="togglePart(g)"
          >
            <Icon :name="g.folded ? 'chevronRight' : 'chevronDown'" :size="13" />
            <span class="part-name truncate">{{ g.name }}</span>
            <Icon v-if="g.section?.rule" name="zap" :size="11" class="part-rule" />
            <span class="grow" />
            <span v-if="g.dot" class="dot" :class="g.dot" role="img" :aria-label="{ err: 'a failure', warn: 'needs attention', on: 'running' }[g.dot]" data-testid="sidebar-section-dot" />
            <span class="faint small tabular">{{ g.count }}</span>
          </button>
          <button
            v-if="g.section"
            type="button"
            class="more-btn"
            :class="{ open: partMenu?.section.id === g.section.id }"
            :aria-label="`More for the section ${g.name}`"
            aria-haspopup="menu"
            :aria-expanded="partMenu?.section.id === g.section.id"
            title="Rename, remove…"
            data-testid="sidebar-section-menu"
            @click.stop="partMenu?.section.id === g.section.id ? closeMenu() : openPartMenu(g.section, $event)"
          >
            <Icon name="more" :size="14" />
          </button>
          <span v-else class="more-space" />
        </div>
      </li>
      <li v-for="s in g.stacks" :key="s.id" class="stack" :class="{ current: isCurrent(s), 'is-hidden': g.key === 'hidden' }" :data-stack="s.id">
        <div class="stack-row" @contextmenu.prevent="openMenu(s, $event)">
          <button
            type="button"
            class="fold-btn"
            :aria-expanded="!collapsed[s.id]"
            :aria-label="`${collapsed[s.id] ? 'Show' : 'Hide'} the worktrees of ${s.name}`"
            :title="collapsed[s.id] ? 'Show worktrees' : 'Hide worktrees'"
            data-testid="sidebar-fold"
            @click="toggle(s.id)"
          >
            <Icon :name="collapsed[s.id] ? 'chevronRight' : 'chevronDown'" :size="13" />
          </button>
          <button
            type="button"
            class="item"
            :class="{ active: pageShown(s) }"
            :aria-current="pageShown(s) ? 'page' : undefined"
            :title="`${s.repo}\n${stackIdle(s) ? 'nothing runs, its daemon is up' : s.running ? 'running' : s.no_file ? 'not set up: its devstack.toml does not exist' : 'offline'} · right click for more`"
            data-testid="sidebar-stack"
            @click="openStack(s)"
          >
            <span v-if="hub.starting[s.id] || hub.stopping[s.id]" class="spinner sm" aria-hidden="true" />
            <span v-else-if="expanded(s)" class="dot-space" aria-hidden="true" />
            <span v-else class="dot" :class="stackDot(s)" aria-hidden="true" data-testid="sidebar-stack-dot" />
            <span class="label truncate">{{ s.name }}</span>
            <span v-if="!s.running && s.no_file" class="small not-set-up" data-testid="sidebar-stack-no-file">not set up</span>
            <!-- The empty dot and the tooltip say it to the eye. -->
            <span v-else-if="!s.running" class="sr-only">offline</span>
            <span v-else-if="stackIdle(s)" class="faint small" data-testid="sidebar-stack-idle">idle</span>
          </button>
          <button
            type="button"
            class="fav-btn"
            :class="{ on: favourites.has(s.id) }"
            :aria-pressed="favourites.has(s.id)"
            :aria-label="favourites.has(s.id) ? `Remove ${s.name} from favourites` : `Add ${s.name} to favourites`"
            :title="favourites.has(s.id) ? 'Remove from favourites' : 'Add to favourites: listed first (this browser only)'"
            data-testid="sidebar-stack-fav"
            @click.stop="favourites.toggle(s.id)"
          >
            <Icon name="star" :size="14" />
          </button>
          <button
            type="button"
            class="more-btn"
            :class="{ open: menu?.s.id === s.id }"
            :aria-label="`More for ${s.name}`"
            aria-haspopup="menu"
            :aria-expanded="menu?.s.id === s.id"
            title="Start, stop, remove…"
            data-testid="sidebar-stack-menu"
            @click.stop="menu?.s.id === s.id ? closeMenu() : openMenu(s, $event)"
          >
            <Icon name="more" :size="14" />
          </button>
        </div>
        <ul v-if="expanded(s)" class="lanes">
          <li>
            <button
              type="button"
              class="item lane"
              :class="{ active: laneShown(s, MAIN) }"
              :aria-current="laneShown(s, MAIN) ? 'page' : undefined"
              :title="`${s.repo}\nthe main working tree${servedBy(s) ? ` · ${laneLabel(servedBy(s)!)} serves the main ports` : ''}`"
              data-testid="sidebar-lane-main"
              @click="openLane(s, null)"
            >
              <span class="dot" :class="mainDot(s)" aria-hidden="true" />
              <span class="label truncate">main</span>
              <span v-if="s.running && mainRuns(s) && !servedBy(s)" class="pill sm ok" title="The main working tree serves the main ports" data-testid="sidebar-main-ports">main ports</span>
            </button>
          </li>
          <li v-for="l in lanesShown(s)" :key="l.name">
            <button
              type="button"
              class="item lane"
              :class="{ active: laneShown(s, l.name), idle: !started(l) }"
              :aria-current="laneShown(s, l.name) ? 'page' : undefined"
              :title="laneTitle(s, l)"
              data-testid="sidebar-lane"
              :data-lane="l.name"
              @click="openLane(s, l.name)"
            >
              <span v-if="l.moving && !l.moving.error" class="spinner sm" aria-hidden="true" />
              <span v-else class="dot" :class="laneDot(s, l)" aria-hidden="true" />
              <span class="label truncate">{{ laneLabel(l) }}</span>
              <span v-if="l.node" class="pill sm info" data-testid="sidebar-lane-node">{{ nodeLabel(l) }}</span>
              <span v-if="l.owns_main" class="pill sm ok" title="This lane serves the main ports" data-testid="sidebar-main-ports">main ports</span>
              <span
                v-if="l.notices?.length"
                class="pill sm"
                :class="l.notices.some((n) => n.level === 'error') ? 'danger' : 'warn'"
                :title="l.notices.map((n) => n.text).join('\n\n')"
                data-testid="sidebar-lane-notices"
                >!</span
              >
            </button>
          </li>
        </ul>
      </li>
      </template>
      <li v-if="query.trim() && !stacks.length && !hiddenStacks.length" class="empty" data-testid="sidebar-filter-empty">No stack or worktree matches.</li>
      <li v-else-if="!hub.stacks.length" class="empty">
        No stacks yet. <button type="button" class="link" @click="adding = true">Add one</button>, or run <code>devstack up</code> in a project.
      </li>
      <li v-else-if="!stacks.length && !query.trim()" class="empty" data-testid="sidebar-all-hidden">Every stack is hidden.</li>
    </ul>
    <template v-if="sharedLanes.length">
      <div class="head" data-testid="sidebar-shared">Shared with you</div>
      <ul class="stacks">
        <li v-for="l in sharedLanes" :key="`${l.pool}~${l.lease}`" class="stack" :class="{ current: stack.id === sharedId(l.pool, l.lease) }">
          <div class="stack-row">
            <span class="fold-space" />
            <button
              type="button"
              class="item"
              :class="{ active: stack.id === sharedId(l.pool, l.lease), idle: !connectedTo(l) }"
              :title="sharedTitle(l)"
              :data-connected="connectedTo(l)"
              data-testid="sidebar-shared-lane"
              @click="router.push(laneView(sharedId(l.pool, l.lease), null))"
            >
              <span class="dot" :class="connectedTo(l) ? 'on' : 'off'" aria-hidden="true" />
              <span class="label truncate">{{ l.repo }} · {{ l.lane }}</span>
              <span class="faint small truncate owner" data-testid="sidebar-shared-owner">{{ l.owner_name }}</span>
            </button>
            <span class="more-space" />
          </div>
        </li>
      </ul>
    </template>
    <div class="pool-block">
      <GuestTile />
      <ShareSwitch compact />
      <button
        type="button"
        class="item pool-item"
        :class="{ active: route.path.startsWith('/pool') }"
        :title="pool.dueAll ? `${pool.dueAll} waiting for an admin in the pools` : 'The machines that run lanes for each other'"
        data-testid="sidebar-pool"
        @click="router.push({ name: 'pool' })"
      >
        <Icon name="server" :size="14" class="branch" />
        <span class="label">Pools</span>
        <span v-if="pool.dueAll" class="pill sm warn" data-testid="sidebar-pool-badge">{{ pool.dueAll }}</span>
        <span v-else class="faint small tabular">{{ poolHint }}</span>
      </button>
      <button
        type="button"
        class="item pool-item"
        :class="{ active: route.name === 'upstreams' }"
        title="MCP servers your coding agents reach through devstack mcp, logged in once"
        data-testid="sidebar-upstreams"
        @click="router.push({ name: 'upstreams' })"
      >
        <Icon name="link" :size="14" class="branch" />
        <span class="label">MCP upstreams</span>
      </button>
      <button
        type="button"
        class="item pool-item"
        :class="{ active: route.name === 'skills' }"
        title="Skill sets your pools hand out, installed into your coding agents"
        data-testid="sidebar-skills"
        @click="router.push({ name: 'skills' })"
      >
        <Icon name="layers" :size="14" class="branch" />
        <span class="label">Skills</span>
        <span v-if="hub.skillsWaiting" class="pill sm warn" data-testid="sidebar-skills-badge">{{ hub.skillsWaiting }}</span>
      </button>
    </div>
    <AddStackDialog :open="adding" @close="adding = false" />
    <StackSectionDialog
      :open="!!sectionDialog"
      :section="sectionDialog?.section ?? null"
      :stack="sectionDialog?.stack ?? null"
      :unseen="unseen"
      @close="sectionDialog = null"
      @made="sectionMade"
      @rename="renameSection"
      @remove="removeSection"
    />
    <Teleport to="body">
      <div
        v-if="menu"
        ref="menuEl"
        class="ctx-menu"
        role="menu"
        :aria-label="`${menu.s.name}`"
        :style="{ left: `${menu.x}px`, top: `${menu.y}px` }"
        data-testid="sidebar-stack-menu-list"
      >
        <template v-if="menu.moving">
          <button
            v-for="x in sections.byHand.value"
            :key="x.id"
            type="button"
            class="opt"
            role="menuitemradio"
            :aria-checked="sections.of(menu.s.id)?.id === x.id"
            data-testid="sidebar-move-to"
            :data-section="x.id"
            @click="moveTo(menu!.s, x)"
          >
            <Icon v-if="sections.of(menu.s.id)?.id === x.id" name="check" :size="14" /><span v-else class="check-space" aria-hidden="true" />
            <span class="truncate">{{ x.name }}</span>
          </button>
          <button
            v-if="sections.byHand.value.length"
            type="button"
            class="opt"
            role="menuitemradio"
            :aria-checked="!sections.of(menu.s.id)"
            data-testid="sidebar-move-none"
            @click="moveTo(menu!.s, null)"
          >
            <Icon v-if="!sections.of(menu.s.id)" name="check" :size="14" /><span v-else class="check-space" aria-hidden="true" /> No section
          </button>
          <div v-if="sections.byHand.value.length" class="sep" role="separator" />
          <button type="button" class="opt" role="menuitem" data-testid="sidebar-move-new" @click="newSection(menu!.s)"><Icon name="plus" :size="14" /> New section…</button>
        </template>
        <template v-else>
        <button type="button" class="opt" role="menuitem" @click="(closeMenu(), openStack(menu!.s))"><Icon name="layers" :size="14" /> Open</button>
        <button v-if="menu.s.running" type="button" class="opt" role="menuitem" :disabled="!!hub.stopping[menu.s.id]" :title="`${SHIFT_SKIP_HINT}.`" data-testid="sidebar-menu-stop" @click="stopStack(menu!.s)"><Icon name="power" :size="14" /> {{ hub.stopping[menu.s.id] ? 'Stopping…' : 'Stop all…' }}<ShiftHint class="menu-hint" /></button>
        <button type="button" class="opt" role="menuitem" @click="copyPath(menu!.s)"><Icon name="copy" :size="14" /> Copy path</button>
        <button type="button" class="opt" role="menuitem" data-testid="sidebar-menu-fav" @click="toggleFavourite(menu!.s)">
          <Icon name="star" :size="14" /> {{ favourites.has(menu.s.id) ? 'Remove from favourites' : 'Add to favourites' }}
        </button>
        <button type="button" class="opt" role="menuitem" data-testid="sidebar-menu-move" @click="showSectionsMenu"><Icon name="list" :size="14" /> Move to section…</button>
        <button v-if="isHidden(menu.s)" type="button" class="opt" role="menuitem" data-testid="sidebar-menu-show" @click="showStack(menu!.s)">
          <Icon name="eye" :size="14" /> Show again
        </button>
        <button
          v-else
          type="button"
          class="opt"
          role="menuitem"
          :disabled="menu.s.running"
          :title="menu.s.running ? 'Stop it first: a running stack is not hidden' : 'Leave the list; it stays registered, listed under Hidden (this browser only)'"
          data-testid="sidebar-menu-hide"
          @click="hideStack(menu!.s)"
        >
          <Icon name="eyeOff" :size="14" /> Hide
        </button>
        <div class="sep" role="separator" />
        <button
          type="button"
          class="opt danger"
          role="menuitem"
          :disabled="menu.s.running"
          :title="menu.s.running ? 'Stop it first: a running stack is listed again at once' : `Remove it from the dashboard; nothing on disk changes. ${SHIFT_SKIP_HINT}.`"
          data-testid="sidebar-menu-remove"
          @click="removeStack(menu!.s)"
        >
          <Icon name="trash" :size="14" /> Remove from the dashboard…<ShiftHint v-if="!menu.s.running" class="menu-hint" />
        </button>
        </template>
      </div>
      <div
        v-else-if="partMenu"
        ref="menuEl"
        class="ctx-menu"
        role="menu"
        :aria-label="partMenu.section.name"
        :style="{ left: `${partMenu.x}px`, top: `${partMenu.y}px` }"
        data-testid="sidebar-section-menu-list"
      >
        <button type="button" class="opt" role="menuitem" data-testid="sidebar-section-rename" @click="renameSection(partMenu!.section)"><Icon name="file" :size="14" /> Rename…</button>
        <button type="button" class="opt danger" role="menuitem" title="Its stacks stay in the list" data-testid="sidebar-section-remove" @click="removeSection(partMenu!.section)"><Icon name="trash" :size="14" /> Remove the section</button>
      </div>
    </Teleport>
  </aside>
</template>

<style scoped>
.sidebar {
  display: flex;
  flex-direction: column;
  gap: 4px;
  padding: 12px 8px;
  border-right: 1px solid var(--border);
  background: var(--bg-elev);
  min-width: 0;
  overflow-y: auto;
}
.head {
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
  letter-spacing: 0.06em;
  color: var(--text-muted);
  padding: 4px 8px;
}
.head-row {
  display: flex;
  align-items: center;
  gap: 2px;
  padding-right: 2px;
}
.head-label {
  flex: 1;
  display: flex;
  align-items: center;
  gap: 6px;
  padding: 0;
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  letter-spacing: inherit;
  text-transform: inherit;
  text-align: left;
  cursor: pointer;
}
.head-label:hover {
  color: var(--text);
}
/* The magnifier shows when the label is pointed at (or focused), and while the filter is open. */
.head-search {
  opacity: 0;
}
.head-label:hover .head-search,
.head-label:focus-visible .head-search,
.head-search.on {
  opacity: 1;
}
@media (hover: none) {
  .head-search {
    opacity: 1;
  }
}
.filter-row {
  padding: 2px 4px 4px;
}
.search {
  display: flex;
  align-items: center;
  gap: 6px;
}
.search .input {
  flex: 1;
  min-width: 0;
}
/* A section's heading: a line and a quiet label, no frame around its stacks. */
.part {
  margin-top: 4px;
  padding-top: 4px;
  border-top: 1px solid var(--border);
}
.part.first {
  margin-top: 0;
}
.part-row {
  display: flex;
  align-items: center;
  gap: 2px;
}
.part-row > .part-toggle {
  gap: 6px;
  padding: 4px 8px 4px 3px;
  font-size: 12px;
  font-weight: 600;
  color: var(--text-muted);
}
.part-name {
  min-width: 0;
}
.part-rule {
  flex: none;
  color: var(--accent-text);
}
.check-space {
  width: 14px;
  flex: none;
}
.stack.is-hidden .stack-row > .item {
  color: var(--text-muted);
  font-weight: 400;
}
.head-btn,
.fav-btn,
.more-btn {
  display: grid;
  place-items: center;
  width: 24px;
  height: 24px;
  flex: none;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--text-muted);
  cursor: pointer;
}
.head-btn {
  position: relative;
}
.ctx-menu .menu-hint {
  margin-left: auto;
  padding-left: 12px;
}
.head-btn:disabled {
  color: var(--text-faint);
  cursor: default;
}
.head-btn:hover:not(:disabled),
.head-btn.open,
.fav-btn:hover,
.more-btn:hover,
.more-btn.open {
  background: var(--surface-hover);
  color: var(--text);
}
/* The "…" and the star show on hover and focus; a right click opens the
   same menu. A favourite's star always shows, filled. */
.fav-btn,
.more-btn {
  opacity: 0;
}
.fav-btn {
  width: 20px;
}
.stack-row:hover .fav-btn,
.stack-row:hover .more-btn,
.part-row:hover .more-btn,
.fav-btn:focus-visible,
.fav-btn.on,
.more-btn:focus-visible,
.more-btn.open {
  opacity: 1;
}
.fav-btn.on {
  color: var(--warn);
}
.fav-btn.on :deep(svg) {
  fill: currentColor;
}
@media (hover: none) {
  .fav-btn,
  .more-btn {
    opacity: 1;
  }
}
ul {
  list-style: none;
  margin: 0;
  padding: 0;
}
.stacks {
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.lanes {
  margin: 2px 0 6px;
  border-left: 1px solid var(--border);
  margin-left: 30px;
  padding-left: 4px;
}
.owner {
  flex: 0 1 auto;
  max-width: 45%;
  font-weight: 400;
}
.more-space {
  width: 24px;
  flex: none;
}
.item {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 6px 8px;
  border: 0;
  border-radius: 8px;
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
  min-width: 0;
}
.item:hover {
  background: var(--surface-hover);
}
.item.active {
  background: var(--accent-soft);
  color: var(--accent-text);
}
.stack-row > .item {
  font-weight: 600;
}
.lane.idle,
.item.idle {
  color: var(--text-muted);
}
.label {
  flex: 1;
  min-width: 0;
}
/* The branch is cut, not what holds the main ports. */
.lane .pill {
  flex: none;
}
.small {
  font-size: 11px;
}
.not-set-up {
  color: var(--warn-text);
}
.branch {
  color: var(--text-muted);
  flex: none;
}
.dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  flex: none;
}
.spinner.sm {
  width: 10px;
  height: 10px;
  border-width: 1.5px;
  color: var(--text-muted);
}
.dot.on {
  background: var(--ok);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--ok) 22%, transparent);
}
.dot.warn {
  background: var(--warn);
}
.dot.err {
  background: var(--danger);
}
.dot.unknown {
  background: var(--text-faint);
}
.dot-space {
  width: 8px;
  flex: none;
}
.dot.off {
  border: 1.5px solid var(--text-faint);
}
.empty {
  padding: 8px;
  color: var(--text-muted);
  font-size: 12px;
}
.link {
  border: 0;
  padding: 0;
  background: none;
  color: var(--accent);
  font: inherit;
  cursor: pointer;
}
.pool-block {
  margin-top: auto;
  padding-top: 10px;
  border-top: 1px solid var(--border);
  display: flex;
  flex-direction: column;
  gap: 4px;
}
.stack-row {
  display: flex;
  align-items: center;
  gap: 2px;
}
.fold-btn,
.fold-space {
  width: 20px;
  height: 24px;
  flex: none;
}
.fold-btn {
  display: grid;
  place-items: center;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: var(--text-muted);
  cursor: pointer;
}
.fold-btn:hover {
  background: var(--surface-hover);
  color: var(--text);
}
.ctx-menu {
  position: fixed;
  z-index: 60;
  min-width: 210px;
  padding: 4px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--bg-elev);
  box-shadow: var(--shadow-lg, 0 8px 24px rgb(0 0 0 / 0.25));
  display: flex;
  flex-direction: column;
}
.ctx-menu .opt {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 6px 10px;
  border: 0;
  border-radius: 6px;
  background: transparent;
  color: inherit;
  font: inherit;
  font-size: 13px;
  text-align: left;
  cursor: pointer;
}
.ctx-menu .opt:hover:not(:disabled),
.ctx-menu .opt:focus-visible {
  background: var(--surface-hover);
  outline: none;
}
.ctx-menu .opt:disabled {
  color: var(--text-faint);
  cursor: default;
}
.ctx-menu .opt.danger:not(:disabled) {
  color: var(--danger);
}
.ctx-menu .sep {
  height: 1px;
  margin: 4px 2px;
  background: var(--border);
}
</style>
