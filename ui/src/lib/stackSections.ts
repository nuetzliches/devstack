// The sections of the sidebar's stack list (ADR-0135): made and named by the
// user, filled by hand (a stack's menu assigns it) or by a rule. Kept in this
// browser, as the order and the favourites are. Each stack is listed once, in
// the first section that takes it, from the top: running, favourites, last
// opened, last edited, the ones filled by hand by name, the rest. While the
// user made no section the list has no headings at all.
import { computed, ref } from 'vue';
import { persist } from './persist';

export type SectionRule = 'running' | 'opened' | 'edited';
export type StackSection = { id: string; name: string; rule?: SectionRule };

/** How many stacks "recently opened" and "recently edited" take. */
export const RECENT = 5;
/** The headings the list adds by itself; no section takes their names. */
export const FAVOURITES = { key: 'favourites', name: 'Favourites' } as const;
export const OTHER = { key: 'other', name: 'Other' } as const;

const SECTIONS_KEY = 'sidebar.sections';
const ASSIGNED_KEY = 'sidebar.sectionOf';
const FOLDED_KEY = 'sidebar.sectionsFolded';

const RULES: readonly SectionRule[] = ['running', 'opened', 'edited'];

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === 'object' && v !== null && !Array.isArray(v);

function readSections(): StackSection[] {
  const saved = persist.get<unknown>(SECTIONS_KEY);
  if (!Array.isArray(saved)) return [];
  return saved.filter(
    // A rule a newer dashboard wrote is left out, not shown as filled by hand.
    (x): x is StackSection => isObject(x) && typeof x.id === 'string' && typeof x.name === 'string' && (x.rule === undefined || RULES.includes(x.rule as SectionRule)),
  );
}
function readMap<T>(key: string): Record<string, T> {
  const saved = persist.get<unknown>(key);
  return isObject(saved) ? (saved as Record<string, T>) : {};
}

const sections = ref<StackSection[]>([]);
/** The section filled by hand each stack is assigned to, by stack id. */
const assigned = ref<Record<string, string>>({});
const folded = ref<Record<string, boolean>>({});
let read = false;
function load() {
  if (read) return;
  read = true;
  sections.value = readSections();
  assigned.value = readMap<string>(ASSIGNED_KEY);
  folded.value = readMap<boolean>(FOLDED_KEY);
}
/** Reads the browser's storage anew (tests). */
export function rereadSections(): void {
  read = false;
  load();
}

function saveSections(next: StackSection[]) {
  sections.value = next;
  persist.set(SECTIONS_KEY, next);
}
function saveAssigned(next: Record<string, string>) {
  assigned.value = next;
  persist.set(ASSIGNED_KEY, next);
}
function saveFolded(next: Record<string, boolean>) {
  folded.value = next;
  persist.set(FOLDED_KEY, next);
}
const without = <T>(all: Record<string, T>, drop: (key: string, value: T) => boolean) =>
  Object.fromEntries(Object.entries(all).filter(([k, v]) => !drop(k, v)));

const byName = (a: StackSection, b: StackSection) => a.name.localeCompare(b.name) || a.id.localeCompare(b.id);

/** The sections in the order they are listed: the rules' first, then by name. */
export function orderSections(list: readonly StackSection[]): StackSection[] {
  const at = (s: StackSection) => (s.rule ? RULES.indexOf(s.rule) : RULES.length);
  return [...list].sort((a, b) => at(a) - at(b) || byName(a, b));
}

