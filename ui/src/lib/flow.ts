// The Skills page's flow (#482): the hooks of the skills switched on, by when
// they give their text, and what the agents' activity says about them. Pure,
// so the page and its tests share it.
import type { ActivityRecord, ActivitySession, HookDetail, HookEvent, HookRef, PoolSkillsState } from '@/api/types';

/** A hook in the flow. */
export type FlowNode = {
  key: string;
  pool: string;
  set: string;
  skill: string;
  hook: HookDetail;
  /** Its skill's colour, 0 to 5. */
  color: number;
};

export type PhaseId = 'start' | 'prompt' | 'answer' | 'subagent-start' | 'subagent-stop' | 'lane-stop' | 'end';

/** A phase of a session and the hooks that give their text in it. */
export type Phase = {
  id: PhaseId;
  title: string;
  trigger: string;
  /** The prompt's hooks, by pattern; the others' in one group without one. */
  groups: { pattern: string | null; nodes: FlowNode[] }[];
};

export const COLORS = 6;

/** A hook's key: where it is. */
export const refKey = (r: HookRef) => `${r.pool}/${r.set}/${r.skill}#${r.index}`;

/** The hooks of every skill switched on of an accepted set, each skill in its own colour. */
export function flowNodes(state: PoolSkillsState | null): FlowNode[] {
  if (!state) return [];
  const colors = new Map<string, number>();
  const out: FlowNode[] = [];
  for (const s of state.sets) {
    if (s.state !== 'accepted') continue;
    for (const k of s.skills) {
      if (k.enabled === false || !k.hook_details?.length) continue;
      if (!colors.has(k.name)) colors.set(k.name, colors.size % COLORS);
      for (const hook of k.hook_details) {
        out.push({ key: refKey({ pool: s.pool, set: s.set, skill: k.name, index: hook.index }), pool: s.pool, set: s.set, skill: k.name, hook, color: colors.get(k.name)! });
      }
    }
  }
  return out;
}

const PHASES: { id: PhaseId; event: HookEvent; title: string; trigger: string }[] = [
  { id: 'start', event: 'session-start', title: 'A session starts', trigger: 'every new session, and again after its context was cleared' },
  { id: 'prompt', event: 'prompt-submit', title: 'A prompt matches', trigger: 'you send a prompt that matches the hook\'s pattern' },
  { id: 'answer', event: 'stop', title: 'An answer ends', trigger: 'the agent finished an answer: the hook calls its upstream\'s tool, nothing reaches the agent' },
  // #752: a sub-agent's start and end, tool hooks only.
  { id: 'subagent-start', event: 'subagent-start', title: 'A sub-agent starts', trigger: 'the agent started a sub-agent: the hook calls its upstream\'s tool, nothing reaches either' },
  { id: 'subagent-stop', event: 'subagent-stop', title: 'A sub-agent ends', trigger: 'a sub-agent finished, also one that ran in the background after the answer: the hook calls its upstream\'s tool' },
  { id: 'lane-stop', event: 'lane-stop', title: 'A lane stops', trigger: 'devstack lane stop, or the agent\'s lane_stop: the text follows its output' },
  { id: 'end', event: 'session-end', title: 'A session ends', trigger: 'the agent ends the session: devstack notes it, the next session in the same working tree gets the text' },
];

/** The four phases with their hooks; a phase without any is left out. */
export function phases(nodes: FlowNode[]): Phase[] {
  const out: Phase[] = [];
  for (const p of PHASES) {
    const mine = nodes.filter((n) => n.hook.event === p.event);
    if (!mine.length) continue;
    const groups: Phase['groups'] = [];
    for (const n of mine) {
      const pattern = p.event === 'prompt-submit' ? (n.hook.pattern ?? null) : null;
      const g = groups.find((x) => x.pattern === pattern);
      if (g) g.nodes.push(n);
      else groups.push({ pattern, nodes: [n] });
    }
    out.push({ id: p.id, title: p.title, trigger: p.trigger, groups });
  }
  return out;
}

/** How often a hook gives its text, in words. */
export function onceText(h: HookDetail): string {
  if (h.tool) {
    const when: Partial<Record<HookEvent, string>> = {
      stop: 'at the end of every answer',
      'session-end': 'at the end of the session',
      'prompt-submit': 'on every prompt',
      'subagent-start': 'at the start of every sub-agent',
      'subagent-stop': 'at the end of every sub-agent',
    };
    return when[h.event] ?? 'at every start';
  }
  if (h.event === 'lane-stop') return 'on every stop';
  if (h.event === 'session-end') return 'once, at the next start';
  return h.once === 'match' ? 'once a session for each match' : 'once a session';
}

