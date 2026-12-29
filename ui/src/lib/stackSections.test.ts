import { beforeEach, describe, expect, it } from 'vitest';
import { persist } from './persist';
import { divideStacks, forgetSection, rereadSections, useSections, type SectionFacts, type StackSection } from './stackSections';

type S = { id: string };
const stacks = (...ids: string[]): S[] => ids.map((id) => ({ id }));
const facts = (f: Partial<{ running: string[]; favourites: string[]; assigned: Record<string, string>; opened: Record<string, number>; edited: Record<string, number> }> = {}): SectionFacts<S> => ({
  running: (s) => !!f.running?.includes(s.id),
  favourite: (s) => !!f.favourites?.includes(s.id),
  assigned: (s) => f.assigned?.[s.id] ?? null,
  opened: f.opened ?? {},
  edited: f.edited ?? {},
});
const shown = (parts: ReturnType<typeof divideStacks<S>>) => parts.map((p) => [p.name, p.stacks.map((s) => s.id).join(' ')]);

const running: StackSection = { id: 's1', name: 'Now', rule: 'running' };
const opened: StackSection = { id: 's2', name: 'Lately', rule: 'opened' };
const edited: StackSection = { id: 's3', name: 'Touched', rule: 'edited' };
const tools: StackSection = { id: 's4', name: 'Tools' };
const apps: StackSection = { id: 's5', name: 'Apps' };

beforeEach(() => {
  localStorage.clear();
  rereadSections();
});

describe('the division of the stacks', () => {
  it('has no heading while there is no section, favourites or not', () => {
    expect(shown(divideStacks(stacks('a', 'b'), [], facts({ favourites: ['a'], running: ['b'] })))).toEqual([[null, 'a b']]);
  });

  it('lists each stack once, in the first section that takes it', () => {
    const parts = divideStacks(
      stacks('a', 'b', 'c', 'd', 'e', 'f'),
      [tools, apps, edited, opened, running],
      facts({
        running: ['a'],
        favourites: ['a', 'b'],
        opened: { a: 9, b: 8, c: 7 },
        edited: { c: 9, d: 8 },
        assigned: { a: 's4', d: 's4', e: 's5' },
      }),
    );
    expect(shown(parts)).toEqual([
      ['Now', 'a'],
      ['Favourites', 'b'],
      ['Lately', 'c'],
      ['Touched', 'd'],
      ['Apps', 'e'],
      ['Other', 'f'],
    ]);
  });

  it('leaves out what is empty, and returns a stopped stack to its section', () => {
    const f = { assigned: { a: 's4' } };
    expect(shown(divideStacks(stacks('a', 'b'), [running, tools], facts({ ...f, running: ['a'] })))).toEqual([['Now', 'a'], ['Other', 'b']]);
    expect(shown(divideStacks(stacks('a', 'b'), [running, tools], facts(f)))).toEqual([['Tools', 'a'], ['Other', 'b']]);
  });

  it('takes the five most recent of all, in the order of the list: a start moves its own row only', () => {
    const times = { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6 };
    const all = stacks('a', 'b', 'c', 'd', 'e', 'f', 'g');
    expect(shown(divideStacks(all, [running, opened], facts({ opened: times })))).toEqual([['Lately', 'b c d e f'], ['Other', 'a g']]);
    expect(shown(divideStacks(all, [running, opened], facts({ opened: times, running: ['f'] })))).toEqual([['Now', 'f'], ['Lately', 'b c d e'], ['Other', 'a g']]);
  });
});

describe('the sections kept in this browser', () => {
  it('adds, renames, assigns and removes, and survives a reload', () => {
    const s = useSections();
    const made = s.add(' Tools ');
    s.assign('a', made.id);
    s.fold(made.id, true);
    s.rename(made.id, 'Helpers');
    rereadSections();
    expect(s.of('a')).toEqual({ id: made.id, name: 'Helpers' });
    expect(s.isFolded(made.id)).toBe(true);
    s.remove(made.id);
    expect(s.of('a')).toBeNull();
    // A section made later may get the same id: it starts empty and open.
    const next = s.add('New');
    expect(s.assignedTo(next.id)).toEqual([]);
    expect(s.isFolded(next.id)).toBe(false);
  });

  it('has one section per rule', () => {
    const s = useSections();
    const first = s.add('Now', 'running');
    expect(s.add('Again', 'running')).toEqual(first);
    expect(s.list.value).toHaveLength(1);
    expect(s.byHand.value).toEqual([]);
  });

  it('refuses an empty name and one in use, whatever the case', () => {
    const s = useSections();
    const tools = s.add('Tools');
    expect(s.nameProblem('  ')).toBe('Enter a name.');
    expect(s.nameProblem('tools')).not.toBeNull();
    expect(s.nameProblem('favourites')).not.toBeNull();
    expect(s.nameProblem('TOOLS', tools.id)).toBeNull();
  });

  it('forgets a removed stack', () => {
    const s = useSections();
    s.assign('a', s.add('Tools').id);
    forgetSection('a');
    expect(persist.get('sidebar.sectionOf')).toEqual({});
  });

  it('reads what is no section as none', () => {
    persist.set('sidebar.sections', [{ id: 's1', name: 'Tools' }, { id: 's2', name: 'Later', rule: 'unknown' }, 'x', null]);
    persist.set('sidebar.sectionOf', ['x']);
    rereadSections();
    expect(useSections().list.value).toEqual([{ id: 's1', name: 'Tools' }]);
    expect(useSections().of('a')).toBeNull();
  });
});