export function useSections() {
  load();
  return {
    list: computed(() => orderSections(sections.value)),
    /** The sections a stack can be moved into. */
    byHand: computed(() => sections.value.filter((s) => !s.rule).sort(byName)),
    /** The section a stack is assigned to, whether or not it is listed there now. */
    of: (stack: string) => sections.value.find((s) => !s.rule && s.id === assigned.value[stack]) ?? null,
    /** Why a section cannot have this name, or null. */
    nameProblem(name: string, self?: string): string | null {
      const n = name.trim().toLowerCase();
      if (!n) return 'Enter a name.';
      const taken = [FAVOURITES.name, OTHER.name, ...sections.value.filter((s) => s.id !== self).map((s) => s.name)];
      return taken.some((t) => t.toLowerCase() === n) ? 'There is a section with this name already.' : null;
    },
    /** Adds a section; a rule has one section at most, so its existing one is returned. */
    add(name: string, rule?: SectionRule): StackSection {
      const same = rule && sections.value.find((s) => s.rule === rule);
      if (same) return same;
      const used = new Set(sections.value.map((s) => s.id));
      let n = sections.value.length + 1;
      while (used.has(`s${n}`)) n++;
      const made: StackSection = { id: `s${n}`, name: name.trim(), ...(rule ? { rule } : {}) };
      saveSections([...sections.value, made]);
      return made;
    },
    rename(id: string, name: string) {
      saveSections(sections.value.map((s) => (s.id === id ? { ...s, name: name.trim() } : s)));
    },
    /** Removes a section; its stacks are listed as if never assigned. */
    remove(id: string) {
      saveSections(sections.value.filter((s) => s.id !== id));
      // Its id may be given again: nothing of it stays.
      saveAssigned(without(assigned.value, (_, section) => section === id));
      saveFolded(without(folded.value, (key) => key === id));
    },
    /** Assigns a stack to a section filled by hand; null: to none. */
    assign(stack: string, id: string | null) {
      const rest = without(assigned.value, (key) => key === stack);
      saveAssigned(id === null ? rest : { ...rest, [stack]: id });
    },
    assignedTo: (id: string) => Object.keys(assigned.value).filter((stack) => assigned.value[stack] === id),
    isFolded: (key: string) => folded.value[key] === true,
    fold(key: string, on: boolean) {
      if ((folded.value[key] === true) !== on) saveFolded(on ? { ...folded.value, [key]: true } : without(folded.value, (k) => k === key));
    },
  };
}

/** A stack removed from the dashboard is assigned to no section any more. */
export function forgetSection(stack: string): void {
  useSections().assign(stack, null);
}

/** One part of the list: `name` is null when it has no heading. */
export type SectionPart<T> = { key: string; name: string | null; section: StackSection | null; stacks: T[] };

/** What decides where a stack is listed. The times are the page's snapshots, so opening or committing moves nothing. */
export type SectionFacts<T> = {
  running: (s: T) => boolean;
  favourite: (s: T) => boolean;
  assigned: (s: T) => string | null;
  opened: Record<string, number>;
  edited: Record<string, number>;
};

/**
 * `stacks` (in their order, which each part keeps) divided into the
 * sections, each stack once. Parts without a stack are left out. The recent
 * rules take the first `RECENT` of all stacks, those listed further up
 * included: a stack that starts then moves its own row only.
 */
export function divideStacks<T extends { id: string }>(stacks: readonly T[], list: readonly StackSection[], facts: SectionFacts<T>): SectionPart<T>[] {
  if (!list.length) return [{ key: 'all', name: null, section: null, stacks: [...stacks] }];
  const recent = (times: Record<string, number>) =>
    new Set(
      stacks
        .filter((s) => times[s.id] !== undefined)
        .sort((a, b) => times[b.id]! - times[a.id]!)
        .slice(0, RECENT)
        .map((s) => s.id),
    );
  const takes = (section: StackSection): ((s: T) => boolean) => {
    if (section.rule === 'running') return facts.running;
    if (!section.rule) return (s) => facts.assigned(s) === section.id;
    const ids = recent(section.rule === 'opened' ? facts.opened : facts.edited);
    return (s) => ids.has(s.id);
  };
  const ordered = orderSections(list);
  const part = (section: StackSection) => ({ key: section.id, name: section.name, section, takes: takes(section) });
  const parts = [
    ...ordered.filter((s) => s.rule === 'running').map(part),
    { ...FAVOURITES, section: null, takes: facts.favourite },
    ...ordered.filter((s) => s.rule !== 'running').map(part),
    { ...OTHER, section: null, takes: () => true },
  ].map((p) => ({ ...p, stacks: [] as T[] }));
  for (const s of stacks) parts.find((p) => p.takes(s))!.stacks.push(s);
  return parts.filter((p) => p.stacks.length).map(({ key, name, section, stacks }) => ({ key, name, section, stacks }));
}