/**
 * What a tool hook sends to its upstream's tool, every call (#672, #682;
 * the sub-agent and the token counts #752, #744): never the prompt, the
 * transcript or a local path.
 */
export const TOOL_HOOK_SENDS =
  'the event, the session id, the agent, the repository (its origin, without credentials), the model and the effort; for a sub-agent its id and type; at the end of an answer, a session or a sub-agent the token counts, read from the transcript on this machine';

/** Where a tool hook's answer goes, in words. */
export function answerText(h: HookDetail): string {
  return h.event === 'session-start' || h.event === 'prompt-submit' ? "into the agent's context, up to 2000 characters" : 'nowhere: nothing reaches the agent';
}

/** Which tools of its upstream a tool hook can reach, in words. */
export function reachText(h: HookDetail): string {
  return `only those the allow list of ${h.upstream} lets through (MCP upstreams); ${h.tool} must be among them`;
}

/** What a hook waits for, in words. */
export function conditionText(h: HookDetail): string {
  const parts: string[] = [];
  if (h.upstream && h.tool) parts.push(`the upstream ${h.upstream} is accepted, and the hub runs`);
  else if (h.upstream) parts.push(`the upstream ${h.upstream} is there (accepted, or set up in the agent)`);
  if (h.pattern) parts.push('the prompt matches its pattern');
  return parts.length ? parts.join('; ') : 'none';
}

/** The hook records that gave `key`, newest first. */
export function firings(records: ActivityRecord[], key: string): Extract<ActivityRecord, { kind: 'hook' }>[] {
  return records.filter((r): r is Extract<ActivityRecord, { kind: 'hook' }> => r.kind === 'hook' && r.hooks.some((h) => refKey(h) === key)).sort((a, b) => b.at - a.at);
}

export type ToolGroup = {
  /** The pool's upstream the tools belong to; `null`: devstack's own, or an upstream no skill names. */
  upstream: string | null;
  /** The skills whose hooks name that upstream. */
  skills: string[];
  tools: { tool: string; calls: number; failed: number }[];
};

/** The tool calls, by the upstream they use, with the skills whose hooks name it; each call counted
 *  once, however many skills share the upstream. Those tied to a skill first, the rest last. */
export function toolsByUpstream(records: ActivityRecord[]): ToolGroup[] {
  const out: ToolGroup[] = [];
  for (const r of records) {
    if (r.kind !== 'tool') continue;
    const skills = r.skills ?? [];
    const upstream = skills.length ? (r.upstream ?? null) : null;
    let g = out.find((x) => x.upstream === upstream);
    if (!g) out.push((g = { upstream, skills: [], tools: [] }));
    for (const s of skills) if (!g.skills.includes(s)) g.skills.push(s);
    let t = g.tools.find((x) => x.tool === r.tool);
    if (!t) g.tools.push((t = { tool: r.tool, calls: 0, failed: 0 }));
    t.calls++;
    if (!r.ok) t.failed++;
  }
  return out.sort((a, b) => (a.skills.length ? 0 : 1) - (b.skills.length ? 0 : 1));
}

/** A session in a line: its working tree's last folder, the agent, when it started. */
export function sessionLabel(s: ActivitySession): string {
  const tree = s.tree.split('/').filter(Boolean).pop() ?? s.tree;
  return `${tree} · ${s.agent} · ${new Date(s.started).toLocaleString()}`;
}

/** A record in words, for the activity list. */
export function recordText(r: ActivityRecord, skillOf: (key: string) => string | undefined): { title: string; detail: string } {
  if (r.kind === 'tool') {
    return { title: r.tool, detail: `${r.ms} ms · ${r.ok ? 'ok' : 'failed'}${r.upstream ? ` · upstream ${r.upstream}` : ''}` };
  }
  const event: Record<HookEvent, string> = {
    'session-start': 'session start',
    'prompt-submit': 'prompt',
    'lane-stop': 'lane stop',
    'session-end': 'session end',
    stop: 'end of an answer',
    'subagent-start': 'start of a sub-agent',
    'subagent-stop': 'end of a sub-agent',
  };
  const names = [...new Set(r.hooks.map((h) => skillOf(refKey(h)) ?? h.skill))];
  if (r.recorded) return { title: `End noted: ${names.join(', ')}`, detail: 'given at the next start in this working tree' };
  if (!names.length) return { title: `Hooks: nothing to give`, detail: event[r.event] };
  return { title: `Hook: ${names.join(', ')}`, detail: `${event[r.event]} · text given` };
}
