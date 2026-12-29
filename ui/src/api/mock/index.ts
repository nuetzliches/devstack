// In-browser fake of the hub and three stack daemons. No network.
//
// URL switches for testing the edge screens:
//   ?mock=unpaired   GET /hub/session answers 401
//   ?mock=empty      no stack registered (a fresh install)
//   ?mock=configchanged  the shop stack's file changed since it started
//   ?mock=newer      a newer release (0.5.0) is out
//   ?mock=hubtrouble the hub's last release check failed, and devstack's name is not registered for notifications
//   ?mock=skills     shop's stack file has no `reviewed`; its agent skills name an older devstack
//   ?mock=startfailed  the docs stack's last start from the dashboard failed
//   ?mock=strays     the stopped docs stack's containers run (Docker started them again, ADR-0096)
//   ?mock=longjob    shop's migrate job runs for hours; crm's main tree is stopped while a lane runs a job (#611)
//   ?mock=heldhere   something else holds shop's api and db ports here, as for a lane on a node (#615)
//   ?mock=firstbuild shop's web starts with a failed first build; its api waits for it (#635)
//   Add a stack with a path containing "broken": a stack file that does not load
//   ?mock=nodocker   the Docker engine is stopped; "Start Docker" brings it up after 4 s
//   ?mock=nopool     this machine is in no pool; ?mock=poolmember: a member, not an admin
//   ?mock=hubdown    the hub is unreachable (toggle at runtime: window.devstackMock.hubDown(false))
import type { AttentionItem, StackGlance, DockerEngine, Guest, HubEvent, PoolFeed, PoolNode, PoolSkillsAdmin, PoolSkillsState, LaneView, McpUpstream, NotifySettings, UpstreamFilter, PoolUpstream, LogStreamEvent, RunLogEvent, StackEvent, StackEntry, StackView, PoolPublicLinksAdmin, PublicLinksState, ShareSwitch } from '../types';
import type { Response, StreamHandlers, Subscription, Transport } from '../transport';
import { Unreachable } from '../transport';
import { persist } from '@/lib/persist';
import { crmSeed, docsSeed, failedReason, shopSeed, stamp } from './data';
import { Abort, MockStack, sleep, type Listener } from './stack';
import { MockPool } from './pool';
import { deployCreate, deployOverview, deployRoute } from './deploy';
import { mockActivity, mockHookDetails } from './activity';
import { mockTimeline, mockTranscripts } from './timeline';
import type { McpScope, McpScopeView } from '../types';

/** The agents and where devstack's MCP server is registered for them: Cursor is not installed here. */
const mockMcpScope: McpScopeView = {
  agents: [
    { id: 'claude-code', name: 'Claude Code', scope: 'repository', file: 'C:\\Users\\dev\\.claude.json', installed: true, registered: false },
    { id: 'codex', name: 'Codex', scope: 'repository', file: 'C:\\Users\\dev\\.codex\\config.toml', installed: true, registered: false },
    { id: 'cursor', name: 'Cursor', scope: 'repository', file: 'C:\\Users\\dev\\.cursor\\mcp.json', installed: false, registered: false },
  ],
};
import { autoShift, daemonPorts, hubPorts, refusal, type MockLane } from './ports';
import { runningHolders } from '@/lib/shift';
import { statusBucket } from '@/lib/status';

type Route = { stop(): void } | null;

/** The started lanes of a mock stack, with their offsets and nodes, for its ports (ADR-0082). */
function portLanes(s: MockStack): MockLane[] {
  if (s.view.name !== 'shop') return [...s.startedLanes].map((name, i) => ({ name, port_offset: 100 * (i + 1) }));
  const numbered: [string, number][] = [
    ['agent-login-fix', 100],
    ['review-cart', 200],
    ['1242', 300],
    ['1333', 400],
    ['bisect', 500],
  ];
  return numbered
    .filter(([name]) => name === 'agent-login-fix' || s.startedLanes.has(name))
    .map(([name, port_offset]) => {
      const placed = laneNodes.get(name) ?? (name === 'review-cart' ? 'build-server' : 'local');
      return placed === 'local' ? { name, port_offset } : { name, port_offset, node: placed };
    });
}

/** Where a mock lane was moved to (`local` or a node). */
const laneNodes = new Map<string, string>();
/** Where lanes start without a place named (ADR-0025): `null` here. */
let mockDefaultOn: string | null = null;
/** Shared lanes this machine is connected to (ADR-0053). */
const connectedLeases = new Set<string>();
/** A shared lane's services, forwarded while connected: `api`'s owner port is taken here. */
function sharedServices(lease: string, services: { name: string; port: number; scheme: string; here: number }[]) {
  if (!connectedLeases.has(lease)) return services;
  return services.map((s) => ({ ...s, forwarded: s.name === 'api' ? 51234 : s.here }));
}
/** Lanes starting on a node, since when (ms): the mock plays the phases. */
const remoteStarts = new Map<string, number>();
/** `?mock=laneremoved`: the worktree of a running lane is removed (ADR-0024 point 7): removing from `at`, gone 8 s later. */
let laneRemoval: { lane: string; at: number } | null = null;
const START_PHASES: [number, string, string][] = [
  [1, 'lease', 'lease'],
  [2, 'sync: comparing 7177 files', 'sync'],
  [3, 'on {n}: lane image: pulled or built once, then kept', 'lane image: pulled or built once, then kept'],
  [3, 'on {n}: infrastructure: app: images (pull, build) and containers', 'infrastructure: app: images (pull, build) and containers'],
  [3, 'on {n}: lane container', 'lane container'],
  // The start ends with the lane's daemon; its containers come up under it (#164).
  [3, "on {n}: the lane's daemon", "the lane's daemon"],
];
/** A start on a node as the daemon reports it while it runs (40 s here). */
function startMove(to: string, t0: number) {
  const each = 40_000 / START_PHASES.length;
  const i = Math.min(START_PHASES.length - 1, Math.floor((Date.now() - t0) / each));
  const [step, what] = START_PHASES[i];
  return {
    kind: 'start' as const,
    to,
    step,
    steps: 3,
    what: what.replace('{n}', to),
    since: t0,
    phases: START_PHASES.slice(0, i).map(([, , phase]) => ({ phase, ms: Math.round(each) })),
    phase_since: t0 + i * each,
  };
}

/** The devstack the mock hub runs. */
const MOCK_VERSION = '0.2.0';
/** What the daemon says of a lane whose stack file names no lane image (ADR-0028). */
const NO_LANE_IMAGE = 'the stack names no lane image: set `[lanes] image` or `[lanes] dockerfile`';

/** The user's MCP upstreams in the mock (ADR-0069). */
const mockUpstreams: McpUpstream[] = [
  { name: 'tracker', url: 'https://mcp.tracker.example.com/mcp', prefix: 'tracker', allow: [], auth: { kind: 'oauth' }, logged_in: true },
  { name: 'wiki', url: 'https://wiki.example.com/mcp', prefix: 'wiki', allow: ['search', 'get_page'], auth: { kind: 'token' }, logged_in: false },
  // Named by the pool (ADR-0069 option B): one accepted, one offered.
  { name: 'default:docs', url: 'https://docs.example.com/mcp', prefix: 'docs', auth: { kind: 'oauth' }, logged_in: true, pool: { pool: 'default', name: 'docs', status: 'accepted', pool_prefix: 'docs' } },
  { name: 'default:crm', url: 'https://crm.example.com/mcp', prefix: 'crm', auth: { kind: 'oauth' }, logged_in: false, pool: { pool: 'default', name: 'crm', status: 'offered', pool_prefix: 'crm', exclusive: true, direct: [{ agent: 'claude-code', agent_name: 'Claude Code', scope: 'user', name: 'crm', url: 'https://crm.example.com/mcp', file: '~/.claude.json', remove: 'claude mcp remove --scope user crm' }] } },
];

/** The filters on the upstreams' results in the mock. */
const mockFilters: UpstreamFilter[] = [
  { upstream: 'tracker', tool: 'get_issue', paths: ['description'], command: ['veilq', 'mark', '-'], write: { tool: 'save_issue', arguments: { id: '$args.id', description: '$write' } } },
];

/** The MCP upstreams the mock pool names. */
const mockPoolUpstreams: PoolUpstream[] = [
  { name: 'docs', url: 'https://docs.example.com/mcp', auth: { kind: 'oauth' } },
  { name: 'crm', url: 'https://crm.example.com/mcp', allow: ['search'], auth: { kind: 'oauth' }, exclusive: true },
];

class MockHub {
  stacks: MockStack[] = [];
  hubSubs = new Set<Listener<HubEvent>>();
  /** The pools as a hub follows them (ADR-0073): the default one live. */
  pools: Record<string, PoolFeed> = {
    default: { live: 'live', versions: { members: 'm1', nodes: 'n1', leases: 'l1', upstreams: 'u1', telemetry: 't1', skills: 's1' } },
  };
  /** The pool's skill sets on this machine (ADR-0074): one accepted, one offered. */
  poolSkillState: PoolSkillsState = {
    agents: [
      { id: 'claude-code', name: 'Claude Code', dir: '~/.claude/skills', project: '.claude/skills', enabled: true, hooks: true },
      { id: 'codex', name: 'Codex', dir: '~/.agents/skills', project: '.agents/skills', enabled: false, hooks: true },
      { id: 'opencode', name: 'OpenCode', dir: '~/.config/opencode/skills', project: '.agents/skills', enabled: false, hooks: false },
    ],
    sets: [
      {
        pool: 'default',
        set: 'core',
        source: 'github:example-org/skills@main/skills',
        state: 'accepted',
        auto: true,
        fetched: Math.floor(Date.now() / 1000) - 600,
        commit: 'a1b2c3d',
        skills: [
          { name: 'work-issue', description: 'Work on an issue from the tracker to a pull request', sha256: 'aa11', installed: true, pending: false, enabled: true, group: 'Development', tags: ['git', 'tracker'], updated: Date.now() - 3_600_000, agents: ['Claude Code'], hooks: 1, hook_details: mockHookDetails['work-issue'] },
          // Hooks (ADR-0094) and the flow they make (#482).
          { name: 'work-session', description: 'Run every work session with a timer, from its start to its review', sha256: 'aa12', installed: true, pending: false, enabled: true, group: 'Development', updated: Date.now() - 3_600_000, agents: ['Claude Code'], hooks: 4, hook_details: mockHookDetails['work-session'] },
          { name: 'session-end', description: 'Remind the agent of the timer when a lane stops or a session ended', sha256: 'aa13', installed: true, pending: false, enabled: true, group: 'Development', updated: Date.now() - 600_000, agents: ['Claude Code'], hooks: 2, hook_details: mockHookDetails['session-end'] },
          { name: 'push-tag', description: 'Tag a release and push it', sha256: 'bb22', installed: true, pending: false, enabled: true, group: 'Development', tags: ['release'], updated: Date.now() - 3_600_000, agents: ['Claude Code'] },
          { name: 'timetrack', description: 'Book time entries from the commits of a day', sha256: 'cc33', installed: true, pending: false, enabled: true, group: 'Time', updated: Date.now() - 600_000, agents: ['Claude Code'] },
          { name: 'idea-validate', description: 'Validate a business idea in six phases, as an HTML report', sha256: 'dd44', installed: false, pending: false, enabled: false, group: 'Business', tags: ['html'] },
          { name: 'idea-overview', description: 'A one-page overview of a business idea', sha256: 'ee55', installed: false, pending: false, enabled: false, group: 'Business', tags: ['html'] },
          // Bound to a repository (ADR-0079): in the working trees of shop only; crm's is no stack here.
          { name: 'shop-page', description: 'Scaffold a page of the shop with its router and store', sha256: 'ab12', installed: true, pending: false, enabled: true, group: 'Shop', updated: Date.now() - 1_800_000, agents: ['Claude Code'], repos: ['example-org/shop'], trees: ['~/src/shop', '~/src/shop-feat-cart'] },
          { name: 'crm-report', description: 'Add a report to the CRM', sha256: 'cd34', installed: false, pending: false, enabled: true, group: 'CRM', repos: ['example-org/crm-legacy'] },
        ],
      },
      {
        pool: 'default',
        set: 'shop',
        source: 'github:example-org/shop-agent@main/skills',
        state: 'offered',
        auto: false,
        skills: [{ name: 'shop-add-feature', description: 'Add a feature to the shop the way its team does', sha256: 'ff66', installed: false, pending: false, enabled: true }],
      },
    ],
    conflicts: [],
  };
  /** As the hub's sync does: each skill switched on of an accepted set into the folder of every agent switched on, the rest out. */
  installSkills() {
    const on = this.poolSkillState.agents.filter((a) => a.enabled).map((a) => a.name);
    for (const s of this.poolSkillState.sets)
      for (const k of s.skills) {
        const want = s.state === 'accepted' && k.enabled !== false ? on : [];
        if (want.join() !== (k.agents ?? []).join() && want.length) k.updated = Date.now();
        // A bound skill whose repositories are no stack here goes nowhere.
        const nowhere = !!k.repos?.length && !k.trees?.length;
        k.agents = nowhere ? [] : want;
        k.installed = !nowhere && want.length > 0 && !k.pending;
      }
  }
  poolSkills: PoolSkillsAdmin = {
    sets: [
      {
        name: 'core',
        source: { kind: 'github', repo: 'example-org/skills', ref: 'main', path: 'skills' },
        to: ['*'],
        manifest: { source: 'github:example-org/skills@main/skills', fetched: Math.floor(Date.now() / 1000) - 600, commit: 'a1b2c3d', skills: [{ name: 'work-issue', description: '' }, { name: 'push-tag', description: '' }] },
      },
      {
        name: 'team',
        source: { kind: 'github', repo: 'example-org/team-skills', ref: 'main', path: '' },
        to: [],
        folders: [
          { path: 'skills', to: ['*'] },
          { path: 'projects/shop/skills', to: ['shop'], repos: ['example-org/shop'] },
        ],
        manifest: {
          source: 'github:example-org/team-skills@main',
          fetched: Math.floor(Date.now() / 1000) - 900,
          commit: 'e4f5a6b',
          skills: [
            { name: 'review-pr', description: '', folder: 'skills' },
            { name: 'shop-page', description: '', folder: 'projects/shop/skills', repos: ['example-org/shop'] },
          ],
        },
      },
    ],
    github_token: true,
    refresh_signed: true,
  };
  /** A lane of laptop-anna's runs here, a second one is admitted. */
  guests: Guest[] = [
    { pool: 'default', lease: 'l-7f3a', member: '1122334455667788', owner: 'laptop-anna', repo: 'shop', lane: 'feat-cart', state: 'running', since: Math.floor(Date.now() / 1000) - 2400, cpus: 2, memory: 4 * 2 ** 30 },
    { pool: 'default', lease: 'l-91c2', member: '1122334455667788', owner: 'laptop-anna', repo: 'crm', lane: 'agent-1242', state: 'offered', since: Math.floor(Date.now() / 1000) - 20, cpus: 1.5, memory: 3 * 2 ** 30 },
  ];
  hubDown = false;
  unpaired = false;
  empty = false;
  docker: DockerEngine = { state: 'running', version: '28.4.0' };
  newer: string | null = null;
  releaseError: string | null = null;
  /** `?mock=notices`: a lane whose worktree is missing (ADR-0050). */
  laneNotices = false;
  /** The devstack the agent skills in each stack's repository name: the upgrade's `from` without `reviewed`. */
  skills: Record<string, { from: string }> = {};
  /** `[stack] reviewed` of each stack's file (`null`: not set; not listed: this devstack). */
  reviewed: Record<string, string | null> = {};
  /** `?mock=badfile`: the stack whose file does not load. */
  brokenFile: MockStack | null = null;
  pool =new MockPool(new URLSearchParams(location.search).get('mock') ?? '');
  private streams = new Set<{ reconnect(): void }>();

  constructor() {
    const now = Date.now();
    const shop = new MockStack(shopSeed(now));
    shop.serveMain('agent-login-fix', 'mcp', now - 12 * 60_000);
    // On build-server, as the pool's lease for it says: a lane on a node, with its forwards (ADR-0082).
    shop.startedLanes.add('review-cart');
    const crm = new MockStack(crmSeed(now));
    const docs = new MockStack(docsSeed(now));
    this.stacks = [shop, crm, docs];
    for (const s of this.stacks) {
      s.onEntryChange = () => this.publish();
      if (s.running) s.start();
    }
    seedRuns(shop, crm);
    // A last-seen state for the offline stack, as if the dashboard had seen it before.
    if (!persist.stack(docs.entry.id)) {
      persist.saveStack(docs.entry.id, { view: JSON.parse(JSON.stringify(docs.view)), at: docs.entry.last_seen ?? now });
    }
    void shopScript(shop);
    void crmScript(crm);
    // What needs attention, as the hub follows the streams (ADR-0097): told on a change.
    setInterval(() => this.publishAttention(), 1000);

    const q = new URLSearchParams(location.search).get('mock') ?? '';
    this.hubDown = q.includes('hubdown');
    this.unpaired = q.includes('unpaired');
    if (q.includes('newer')) this.newer = '0.5.0';
    if (q.includes('hubtrouble')) {
      this.releaseError = 'GitHub answered 403 (rate limit exceeded)';
      notify.trouble = "devstack's name could not be registered with Windows (error 5), so notifications may show without it, or not at all.";
    }
    if (q.includes('configchanged')) shop.view.config_changed = true;
    // `?mock=nofile`: docs was registered, then its setup broken off and its stack file removed; `?mock=badfile`: it does not load.
    if (q.includes('nofile')) docs.entry.no_file = true;
    if (q.includes('badfile')) this.brokenFile = docs;
    if (q.includes('strays')) docs.strayContainers = true;
    // `?mock=longjob`: shop's migrate runs for hours; crm's main tree is stopped while lane run-8 trains (#611).
    if (q.includes('longjob')) {
      const migrate = shop.view.services.find((v) => v.name === 'migrate');
      if (migrate) migrate.status = { state: 'running' };
      for (const v of crm.view.services) v.status = { state: 'stopped' };
      crm.startedLanes.add('run-8');
      crm.laneFigures = { ready: 1, total: 4, jobs: 1 };
    }
    // `?mock=firstbuild`: shop's web starts, its first build failed; api waits for it (#635).
    if (q.includes('firstbuild')) {
      const web = shop.view.services.find((v) => v.name === 'web');
      if (web) {
        web.status = { state: 'starting' };
        web.rebuild = { state: 'failed', since: Date.now() - 40_000, ms: 4180, tool: 'angular', errors: ["✘ [ERROR] TS2322: Type 'string' is not assignable to type 'number'. [plugin angular-compiler]", '    src/app/app.component.ts:12:2:'] };
      }
      const api = shop.view.services.find((v) => v.name === 'api');
      if (api) {
        api.status = { state: 'stopped' };
        api.waiting_for = { service: 'web', reason: 'its first build failed' };
      }
    }
    // `?mock=heldhere`: something else holds two of shop's ports here, as for a lane on a node (#615).
    if (q.includes('heldhere')) {
      const held = (p: number) => `port ${p} here: Only one usage of each socket address is normally permitted (os error 10048) (something else holds it; tried again until it is free)`;
      const api = shop.view.services.find((v) => v.name === 'api');
      if (api) api.not_forwarded_here = held(api.port ?? 5000);
      const db = shop.view.infra.flatMap((g) => g.containers).find((c) => c.service === 'db');
      if (db) db.not_forwarded_here = held(5432);
    }
    if (q.includes('startfailed')) docs.entry.start_error = 'Error: port 4000 (site) is taken by another process (node.exe, pid 4242)\n  devstack doctor names it; stop it or change the port in devstack.toml';
    // `?mock=skills`: shop was set up with an older devstack.
    // `?mock=worktrees`: a worktree appears in docs (not running) after 4 s, as one made by `git worktree add` elsewhere.
    if (q.includes('worktrees')) setTimeout(() => this.addWorktree(docs.entry.id, docs.entry.repo, 'hotfix', 'hotfix/footer'), 4000);
    if (q.includes('skills')) this.reviewed[shop.entry.id] = null;
    this.skills[shop.entry.id] = { from: q.includes('skills') ? '0.1.4' : MOCK_VERSION };
    if (q.includes('notices')) {
      this.laneNotices = true;
      shop.view.notices = [
        {
          id: 'no_ports.C:/work/_wt/1400',
          level: 'warn',
          text: "The worktree C:/work/_wt/1400 gets no lane: no lane number up to 199 moves the stack's ports to ones free of the other lanes and below 65536 (`[lanes] port_step` is 100). Remove a worktree no longer needed, or lower `port_step`.",
          since: Date.now() - 4 * 60_000,
        },
      ];
    }
    if (q.includes('watcher')) shop.view.watcher_error = 'the file watcher lost events (overflow); every built service was rebuilt as a candidate';
    if (q.includes('laneremoved')) laneRemoval = { lane: 'agent-login-fix', at: Date.now() + 8000 };
    // A fresh install: no stack registered yet (the welcome page with the scan).
    this.empty = q.includes('empty');
    if (q.includes('nodocker')) this.docker = { state: 'stopped', starter: 'Docker Desktop', hint: 'start Docker Desktop' };
  }

  entries(): StackEntry[] {
    if (this.empty) return [];
    return this.stacks.map((s) => ({ ...s.entry, last_seen: s.running ? Date.now() : s.entry.last_seen }));
  }

  startDocker(): void {
    setTimeout(() => {
      this.docker = { state: 'running', version: '28.4.0' };
      for (const l of this.hubSubs) l.send({ type: 'docker', docker: this.docker });
    }, 4000);
  }

  publish(): void {
    const ev: HubEvent = { type: 'stacks', stacks: this.entries() };
    for (const l of this.hubSubs) l.send(ev);
    this.publishAttention();
  }

  /** What needs attention in every stack's main tree, as `/hub/summary` lists it. */
  attention(): AttentionItem[] {
    const out: AttentionItem[] = [];
    for (const s of this.empty ? [] : this.stacks) {
      const base = { stack: s.entry.id, lane: null };
      if (s.entry.start_error) out.push({ ...base, service: null, text: 'the start failed', detail: s.entry.start_error.split('\n')[0]!, level: 'error' });
      if (!s.entry.running) continue;
      for (const v of s.view.services) {
        const why = v.status.state === 'failed' ? (v.status.reason ?? '') : '';
        if (v.status.state === 'failed' && !why.startsWith('stopped') && !why.startsWith('not started'))
          out.push({ ...base, service: v.name, text: `${v.name}: failed`, detail: why, level: 'error' });
        if (v.status.state === 'unhealthy') out.push({ ...base, service: v.name, text: `${v.name}: unhealthy`, detail: (v.status.reason ?? '').split('\n')[0]!, level: 'error' });
        if (v.candidate?.state === 'held') out.push({ ...base, service: v.name, text: `${v.name}: build held for promote`, detail: v.candidate.reason ?? '', level: 'warn' });
        if (v.candidate?.state === 'failed') out.push({ ...base, service: v.name, text: `${v.name}: build failed`, detail: v.candidate.reason ?? '', level: 'error' });
      }
    }
    return out;
  }
  /** Every stack's figures for the start page, as the hub's `summary` event has them. */
  glances(): StackGlance[] {
    const items = this.attention();
    return (this.empty ? [] : this.stacks).map((s) => {
      const services = s.entry.running ? s.view.services : [];
      const attention = items.some((a) => a.stack === s.entry.id);
      const lanes = s.entry.running ? s.laneFigures : { ready: 0, total: 0, jobs: 0 };
      // The main tree runs something of its own: what it keeps for started lanes does not count.
      const lanesRun = s.startedLanes.size > 0;
      const mainTree = {
        lane: null,
        ready: services.filter((v) => statusBucket(v) === 'healthy').length,
        total: services.length,
        starting: services.some((v) => statusBucket(v) === 'starting'),
        jobs: services.filter((v) => statusBucket(v) === 'job').length,
        active: !services.length || services.some((v) => statusBucket(v) !== 'idle' && !(lanesRun && (v.kept_for_lanes ?? v.singleton))),
      };
      // The mock keeps the lanes' figures summed only: each started lane runs.
      const laneTrees = [...s.startedLanes].sort().map((lane) => ({ lane, ready: 0, total: 0, starting: false, jobs: 0, active: true }));
      return {
        id: s.entry.id,
        state: attention ? 'attention' : s.entry.running ? 'ok' : 'stopped',
        ready: services.filter((v) => statusBucket(v) === 'healthy').length,
        total: services.length,
        lanes: s.entry.running ? s.startedLanes.size : 0,
        jobs: services.filter((v) => statusBucket(v) === 'job').length + lanes.jobs,
        lane_ready: lanes.ready,
        lane_total: lanes.total,
        trees: s.entry.running ? [mainTree, ...laneTrees] : [],
      };
    });
  }
  private lastAttention = '';
  private lastGlances = '';
  publishAttention(): void {
    const items = this.attention();
    const key = JSON.stringify(items);
    if (key !== this.lastAttention) {
      this.lastAttention = key;
      for (const l of this.hubSubs) l.send({ type: 'attention', items });
    }
    const stacks = this.glances();
    const figures = JSON.stringify(stacks);
    if (figures === this.lastGlances) return;
    this.lastGlances = figures;
    for (const l of this.hubSubs) l.send({ type: 'summary', stacks });
  }

  /** Worktrees made in a stack (by the dashboard, or `?mock=worktrees`), by stack id; each stack has `fix-login` besides (ADR-0078). */
  worktreesMade: Record<string, LaneView[]> = {};
  worktreeVersions: Record<string, string> = {};
  worktreesOf(id: string, repo: string): LaneView[] {
    const base: LaneView = { name: 'fix-login', path: `${repo}.worktrees/fix-login`, branch: 'fix/login', number: 0, active: false, port_offset: 0, owns_main: false, running: 0, services: 0, main_stack_file: false };
    return [base, ...(this.worktreesMade[id] ?? [])];
  }
  /** A worktree appears in `id`'s repository: the hub tells, as it does when `.git/worktrees` changes. */
  addWorktree(id: string, repo: string, name: string, branch: string): string {
    const path = `${repo}.worktrees/${name}`;
    (this.worktreesMade[id] ??= []).push({ name, path, branch, number: 0, active: false, port_offset: 0, owns_main: false, running: 0, services: 0, main_stack_file: false });
    this.bumpWorktrees(id);
    return path;
  }
  /** `id`'s worktrees or refs moved (a commit, a fetch, a push): the hub tells, and the dashboard reads again (ADR-0078, ADR-0088). */
  bumpWorktrees(id: string): void {
    this.worktreeVersions = { ...this.worktreeVersions, [id]: String(Date.now()) };
    for (const l of this.hubSubs) l.send({ type: 'worktrees', worktrees: this.worktreeVersions });
  }

  stack(id: string): MockStack | undefined {
    return this.stacks.find((s) => s.entry.id === id);
  }

  setHubDown(down: boolean): void {
    this.hubDown = down;
    for (const s of [...this.streams]) s.reconnect();
  }

  track(s: { reconnect(): void }): () => void {
    this.streams.add(s);
    return () => this.streams.delete(s);
  }
}

function seedRuns(shop: MockStack, crm: MockStack): void {
  shop.seedRun('seed', 50 * 60_000, 'succeeded', ['Seeding customers... 120', 'Seeding products... 48', 'Seeding orders... 300', 'done in 2.1 s']);
  shop.seedRun('lint', 32 * 60_000, 'failed', ['eslint src/', "src/web/cart.ts:14:7  error  'total' is assigned a value but never used  no-unused-vars", '1 problem (1 error, 0 warnings)'], 'exit code 1');
  shop.seedRun('lint', 12 * 60_000, 'succeeded', ['eslint src/', 'no problems']);
  crm.seedRun('reindex', 70 * 60_000, 'succeeded', ['Reindexing 18,204 contacts', 'done in 1.9 s']);
}

/** A lane shared with this machine (ADR-0040) reads like the mock's crm stack. */
function viewedAs(path: string): string {
  const m = /^\/hub\/pool\/shared\/[^/]+\/api(\/[^?]*)(\?.*)?$/.exec(path);
  if (!m) return path;
  const q = (m[2] ?? '').replace(/[?&]pool=[^&]*/, '').replace(/^&/, '?');
  return `/hub/stacks/crm-81c0d2/api${m[1]}${q}`;
}

/** The scripted timeline of the "shop" stack: a change that goes live, a superseded build, a failed build, a held one. */
async function shopScript(s: MockStack): Promise<void> {
  for (;;) {
    try {
      if (!s.running) {
        await sleep(1000);
        continue;
      }
      await sleep(4000);
      // 1. a change to the api goes live
      s.log('api', `${stamp()} info: devstack[0] change detected in src/Api (2 files)`);
      await s.candidateFlow('api');
      await sleep(5000);

      // 2. the worker: a newer change supersedes the running build
      s.cand('worker', 'changed');
      await sleep(1000);
      s.cand('worker', 'building');
      s.buildsActive++;
      await sleep(2200);
      s.buildsActive--;
      s.cand('worker', 'superseded', null, 'a newer change arrived; the build was cancelled');
      await sleep(1500);
      await s.candidateFlow('worker', { changed: false, buildMs: 3000 });
      await sleep(4000);

      // 3. a broken edit: the build fails, the running api stays
      await s.candidateFlow('api', { fail: failedReason, buildMs: 3600 });
      await sleep(9000);

      // an infrastructure blip
      s.infra('data', 'queue', 'restarting', 'starting', 'queue restarting');
      await sleep(2500);
      s.infra('data', 'queue', 'running', 'healthy', 'queue healthy');
      await sleep(4000);

      // 4. the fix touches a migration: built, health-checked, then held
      if (s.svc('api').candidate?.state === 'failed' || !s.svc('api').candidate) {
        await s.candidateFlow('api', {
          hold:
            'changes schema inputs (src/Data/Migrations/20261015_AddOrderNotes.cs matches promote.hold_if_changed). ' +
            'The candidate passed its health check against the current schema; promote it to run the migrate job and switch: devstack promote api',
        });
      }
      // wait until someone promotes (or discards) it
      while (s.running && s.svc('api').candidate?.state === 'held') await sleep(1000);
      await sleep(8000);
    } catch (e) {
      if (!(e instanceof Abort)) console.warn('[mock] script', e);
      await sleep(1000);
    }
  }
}

async function crmScript(s: MockStack): Promise<void> {
  for (;;) {
    try {
      await sleep(15000);
      if (!s.running) continue;
      await s.candidateFlow('contacts', { buildMs: 5000 });
      await sleep(25000);
      if (!s.running) continue;
      s.infra('core', 'search', 'running', 'healthy', 'search healthy');
    } catch (e) {
      if (!(e instanceof Abort)) console.warn('[mock] script', e);
    }
  }
}


/** The hub's notification settings (ADR-0045), as a fresh install has them. */
const notify: NotifySettings = {
  available: true,
  unavailable: null,
  kinds: [
    { kind: 'build_failed', label: 'A build failed', on: true, default: true },
    { kind: 'held', label: 'A candidate is held and waits for promote', on: true, default: true },
    { kind: 'service_failed', label: 'A service exited by itself or failed to start', on: true, default: true },
    { kind: 'lane_failed', label: "A lane's start or move on a node failed", on: true, default: true },
    { kind: 'main_ports', label: 'A lane took or gave back the main ports', on: false, default: false },
    { kind: 'live', label: 'A candidate went live', on: false, default: false },
    { kind: 'guest_lane', label: 'A lane of another member started on this machine', on: true, default: true },
    { kind: 'machine_asks', label: "A machine asks to run the pool's lanes (to its admins)", on: true, default: true },
  ],
  muted: [],
};

function json<T>(status: number, body: T): Response<T> {
  return { status, ok: status >= 200 && status < 300, body: JSON.parse(JSON.stringify(body)) as T };
}

function text(status: number, body: string): Response<never> {
  return { status, ok: status >= 200 && status < 300, body };
}

const empty = (status: number): Response<never> => ({ status, ok: true, body: null });

function ready(state: string): boolean {
  return state === 'healthy' || state === 'running';
}

export class MockTransport implements Transport {
  readonly kind = 'mock' as const;
  private hub = new MockHub();

  constructor() {
    (window as unknown as { devstackMock: unknown }).devstackMock = {
      hubDown: (down = true) => this.hub.setHubDown(down),
      stacks: () => this.hub.stacks,
    };
    // The removal is told as the daemon tells it: `lanes` events.
    if (laneRemoval) {
      const shop = this.hub.stacks.find((x) => x.view.name === 'shop')!;
      setInterval(async () => {
        const r = await this.daemon(shop, 'GET', '/v1/lanes', new URLSearchParams());
        shop.emit({ type: 'lanes', lanes: r.body as LaneView[] });
      }, 1000);
    }
  }

  async request<T = unknown>(method: string, path: string, body?: unknown): Promise<Response<T>> {
    await sleep(80 + Math.random() * 120);
    if (this.hub.hubDown) throw new Unreachable('mock: hub is down');
    return (await this.route(method.toUpperCase(), viewedAs(path), body as Record<string, unknown> | undefined)) as Response<T>;
  }

  private async route(method: string, path: string, body?: Record<string, unknown>): Promise<Response> {
    const url = new URL(path, 'http://hub');
    const p = url.pathname;
    const hub = this.hub;
    if (p === '/hub/session') return hub.unpaired ? json(401, { error: 'not paired' }) : json(200, { version: MOCK_VERSION, link_unavailable: null });
    if (hub.unpaired) return json(401, { error: 'not paired' });
    if (p === '/hub/stacks' && method === 'GET') return json(200, hub.entries());
    if (p === '/hub/ports' && method === 'GET') return json(200, hubPorts(hub.empty ? [] : hub.stacks, portLanes));
    if (p === '/hub/docker' && method === 'GET') return json(200, hub.docker);
    if (p === '/hub/pool/telemetry')
      return json(200, {
        consent: method === 'PUT' ? !!(body as { enabled?: boolean } | undefined)?.enabled : false,
        collects: true,
        what: ["devstack's diagnostic log", 'durations and outcomes of lane starts, syncs, moves and stops, service starts and builds', 'never: file contents, environment values'],
      });
    if (p === '/hub/pool/default-on') {
      if (method === 'PUT') mockDefaultOn = (body as { on?: string | null } | undefined)?.on ?? null;
      return json(200, { on: mockDefaultOn });
    }
    if (p === '/hub/pool/placement' && method === 'GET') {
      // The default pool has one node; a lane named like one that ran there is warm.
      const lane = url.searchParams.get('lane') ?? '';
      // 1242 runs with a stack file that names no lane image: no node takes it.
      if (lane === '1242')
        return json(200, [
          {
            node: '9f8e7d6c5b4a3921',
            name: 'build-server',
            eligible: false,
            why: NO_LANE_IMAGE,
            cpus: 12,
            memory: 48 * 2 ** 30,
          },
        ]);
      // The customer pool's coordinator orders its own node.
      if (url.searchParams.get('pool') === 'customer')
        return json(200, [
          { node: 'feedbeef00112233', name: 'gpu-box', eligible: true, why: 'the most free capacity', cpus: 24, memory: 96 * 2 ** 30, disk: 6 * 2 ** 30, disk_room: 400 * 2 ** 30 },
        ]);
      // build-server has one free GPU: asked for more, it cannot take the lane.
      const gpus = Number(url.searchParams.get('gpus') ?? 0);
      if (gpus > 1)
        return json(200, [
          { node: '9f8e7d6c5b4a3921', name: 'build-server', eligible: false, why: `offers 1 GPU, the lane asks for ${gpus}`, cpus: 12, memory: 48 * 2 ** 30 },
        ]);
      return json(200, [
        {
          node: '9f8e7d6c5b4a3921',
          name: 'build-server',
          eligible: true,
          why: lane === 'review-cart' ? "keeps this lane's data (mirror, builds, volumes)" : 'the repository ran there (its images and builds are there)',
          cpus: 12,
          memory: 48 * 2 ** 30,
          disk: lane === 'review-cart' ? 0 : 6 * 2 ** 30,
          disk_room: 180 * 2 ** 30,
          need: { cpus: 2.5, memory: 6 * 2 ** 30 },
          need_from: 'measured: the most of its last 3 runs in the pool',
          steady: { cpus: 0.6, memory: 2.25 * 2 ** 30 },
        },
      ]);
    }
    if (p === '/hub/pool/history' && method === 'GET') {
      const now = Math.floor(Date.now() / 1000);
      const node = url.searchParams.get('node');
      const n = 120;
      // A node's history follows its last report (a phase of its own); the pool's is theirs summed.
      const reported = this.hub.pool.overview().nodes?.filter((x: PoolNode) => x.report?.total && (!node || x.id === node)) ?? [];
      // This machine reports no totals to the pool here: what its share report says (16 cores, 64 GiB).
      if (node && !reported.length)
        reported.push({ id: node, name: 'this', online: true, report: { sharing: false, cpus: 0, memory: 0, total: { cpus: 16, memory: 64 * 2 ** 30 }, used: { cpus: 2, memory: 8 * 2 ** 30 } } } as PoolNode);
      const sum = (f: (r: NonNullable<PoolNode['report']>, w: number) => number, w: (k: number) => number) =>
        reported.reduce((a: number, x: PoolNode, k: number) => a + f(x.report!, w(k)), 0);
      const gpus = reported.flatMap((x: PoolNode) => x.report?.gpus ?? []);
      return json(
        200,
        Array.from({ length: n }, (_, i) => {
          const w = Math.sin(i / 9) * 0.5 + 0.5;
          const wk = (k: number) => Math.sin(i / (7 + 3 * k) + k * 2) * 0.5 + 0.5;
          return {
            at: now - (n - i) * 30,
            total_cpus: sum((r) => r.total!.cpus, wk),
            total_memory: sum((r) => r.total!.memory, wk),
            offered_cpus: sum((r, v) => r.cpus * (0.8 + 0.2 * v), wk),
            offered_memory: sum((r, v) => r.memory * (0.85 + 0.15 * v), wk),
            used_cpus: sum((r, v) => (r.used?.cpus ?? 0) * (0.4 + 1.2 * v), wk),
            used_memory: sum((r, v) => (r.used?.memory ?? 0) * (0.5 + v), wk),
            // GPUs only where a node reports one (build-server's L4).
            gpus: gpus.length,
            gpus_offered: gpus.filter((g) => g.offered).length,
            gpu_load: gpus.length ? 10 + 60 * w * w : 0,
            gpu_memory: gpus.reduce((a, g) => a + g.memory, 0),
            gpu_memory_used: gpus.length ? (2 + 8 * w) * 2 ** 30 : 0,
          };
        }),
      );
    }
    if (p === '/hub/pool/shared' && method === 'GET')
      return json(
        200,
        url.searchParams.get('pool')
          ? []
          : [
              {
                lease: '0d3a5b6c7e8f9012',
                repo: 'crm',
                lane: 'agent-1242',
                owner: '1122334455667788',
                owner_name: 'laptop-anna',
                node: { id: '9f8e7d6c5b4a3921', name: 'build-server', api: 'https://10.0.0.14:4261' },
                services: sharedServices('0d3a5b6c7e8f9012', [
                  { name: 'api', port: 5000, scheme: 'http', here: 5100 },
                  { name: 'web', port: 4200, scheme: 'https', here: 4300 },
                ]),
              },
            ],
      );
    const sharedAct = /^\/hub\/pool\/shared\/([^/]+)\/(open|connect|disconnect)$/.exec(p);
    if (sharedAct && method === 'POST') {
      const [, lease, what] = sharedAct;
      if (what === 'disconnect') {
        const closed = connectedLeases.delete(lease) ? 2 : 0;
        return json(200, { closed });
      }
      connectedLeases.add(lease);
      if (what === 'open') return json(200, { url: 'http://localhost:51234', port: 51234 });
      return json(200, {
        services: [
          { name: 'api', port: 51234, url: 'http://localhost:51234' },
          { name: 'web', port: 4300, url: 'https://localhost:4300' },
        ],
      });
    }
    if (p === '/hub/pools' && method === 'GET')
      return json(200, [
        { name: 'default', joined: true, state: 'approved', coordinator: hub.pool.addresses[0], addresses: hub.pool.addresses, in_use: hub.pool.addresses[0] },
        { name: 'customer', joined: true, state: 'approved', coordinator: 'https://172.20.1.5:4260' },
      ]);
    if (p === '/hub/pool' && method === 'GET' && url.searchParams.get('pool') === 'customer')
      return json(200, {
        joined: true,
        me: { id: 'c0ffee0123456789', name: 'dev-pc', state: 'approved', role: 'member', coordinator: 'https://172.20.1.5:4260' },
        nodes: [
          { id: 'c0ffee0123456789', name: 'dev-pc', online: true, seen: 3, kind: 'machine', report: { sharing: false, cpus: 0, memory: 0 } },
          { id: 'feedbeef00112233', name: 'gpu-box', online: true, seen: 5, kind: 'server', report: { sharing: true, cpus: 24, memory: 96 * 2 ** 30, api: 'https://172.20.1.9:4261', no_update: 'the agent runs in a container: update its image' } },
        ],
        leases: [],
        members: [
          { id: 'c0ffee0123456789', name: 'dev-pc', state: 'approved', role: 'member', requested_at: 1760000000 },
          { id: 'feedbeef00112233', name: 'gpu-box', state: 'approved', role: 'admin', requested_at: 1760000000 },
        ],
        join: { coordinator: 'https://172.20.1.5:4260', fingerprint: 'ab'.repeat(32), command: `devstack join https://172.20.1.5:4260 --fingerprint ${'ab'.repeat(32)} --pool customer` },
      });
    // MCP upstreams (ADR-0069): one logged in, one not.
    if (p === '/hub/upstreams' && method === 'GET') return json(200, { store: 'keychain', upstreams: mockUpstreams });
    if (p === '/hub/upstreams' && method === 'POST') {
      const u = body as unknown as McpUpstream;
      const at = mockUpstreams.findIndex((o) => o.name === u.name);
      const next = { ...u, prefix: u.prefix || u.name.replace(/-/g, '_'), logged_in: at >= 0 ? mockUpstreams[at].logged_in : u.auth.kind === 'none' };
      if (at >= 0) mockUpstreams[at] = next;
      else mockUpstreams.push(next);
      return empty(204);
    }
    // Filters on the upstreams' results (ADR-0069, addendum 2026-11-10).
    if (p === '/hub/upstreams/filters' && method === 'GET') return json(200, { filters: mockFilters });
    if (p === '/hub/upstreams/filters' && method === 'PUT') {
      const next = ((body as { filters?: UpstreamFilter[] })?.filters ?? []) as UpstreamFilter[];
      const bad = next.find((f) => !f.tool || !f.paths.length || !f.command.length);
      if (bad) return json(400, { error: `filter on \`${bad.upstream}\` \`${bad.tool}\`: a filter names its tool, its paths and its command` });
      mockFilters.splice(0, mockFilters.length, ...next);
      return empty(204);
    }
    if (p === '/hub/upstreams/filters/test' && method === 'POST') {
      const text = String((body as { text?: string })?.text ?? '');
      // As veilq would: a name replaced, the body marked.
      const clean = text.replace(/\b[A-Z][a-z]+ [A-Z][a-z]+\b/g, '\\<PERSON\\>');
      const marked = `veilq: cleaned 0a755c45\n${clean}`;
      return json(200, clean === text ? { text } : { text: marked, write: marked });
    }
    const ua = /^\/hub\/upstreams\/pool\/([^/]+)\/([^/]+)\/(accept|decline)$/.exec(p);
    if (ua && method === 'POST') {
      const u = mockUpstreams.find((o) => o.pool?.pool === decodeURIComponent(ua[1]) && o.pool.name === decodeURIComponent(ua[2]));
      if (!u?.pool) return json(400, { error: 'the pool names no such upstream' });
      u.pool.status = ua[3] === 'accept' ? 'accepted' : 'declined';
      if (ua[3] === 'decline') u.logged_in = false;
      return empty(204);
    }
    // Skill sets (ADR-0074).
    if (p === '/hub/skills' && method === 'GET') return json(200, this.hub.poolSkillState);
    if (p === '/hub/activity' && method === 'GET') return json(200, mockActivity(url.searchParams.get('session') ?? undefined));
    if (p === '/hub/mcp/scope' && method === 'GET') return json(200, mockMcpScope);
    if (p === '/hub/mcp/scope' && method === 'PUT') {
      const asked = (body?.agents ?? {}) as Record<string, McpScope>;
      for (const a of mockMcpScope.agents) {
        if (!(a.id in asked)) continue;
        a.scope = asked[a.id];
        a.registered = a.scope === 'user';
      }
      return json(200, mockMcpScope);
    }
    if (p === '/hub/activity/timeline' && method === 'GET') {
      const t = mockTimeline(url.searchParams.get('session') ?? '');
      return t ? json(200, t) : json(404, { error: 'no such session' });
    }
    if (p === '/hub/activity/transcripts' && method === 'GET') return json(200, mockTranscripts);
    if (p === '/hub/activity/transcripts' && method === 'PUT') {
      mockTranscripts.enabled = Boolean(body?.enabled);
      return json(200, mockTranscripts);
    }
    if (p === '/hub/skills/sync' && method === 'POST') return json(200, this.hub.poolSkillState);
    const sa = /^\/hub\/skills\/agents\/([^/]+)$/.exec(p);
    if (sa && method === 'PUT') {
      const a = this.hub.poolSkillState.agents.find((x) => x.id === decodeURIComponent(sa[1]));
      if (a) a.enabled = !!(body as { enabled?: boolean })?.enabled;
      this.hub.installSkills();
      for (const l of this.hub.hubSubs) l.send({ type: 'skills', skills: this.hub.poolSkillState });
      return json(200, this.hub.poolSkillState);
    }
    const sk = /^\/hub\/skills\/sets\/([^/]+)\/([^/]+)\/(skills|groups)\/([^/]+)$/.exec(p);
    if (sk && method === 'PUT') {
      const s = this.hub.poolSkillState.sets.find((x) => x.pool === decodeURIComponent(sk[1]) && x.set === decodeURIComponent(sk[2]));
      if (!s || s.state !== 'accepted') return json(409, { error: 'not accepted' });
      const on = !!(body as { enabled?: boolean })?.enabled;
      const what = decodeURIComponent(sk[4]);
      for (const k of s.skills) {
        const hit = sk[3] === 'skills' ? k.name === what : (k.group ?? '') === (what === '-' ? '' : what);
        if (hit) k.enabled = on;
      }
      this.hub.installSkills();
      for (const l of this.hub.hubSubs) l.send({ type: 'skills', skills: this.hub.poolSkillState });
      return json(200, this.hub.poolSkillState);
    }
    const ss = /^\/hub\/skills\/sets\/([^/]+)\/([^/]+)(?:\/(accept|decline|update))?$/.exec(p);
    if (ss) {
      const s = this.hub.poolSkillState.sets.find((x) => x.pool === decodeURIComponent(ss[1]) && x.set === decodeURIComponent(ss[2]));
      if (!s) return json(409, { error: 'no such set' });
      const b = (body ?? {}) as { auto?: boolean };
      if (ss[3] === 'accept') Object.assign(s, { state: 'accepted', auto: !!b.auto, skills: s.skills.map((k) => ({ ...k, enabled: true, pending: false })) });
      else if (ss[3] === 'decline') Object.assign(s, { state: 'declined', skills: s.skills.map((k) => ({ ...k, pending: false })) });
      else if (ss[3] === 'update') s.skills = s.skills.map((k) => ({ ...k, pending: false }));
      else s.auto = !!b.auto;
      this.hub.installSkills();
      for (const l of this.hub.hubSubs) l.send({ type: 'skills', skills: this.hub.poolSkillState });
      return json(200, this.hub.poolSkillState);
    }
    if (p === '/hub/pool/skills' && method === 'GET') return json(200, this.hub.poolSkills);
    if (p === '/hub/pool/skills/refresh' && method === 'POST') return json(202, {});
    if (p === '/hub/public-links/pools' && method === 'GET')
      return json(200, [{ pool: 'default', offer: { domain: mockPublicLinks.settings.domain ?? null, mode: mockPublicLinks.settings.mode, allowed: !!mockPublicLinks.settings.domain && mockPublicLinks.settings.mode !== 'off', suffix: 'dev', why: mockPublicLinks.settings.mode === 'off' ? 'an admin switched the pool\'s public links off' : undefined } }]);
    if (p === '/hub/public-links' && method === 'GET') return json(200, mockTunnel);
    if (p === '/hub/public-links/pool' && method === 'PUT') {
      Object.assign(mockTunnel, { configured: true, domain: mockPublicLinks.settings.domain, tunnel_id: 'tun-dev', pool: 'default', suffix: 'dev' });
      return json(200, mockTunnel);
    }
    if (p === '/hub/public-links/tunnel' && method === 'DELETE') {
      Object.assign(mockTunnel, { configured: false, domain: null, tunnel_id: null, pool: null, suffix: null });
      return json(200, mockTunnel);
    }
    if (p === '/hub/pool/public-links' && method === 'GET') return json(200, mockPublicLinks);
    if (p === '/hub/pool/public-links' && method === 'POST') {
      mockPublicLinks.settings = body as unknown as PoolPublicLinksAdmin['settings'];
      return json(200, mockPublicLinks);
    }
    if (p === '/hub/pool/public-links/close' && method === 'POST') {
      const host = String((body as { host?: string } | undefined)?.host ?? '');
      mockPublicLinks.links = mockPublicLinks.links.filter((l) => l.host !== host);
      return json(200, mockPublicLinks);
    }
    const deployed = deployRoute(p, method, body as Record<string, unknown> | undefined, url.searchParams);
    if (deployed) return deployed.status === 204 ? empty(204) : json(deployed.status, deployed.body);
    if (p === '/hub/pool/upstreams' && method === 'GET') return json(200, mockPoolUpstreams);
    if (p === '/hub/pool/upstreams' && method === 'POST') {
      const u = body as unknown as PoolUpstream;
      if (!u.url.startsWith('https://')) return json(400, { error: `\`${u.url}\`: a pool's upstream is a URL reached over https` });
      const at = mockPoolUpstreams.findIndex((o) => o.name === u.name);
      if (at >= 0) mockPoolUpstreams[at] = u;
      else mockPoolUpstreams.push(u);
      return json(200, mockPoolUpstreams);
    }
    const pu = /^\/hub\/pool\/upstreams\/([^/]+)$/.exec(p);
    if (pu && method === 'DELETE') {
      const at = mockPoolUpstreams.findIndex((o) => o.name === decodeURIComponent(pu[1]));
      if (at < 0) return json(404, { error: 'the pool names no such upstream' });
      mockPoolUpstreams.splice(at, 1);
      return empty(204);
    }
    const up = /^\/hub\/upstreams\/([^/]+)(?:\/(login|token|logout))?$/.exec(p);
    if (up) {
      const u = mockUpstreams.find((o) => o.name === decodeURIComponent(up[1]));
      if (!u) return json(400, { error: `no upstream \`${up[1]}\`` });
      if (method === 'DELETE' && !up[2]) mockUpstreams.splice(mockUpstreams.indexOf(u), 1);
      else if (up[2] === 'login') return json(200, { url: 'https://auth.example.com/authorize?mock=1' });
      else if (up[2] === 'token') u.logged_in = true;
      else if (up[2] === 'logout') u.logged_in = false;
      return empty(204);
    }
    if (p === '/hub/pool' && method === 'GET') return json(200, hub.pool.overview());
    if (p === '/hub/pool/share' && method === 'GET') return json(200, hub.pool.share());
    if (p === '/hub/pool/share' && method === 'PUT') return json(200, hub.pool.setShare(body as unknown as ShareSwitch));
    if (p === '/hub/pool/share/check' && method === 'POST') return json(200, hub.pool.preflight(body as unknown as ShareSwitch));
    const pn = /^\/hub\/pool\/nodes\/([^/]+)\/(pause|resume)$/.exec(p);
    if (pn && method === 'POST') {
      const r = hub.pool.pause(decodeURIComponent(pn[1]), pn[2] === 'pause');
      return json(r.status, r.body);
    }
    const pe = /^\/hub\/pool\/leases\/([^/]+)\/end$/.exec(p);
    if (pe && method === 'POST') {
      const r = hub.pool.end(decodeURIComponent(pe[1]));
      return json(r.status, r.body);
    }
    const pt = /^\/hub\/pool\/members\/([^/]+)\/tags$/.exec(p);
    if (pt && method === 'POST') {
      const r = hub.pool.tags(decodeURIComponent(pt[1]), (body as { tags?: string[] } | undefined)?.tags ?? []);
      return json(r.status, r.body);
    }
    const pg = /^\/hub\/pool\/members\/([^/]+)\/node$/.exec(p);
    if (pg && method === 'POST') {
      const r = hub.pool.grantNode(decodeURIComponent(pg[1]), (body as { node?: boolean } | undefined)?.node === true);
      return json(r.status, r.body);
    }
    const pv = /^\/hub\/pool\/members\/([^/]+)\/provision$/.exec(p);
    if (pv && method === 'POST') {
      const r = hub.pool.provision(decodeURIComponent(pv[1]), (body as { on?: boolean } | undefined)?.on === true);
      return json(r.status, r.body);
    }
    const pc = /^\/hub\/pool\/nodes\/([^/]+)\/(confirm|give-back)$/.exec(p);
    if (pc && method === 'POST') {
      const r = hub.pool.provisioned(decodeURIComponent(pc[1]), pc[2]);
      return json(r.status, r.body);
    }
    if (p === '/hub/pool/provisioning' && method === 'GET') return json(200, hub.pool.provisioning);
    if (p === '/hub/pool/provisioned' && method === 'PUT') {
      const r = hub.pool.setProvisioned((body as { on?: boolean } | undefined)?.on === true);
      return json(r.status, r.body);
    }
    const pp = /^\/hub\/pool\/nodes\/([^/]+)\/policy$/.exec(p);
    if (pp && method === 'POST') {
      const r = hub.pool.policy(decodeURIComponent(pp[1]), body as never);
      return json(r.status, r.body);
    }
    if (p === '/hub/pool/addresses' && method === 'PUT') {
      const r = hub.pool.setAddresses((body as { addresses?: string[] } | undefined)?.addresses ?? []);
      return json(r.status, r.body);
    }
    if (p === '/hub/pool/join' && method === 'POST') {
      const r = hub.pool.join();
      return json(r.status, r.body);
    }
    const pm = /^\/hub\/pool\/members\/([^/]+)\/(approve|remove|role)$/.exec(p);
    if (pm && method === 'POST') {
      const r = hub.pool.act(decodeURIComponent(pm[1]), pm[2], body as { role?: 'member' | 'admin' } | undefined);
      return json(r.status, r.body);
    }
    if (p === '/hub/inspect' && method === 'GET') {
      const path = url.searchParams.get('path') ?? '';
      if (!/^([a-z]:\\|\/)/i.test(path)) return json(400, { error: 'an absolute path, e.g. C:\\src\\shop or /home/me/src/shop' });
      const has = !/empty|new/i.test(path);
      // A path with "broken" in it has a stack file that does not load.
      const valid = /broken/i.test(path) ? { Err: `${path}\\devstack.toml: 1 problem(s)\n  - stack.nmae: unknown key` } : { Ok: null };
      return json(200, { repo: path, is_dir: !/missing/i.test(path), has_stack_file: has, valid: has ? valid : null, registered: null, id: 'b1a2c3d4e5f6' });
    }
    if (p === '/hub/stacks/scan' && method === 'POST') {
      await sleep(600);
      const root = String((body as { path?: string } | undefined)?.path ?? 'C:\\src');
      const q = (body ?? {}) as { add?: boolean; git_only?: boolean; configured_only?: boolean; depth?: number };
      const add = !!q.add;
      const gitOnly = q.git_only ?? true;
      const configuredOnly = q.configured_only ?? true;
      if (!gitOnly && !configuredOnly) return json(400, { error: '`git_only` or `configured_only`: without either, every folder is one' });
      // A repository without a stack file ("crm"), a plain folder with one
      // ("fixture"), one two levels down ("acme\worker").
      const all = [
        { repo: `${root}\\shop`, id: 'shop-3f9a1c', name: 'shop', error: null, configured: true, registered: true, added: false, git: true, depth: 1 },
        { repo: `${root}\\billing`, id: 'b111', name: 'billing', error: null, configured: true, registered: add, added: add, git: true, depth: 1 },
        { repo: `${root}\\acme\\worker`, id: 'w333', name: 'worker', error: null, configured: true, registered: add, added: add, git: true, depth: 2 },
        { repo: `${root}\\legacy`, id: 'l222', name: null, error: 'devstack.toml: unknown field `biuld`', configured: true, registered: false, added: false, git: true, depth: 1 },
        { repo: `${root}\\crm`, id: 'c444', name: 'crm', error: null, configured: false, registered: add, added: add, git: true, depth: 1 },
        { repo: `${root}\\fixture`, id: 'f555', name: 'fixture', error: null, configured: true, registered: add, added: add, git: false, depth: 1 },
      ];
      return json(
        200,
        all.filter((f) => f.depth <= (q.depth ?? 1) && (f.git || !gitOnly) && (f.configured || !configuredOnly)).map(({ git: _g, depth: _d, ...f }) => f),
      );
    }
    if (p === '/hub/update/check' && method === 'POST') return json(200, { current: '0.2.0', newer: hub.newer });
    if (p === '/hub/notify' && method === 'GET') return json(200, notify);
    if (p === '/hub/notify' && method === 'PUT') {
      const b = (body ?? {}) as { kinds?: Record<string, boolean>; muted?: string[] };
      for (const [k, on] of Object.entries(b.kinds ?? {})) {
        const kind = notify.kinds.find((x) => x.kind === k);
        if (!kind) return json(400, { error: `no kind of notification \`${k}\`` });
        kind.on = on;
      }
      if (b.muted) notify.muted = [...b.muted].sort();
      return json(200, notify);
    }
    if (p === '/hub/notify/test' && method === 'POST') return empty(204);
    if (p === '/hub/update' && method === 'POST') {
      // As if installed: the hub would restart on the new version.
      const send = (ev: HubEvent) => hub.hubSubs.forEach((l) => l.send(ev));
      send({ type: 'update', update: { running: true, error: null } });
      setTimeout(() => {
        hub.newer = null;
        send({ type: 'update', update: { running: false, error: null, installed: '0.5.0', finished: Date.now() } });
        send({ type: 'release', current: '0.5.0', newer: null });
      }, 2500);
      return empty(202);
    }
    if (p === '/hub/pick-folder' && method === 'POST') return json(200, { path: 'C:\\src\\new-shop' });
    if (p === '/hub/openers' && method === 'GET')
      return json(200, [
        { id: 'files', label: 'Explorer', kind: 'files' },
        { id: 'wt', label: 'Windows Terminal', kind: 'terminal' },
        { id: 'powershell', label: 'PowerShell', kind: 'terminal' },
        { id: 'vscode', label: 'VS Code', kind: 'editor' },
        { id: 'github-desktop', label: 'GitHub Desktop', kind: 'git' },
        { id: 'claude', label: 'Claude Desktop', kind: 'agent', prompt: 'prefill' },
        { id: 'claude-cli', label: 'Claude Code', kind: 'agent', prompt: 'prefill' },
        { id: 'orca', label: 'Orca', kind: 'agent', prompt: 'send' },
      ]);
    if (p === '/hub/open' && method === 'POST') return empty(204);
    if (p === '/hub/clone' && method === 'POST') return empty(204);
    // The hub writes the prompts (ADR-0046, amendment 2026-10-22); the mock's are short.
    if (p === '/hub/prompt' && method === 'GET') {
      const kind = url.searchParams.get('kind');
      const target = url.searchParams.get('stack') ?? url.searchParams.get('path');
      const what: Record<string, string> = {
        setup: `Set up devstack for the repository at ${target}.`,
        'fix-file': `The devstack stack file in ${target} does not load.`,
        upgrade: `Bring the devstack setup of ${target} up to devstack ${MOCK_VERSION}.`,
        'start-failed': `The devstack stack ${target} does not start.`,
        'lane-file': `The git worktree ${url.searchParams.get('path')} has no devstack stack file of its own.`,
        'lane-image': `The devstack lane of the git worktree ${url.searchParams.get('path')} cannot start on another machine of the devstack pool: its stack file names no lane image.`,
        mcp: `Register devstack's MCP server for the coding agents of ${target}.`,
      };
      if (!kind || !what[kind]) return json(400, { error: `no prompt \`${kind}\`` });
      return json(200, { text: `${what[kind]}

1. Read the stack file reference.
2. Run \`devstack check\` and \`devstack doctor\`.
3. Ask me before committing, naming the branch: the branch checked out may hold other work.`, path: target });
    }
    if (p === '/hub/agent' && method === 'POST') {
      await sleep(400);
      return empty(204);
    }
    if (p === '/hub/stacks/add' && method === 'POST') return json(200, { id: hub.stacks[0].entry.id, name: hub.stacks[0].entry.name });
    if (p === '/hub/docker/start' && method === 'POST') {
      if (hub.docker.state === 'running') return json(200, { started: null });
      hub.startDocker();
      return json(202, { started: 'Docker Desktop' });
    }

    const m = /^\/hub\/stacks\/([^/]+)(\/.*)?$/.exec(p);
    if (!m) return json(404, { error: `no route ${method} ${p}` });
    const stack = hub.stack(decodeURIComponent(m[1]));
    if (!stack) return json(404, { error: 'unknown stack' });
    const rest = m[2] ?? '';

    if (rest === '/deploy' && method === 'GET') return json(200, deployOverview(stack.view.name === 'shop'));
    if (rest === '/deploy' && method === 'POST') {
      await sleep(400);
      const b = body as { environment?: string; commit?: string } | undefined;
      const r = deployCreate(String(b?.environment ?? ''), b?.commit);
      return json(r.status, r.body);
    }

    if (rest === '/upgrade' && method === 'GET') {
      const r = hub.reviewed[stack.entry.id];
      const reviewed = r === undefined ? MOCK_VERSION : r;
      const k = hub.skills[stack.entry.id];
      const from = reviewed ?? (k && k.from !== MOCK_VERSION ? k.from : null);
      if (stack.entry.no_file) return json(200, { reviewed: null, from: null, current: MOCK_VERSION, behind: false, file: 'missing', error: null });
      if (hub.brokenFile === stack) {
        return json(200, { reviewed: null, from: null, current: MOCK_VERSION, behind: false, file: 'invalid', error: `${stack.entry.file}: unknown field \`servise\` in [services.site], expected one of \`command\`, \`watch\`, \`port\`` });
      }
      return json(200, { reviewed, from, current: MOCK_VERSION, behind: reviewed !== MOCK_VERSION, file: 'ok', error: null });
    }
    // The first stack registers devstack's MCP server, the others do not.
    if (rest === '/mcp' && method === 'GET') {
      const registered = stack === hub.stacks[0] || mockMcpScope.agents.some((a) => a.scope === 'user');
      // The first stack's agent has it a second time, under another name.
      const doubles = stack === hub.stacks[0] ? [{ agent: 'Claude Code', file: `${stack.entry.repo}\\.mcp.json`, name: 'ds' }] : [];
      return json(200, { registered, files: registered ? [`${stack.entry.repo}\\.mcp.json`] : [], doubles });
    }
    if (rest === '/up' && method === 'POST') {
      if (stack.running) return empty(202);
      // `devstack up --shift` (ADR-0082): set it, then start.
      const asked = body?.shift;
      if (asked !== undefined && asked !== null) {
        stack.setShift(asked === 'auto' ? autoShift(stack, hub.stacks) : asked === 'none' ? 0 : Number(asked));
      } else {
        // Nobody moves silently: a running stack on its ports refuses the start.
        const holders = runningHolders(stack.entry.id, hubPorts(hub.stacks, portLanes).overlaps);
        if (holders.length) {
          setTimeout(() => {
            stack.entry = { ...stack.entry, start_error: refusal(holders) };
            hub.publish();
          }, 600);
          return empty(202);
        }
      }
      stack.entry = { ...stack.entry, start_error: undefined };
      void stack.goUp();
      return empty(202);
    }
    // A stopped stack's worktrees, from the hub (ADR-0078): one for each.
    if (rest === '/worktrees' && method === 'GET') {
      return json(200, hub.worktreesOf(stack.entry.id, stack.entry.repo));
    }
    if (rest === '/lanes/start' && method === 'POST') {
      // `devstack up` in the worktree: the daemon and this lane, the main tree's services left stopped.
      const l = hub.worktreesOf(stack.entry.id, stack.entry.repo).find((w) => w.path === body?.path);
      if (!l) return json(400, { error: "not a worktree of this stack's repository" });
      stack.startedLanes.add(l.name);
      if (!stack.running) void stack.goUp({ main: false });
      return empty(202);
    }
    if (rest === '/down' && method === 'POST') {
      // Without a daemon: its containers that run all the same go (ADR-0096).
      if (!stack.running) {
        if (!stack.strayContainers) return json(503, { error: 'stack not running' });
        stack.strayContainers = false;
        hub.publish();
        return json(200, { removed: stack.view.infra.map((g) => g.project) });
      }
      setTimeout(() => stack.goDown(), 600);
      return empty(202);
    }
    if (rest === '' && method === 'DELETE') {
      hub.stacks = hub.stacks.filter((s) => s !== stack);
      hub.publish();
      return empty(204);
    }
    // Branches (ADR-0047): the worktrees below, and some without one. The
    // mock makes and removes no worktree; it answers as the hub would.
    if (rest === '/branches' && method === 'GET') {
      const day = Math.floor(Date.now() / 1000) - 86_400;
      // How far ahead and behind (ADR-0088): `main` as the stack's entry says (the start page's figure), one lane both.
      const tree = (b: string, path: string) => ({ name: b, main: false, worktree: path, upstream: `origin/${b}`, ahead: 0, behind: 0, stack_file: !stack.noStackFile.has(path) });
      return json(200, {
        fetched: day + 80_000,
        branches: [
          { name: 'main', main: true, worktree: stack.view.repo, upstream: 'origin/main', ahead: stack.entry.sync?.ahead ?? 0, behind: stack.entry.sync?.behind ?? 0, date: day + 70_000 },
          { name: 'feat/coupons', main: false, upstream: 'origin/feat/coupons', ahead: 0, behind: 0, date: day + 65_000 },
          { ...tree('agent/login-fix', 'C:\\work\\shop-agent-login-fix'), ahead: 2, behind: 1, date: day + 60_000 },
          { ...tree('review-cart', 'C:\\work\\shop-review-cart'), date: day + 50_000 },
          { ...tree('agent/checkout-totals', 'C:\\work\\_wt\\1242'), date: day + 40_000 },
          { ...tree('agent/i18n-de', 'C:\\work\\_wt\\1333'), date: day + 30_000 },
          { name: 'spike/search', main: false, date: day, stack_file: false },
          { name: 'origin/release/2.4', remote: 'origin', main: false, date: day - 90_000, stack_file: false },
          { name: 'origin/fix/vat-rounding', remote: 'origin', main: false, date: day - 200_000 },
        ],
      });
    }
    if (rest === '/fetch' && method === 'POST') {
      await sleep(900);
      return json(200, {});
    }
    // Push (ADR-0117): the main tree's branch, when it is ahead and not behind; the hub's
    // other answers are its `400`s. The push moves `origin/main` itself: level at once.
    if (rest === '/push' && method === 'POST') {
      await sleep(900);
      const s = stack.entry.sync;
      if (body?.path !== stack.view.repo || !s) return json(400, { error: 'the folder has no branch with an upstream checked out' });
      if (s.behind) return json(400, { error: `\`${s.branch}\` is ${s.behind} behind \`${s.upstream}\`: bring it up to date in a git client first` });
      delete stack.entry.sync;
      hub.publish();
      hub.bumpWorktrees(stack.entry.id);
      return json(200, {});
    }
    if (rest === '/worktrees' && method === 'POST') {
      await sleep(600);
      const branch = String(body?.new ?? body?.branch ?? '').replace(/^origin\//, '');
      const name = branch.replace(/[^a-z0-9]+/gi, '-').toLowerCase();
      // A stopped stack's new worktree is listed by the hub at once (ADR-0078).
      if (!stack.running) return json(200, { path: hub.addWorktree(stack.entry.id, stack.entry.repo, name, branch) });
      return json(200, { path: `C:\\work\\shop.worktrees\\${name}` });
    }
    if (rest === '/worktrees/remove' && method === 'POST') return json(409, { error: 'error: worktree contains modified or untracked files, use --force to delete it' });
    if (!rest.startsWith('/api/')) return json(404, { error: 'no route' });
    if (!stack.running) return json(503, { error: 'stack not running' });
    return this.daemon(stack, method, rest.slice(4), url.searchParams, body);
  }

  /** The daemon's API; what changes something goes into its journal, as the daemon's `audit` layer does (ADR-0067). */
  private async daemon(s: MockStack, method: string, p: string, q: URLSearchParams, body?: Record<string, unknown>): Promise<Response> {
    const inLane = /^\/v1\/lanes\/([^/]+)(\/v1\/.*)$/.exec(p);
    if ((inLane ? inLane[2] : p) === '/v1/journal' && method === 'GET') {
      const since = Number(q.get('since') ?? '0');
      return json(200, s.journal.filter((e) => e.at > since));
    }
    const res = await this.daemonApi(s, method, p, q, body);
    if (method !== 'GET' && method !== 'HEAD') {
      // A lane's start names its lane in the answer, as the daemon's `JournalLane` does.
      const started = p === '/v1/lanes' && method === 'POST' && res.status < 300 && res.body && typeof res.body === 'object' && 'name' in res.body ? String((res.body as { name: unknown }).name) : undefined;
      const lane = /^\/v1\/lanes\/([^/]+)\//.exec(p)?.[1] ?? started;
      const error = res.status >= 400 && res.body && typeof res.body === 'object' && 'error' in res.body ? String((res.body as { error: unknown }).error) : undefined;
      s.journalize({ at: Date.now(), via: 'dashboard', ...(lane ? { lane: decodeURIComponent(lane) } : {}), method, path: p, status: res.status, ...(error ? { error } : {}) });
    }
    return res;
  }

  private async daemonApi(s: MockStack, method: string, p: string, q: URLSearchParams, body?: Record<string, unknown>): Promise<Response> {
    // Lanes (plan §3.5): the shop repository has two other worktrees, one
    // started; a lane's API is the stack's, here.
    // Another stack's lanes are its worktrees as the hub lists them (ADR-0078).
    const others = () =>
      this.hub.worktreesOf(s.entry.id, s.entry.repo).map((w, i) => {
        const active = s.startedLanes.has(w.name);
        return { ...w, number: i + 1, port_offset: 100 * (i + 1), active, running: active ? 5 : 0, services: 5 };
      });
    const lanes = () =>
      s.view.name !== 'shop'
        ? others()
        : [
            { name: 'agent-login-fix', path: 'C:\\work\\shop-agent-login-fix', branch: 'agent/login-fix', number: 1, port_offset: 100 },
            { name: 'review-cart', path: 'C:\\work\\shop-review-cart', branch: 'review-cart', number: 2, port_offset: 200 },
            // Worktrees agents opened and left: lanes, not started.
            { name: '1242', path: 'C:\\work\\_wt\\1242', branch: 'agent/checkout-totals', number: 3, port_offset: 300 },
            { name: '1333', path: 'C:\\work\\_wt\\1333', branch: 'agent/i18n-de', number: 4, port_offset: 400 },
            { name: 'bisect', path: 'C:\\work\\shop-bisect', branch: null, number: 5, port_offset: 500 },
          ].map((l) => {
            const t0 = remoteStarts.get(l.name);
            if (t0 !== undefined && Date.now() - t0 < 40_000) {
              return { ...l, active: false, running: 0, services: 5, moving: startMove(laneNodes.get(l.name) ?? 'build-server', t0) };
            }
            if (laneRemoval?.lane === l.name && Date.now() >= laneRemoval.at) {
              return Date.now() - laneRemoval.at < 8000 ? { ...l, active: false, owns_main: false, running: 0, services: 5, removing: true } : null;
            }
            const active = l.name === 'agent-login-fix' || s.startedLanes.has(l.name);
            const owns = s.laneOwnsMain && s.view.main_served?.lane === l.name;
            // review-cart runs on a node of the pool once started (ADR-0025);
            // a lane moved goes where it was moved.
            const placed = laneNodes.get(l.name) ?? (l.name === 'review-cart' ? 'build-server' : 'local');
            const node = active && placed !== 'local' ? { node: placed } : {};
            const notices =
              this.hub.laneNotices && l.name === '1242'
                ? {
                    notices: [
                      {
                        id: 'worktree_missing',
                        level: 'error' as const,
                        text: `Its worktree ${l.path} is not there, though git still lists it. Unless it is back within 10 minutes, the lane goes, with its containers and volumes.`,
                        since: Date.now() - 2 * 60_000,
                      },
                    ],
                  }
                : {};
            const file = s.noStackFile.has(l.path) ? { main_stack_file: true } : {};
            const image = l.name === '1242' ? { not_in_pool: NO_LANE_IMAGE } : {};
            return { ...l, active, owns_main: owns, running: active ? (l.name === 'agent-login-fix' ? 3 : 5) : 0, services: 5, ...node, ...notices, ...file, ...image };
          })
          .filter((l) => l !== null);
    if (p === '/v1/lanes' && method === 'GET') return json(200, lanes());
    if (p === '/v1/lanes' && method === 'POST') {
      await sleep(600);
      const l = lanes().find((x) => x.path === body?.path);
      if (!l) return json(409, { error: 'no worktree there' });
      s.startedLanes.add(l.name);
      // `on`: a node, or `pool` (the coordinator picks build-server here).
      if (body?.on) {
        laneNodes.set(l.name, body.on === 'pool' ? 'build-server' : String(body.on));
        remoteStarts.set(l.name, Date.now());
      } else laneNodes.set(l.name, 'local');
      // On a node the daemon answers 202 and goes on in the background; here
      // it has already started by the time the dashboard looks.
      return json(body?.on ? 202 : 201, body?.on ? { ...l, active: false } : { ...l, active: true, running: 5 });
    }
    const lm = /^\/v1\/lanes\/([^/]+)\/main$/.exec(p);
    if (lm && method === 'POST') {
      await sleep(1200);
      s.serveMain(decodeURIComponent(lm[1]));
      s.emit({ type: 'snapshot', stack: s.view });
      return json(200, []);
    }
    const mv = /^\/v1\/lanes\/([^/]+)\/move$/.exec(p);
    if (mv && method === 'POST') {
      await sleep(2500);
      laneNodes.set(decodeURIComponent(mv[1]), String(body?.to ?? 'local'));
      return json(200, lanes());
    }
    const stop = /^\/v1\/lanes\/([^/]+)\/stop$/.exec(p);
    if (stop && method === 'POST') {
      s.startedLanes.delete(decodeURIComponent(stop[1]));
      return json(200, []);
    }
    if (/^\/v1\/lanes\/[^/]+\/reset$/.test(p) && method === 'POST') return json(200, []);
    // A lane restarts where it runs (warm, rebuild), or cold: stopped, its
    // data gone, started again there.
    const rs = /^\/v1\/lanes\/([^/]+)\/restart$/.exec(p);
    if (rs && method === 'POST') {
      const name = decodeURIComponent(rs[1]);
      if (!s.startedLanes.has(name)) return json(409, { error: `lane \`${name}\` is not started` });
      await sleep(body?.mode === 'cold' ? 2500 : 1500);
      return json(200, lanes());
    }
    const fw = /^\/v1\/lanes\/([^/]+)(\/v1\/.*)$/.exec(p);
    const inLaneName = fw && fw[1] !== 'main' ? decodeURIComponent(fw[1]) : null;
    if (fw) p = fw[2];
    if (p === '/v1/ports' && method === 'GET') {
      // The main tree's answer has every lane's; a lane's only its own.
      const all = daemonPorts(s, portLanes(s));
      return json(200, { ports: inLaneName ? all.filter((e) => e.lane === inLaneName) : all });
    }
    const view = () => json(200, s.view);
    if (p === '/v1/stack' && method === 'GET') return view();
    if (p === '/v1/usage' && method === 'GET') {
      const r = s.usageWithHistory();
      if (inLaneName) {
        const f = inLaneName === 'agent-login-fix' ? 0.7 : 1.3;
        r.lanes = r.lanes.map((l) => ({ ...l, name: inLaneName, cpu: l.cpu * f, memory: Math.round(l.memory * f) }));
      }
      return json(200, r);
    }
    // The store of what `prepare` makes (ADR-0062).
    if (p === '/v1/store' && method === 'GET') {
      const entries = s.storeEntries();
      return json(200, { owned: true, bytes: entries.reduce((n, e) => n + e.bytes, 0), entries });
    }
    const se = /^\/v1\/store\/([^/]+)\/([^/]+)$/.exec(p);
    if (se && method === 'DELETE') return s.removeStoreEntry(decodeURIComponent(se[1]), decodeURIComponent(se[2])) ? empty(204) : json(404, { error: 'no such entry in the store' });
    if (p === '/v1/up' && method === 'POST') {
      // The main tree's profile comes with its start (ADR-0041 point 2).
      if (!fw && typeof body?.profile === 'string') s.view.profile = body.profile || undefined;
      if (!fw)
        for (const svc of s.view.services)
          if (svc.autostart && ['stopped', 'exited', 'failed'].includes(svc.status.state)) s.startInstance(svc, svc.build_id ?? '0000000000000000');
      return empty(202);
    }
    if (p === '/v1/down' && method === 'POST') {
      if (!fw) for (const svc of s.view.services) if (!['stopped', 'completed'].includes(svc.status.state)) s.setStatus(svc.name, { state: 'stopped' });
      return empty(204);
    }

    if (/^\/v1\/infra\/[^/]+\/[^/]+\/logs$/.test(p)) {
      const t = new Date().toISOString();
      return text(200, `${t} database system is ready to accept connections\n${t} LOG:  checkpoint starting: time\n${t} ERROR:  relation "orders" does not exist`);
    }
    if (/^\/v1\/services\/[^/]+\/builds$/.test(p)) {
      const t = Date.now();
      const svc = s.view.services.find((x) => p.includes(`/${x.name}/`));
      return json(200, [
        { build: 'f00dbabe12345678', started_ms: t - 40_000, updated_ms: t - 31_000, outcome: 'failed', reason: 'Program.cs(12,5): error CS1002: ; expected', current: false },
        { build: svc?.build_id ?? 'a1b2c3d4e5f6a7b8', started_ms: t - 600_000, updated_ms: t - 588_000, outcome: 'live', reason: null, current: true },
        { build: 'cafe0000cafe0000', started_ms: t - 640_000, updated_ms: t - 637_000, outcome: 'superseded', reason: null, current: false },
        { build: '99aa88bb77cc66dd', started_ms: t - 3_600_000, updated_ms: t - 3_590_000, outcome: 'live', reason: null, current: false },
        { build: 'dead0000beef1111', started_ms: t - 7_200_000, updated_ms: t - 7_190_000, outcome: 'interrupted', reason: null, current: false },
        // Older builds of a long day: the list shows the newest first, the rest on request.
        ...Array.from({ length: 14 }, (_, i) => ({
          build: `0ld${String(i).padStart(2, '0')}0000aaaa0000`,
          started_ms: t - 86_400_000 - i * 600_000,
          updated_ms: t - 86_400_000 - i * 600_000 + 20_000,
          outcome: i % 4 === 3 ? 'superseded' : 'live',
          reason: null,
          current: false,
        })),
      ].map((b, i) => ({ ...b, artifact: i < 5, log: i < 10 })));
    }
    if (/^\/v1\/services\/[^/]+\/logs\/files$/.test(p)) {
      const t = Date.now();
      return json(200, [
        { file: `run-${t - 60_000}-5101-a1b2c3d4e5f6a7b8.log`, kind: 'run', started_ms: t - 60_000, modified_ms: t, build: 'a1b2c3d4e5f6a7b8', port: 5101, bytes: 18_400, current: true },
        { file: 'build-a1b2c3d4e5f6a7b8.log', kind: 'build', started_ms: t - 70_000, modified_ms: t - 70_000, build: 'a1b2c3d4e5f6a7b8', port: null, bytes: 6_100, current: false },
        { file: `run-${t - 3_600_000}-5100-99aa88bb77cc66dd.log`, kind: 'run', started_ms: t - 3_600_000, modified_ms: t - 90_000, build: '99aa88bb77cc66dd', port: 5100, bytes: 52_300, current: false },
      ]);
    }
    if (/^\/v1\/services\/[^/]+\/logs$/.test(p) && q.get('file')) {
      return text(200, `info: started\nwarn: something went wrong in ${q.get('file')}\nfail: Unhandled exception`);
    }

    const ga = /^\/v1\/groups\/([^/]+)\/(start|stop|restart|rebuild)$/.exec(p);
    if (ga) {
      const g = s.view.groups.find((x) => x.name === decodeURIComponent(ga[1]));
      if (!g) return json(404, { error: `no group ${ga[1]}` });
      await sleep(ga[2] === 'restart' || ga[2] === 'rebuild' ? 2500 : 900);
      for (const m of g.members) {
        const svc = s.view.services.find((x) => x.name === m);
        if (!svc) continue;
        if (ga[2] === 'stop') s.setStatus(m, { state: 'stopped' });
        else s.startInstance(svc, svc.build_id ?? '0000000000000000');
      }
      return view();
    }
    if (p === '/v1/public-link') {
      const all = s.view.services.filter((x) => x.public_link_available && x.status.state !== 'stopped');
      for (const svc of all) {
        if (method === 'DELETE') {
          if (!svc.public_link) continue;
          delete svc.public_link;
          s.emit({ type: 'public_link', service: svc.name, link: null });
        } else if (!svc.public_link || svc.public_link.state === 'failed') {
          svc.public_link = { state: 'open', since: Date.now(), url: mockLinkUrl(s.view, svc.name) };
          s.emit({ type: 'public_link', service: svc.name, link: svc.public_link });
        }
      }
      return view();
    }
    const pl = /^\/v1\/services\/([^/]+)\/public-link$/.exec(p);
    if (pl) {
      const name = decodeURIComponent(pl[1]);
      const svc = s.view.services.find((x) => x.name === name);
      if (!svc) return json(404, { error: `no service ${name}` });
      if (method === 'DELETE') {
        delete svc.public_link;
        s.emit({ type: 'public_link', service: name, link: null });
        return view();
      }
      if (!svc.public_link_available) return json(409, { error: `\`${name}\` has no port to open a public link to` });
      if (svc.status.state === 'stopped') return json(409, { error: `\`${name}\` is stopped: start it first (devstack start ${name})` });
      if (svc.public_link && svc.public_link.state !== 'failed') return view();
      const since = Date.now();
      svc.public_link = { state: 'starting', since };
      s.emit({ type: 'public_link', service: name, link: svc.public_link });
      setTimeout(() => {
        if (svc.public_link?.since !== since) return;
        svc.public_link = { state: 'open', since, url: mockLinkUrl(s.view, name) };
        s.emit({ type: 'public_link', service: name, link: svc.public_link });
      }, 2500);
      return view();
    }
    let m = /^\/v1\/services\/([^/]+)\/(start|stop|restart|rebuild|promote|rollback|build-log|logs|hot-reload-on|hot-reload-off)$/.exec(p);
    if (m) {
      const name = decodeURIComponent(m[1]);
      const action = m[2];
      const svc = s.view.services.find((x) => x.name === name);
      if (!svc) return json(404, { error: `no service ${name}` });
      if (action === 'build-log') return text(200, s.buildLog(name));
      if (action === 'logs') return text(200, '');
      if (action === 'hot-reload-on' || action === 'hot-reload-off') {
        await sleep(1500);
        svc.hot_reload = action === 'hot-reload-on';
        svc.candidate = null;
        return view();
      }
      try {
        switch (action) {
          case 'start':
            if (ready(svc.status.state)) return json(409, { error: `${name} is already running` });
            if (svc.kind === 'job') {
              s.setStatus(name, { state: 'running' });
              await sleep(2500);
              s.setStatus(name, { state: 'completed', exit_code: 0 });
              return view();
            }
            s.setStatus(name, { state: 'starting' });
            await sleep(1600);
            s.startInstance(svc, svc.build_id ?? '0000000000000000');
            return view();
          case 'stop':
            if (svc.public_link) {
              delete svc.public_link;
              s.emit({ type: 'public_link', service: name, link: null });
            }
            svc.pid = null;
            if (svc.proxy) svc.proxy = { ...svc.proxy, upstream: null, active: 0 };
            s.setStatus(name, { state: 'stopped' });
            return view();
          case 'rebuild':
          case 'restart': {
            if (s.failedBuild.has(name) && name === 'api') {
              s.cand(name, 'building');
              s.buildsActive++;
              await sleep(2600);
              s.buildsActive--;
              s.cand(name, 'failed', null, failedReason);
              return json(409, { error: failedReason });
            }
            await s.candidateFlow(name, { changed: false, buildMs: 2800 });
            return view();
          }
          case 'promote': {
            const c = svc.candidate;
            if (!c || c.state !== 'held' || !c.build_id) return json(409, { error: `${name} has no held candidate to promote` });
            const build = c.build_id;
            s.cand(name, 'switching', build, 'running the migrate job');
            if (s.view.services.some((x) => x.name === 'migrate')) {
              s.setStatus('migrate', { state: 'running' });
              s.log('migrate', `${stamp()} info: Migrations[0] Applying 20261015_AddOrderNotes`);
              await sleep(1800);
              s.log('migrate', `${stamp()} info: Migrations[0] Done, 1 migration applied`);
              s.setStatus('migrate', { state: 'completed', exit_code: 0 });
            }
            await s.switchTo(name, build);
            return view();
          }
          case 'rollback': {
            const prev = s.previous[name];
            if (!prev || prev === svc.build_id) return json(409, { error: `${name} has no previous build to roll back to` });
            await s.switchTo(name, prev);
            return view();
          }
        }
      } catch (e) {
        if (e instanceof Abort) return json(503, { error: 'stack not running' });
        throw e;
      }
    }

    m = /^\/v1\/infra\/([^/]+)\/([^/]+)\/(start|stop|restart|rebuild)$/.exec(p);
    if (m && method === 'POST') {
      const group = decodeURIComponent(m[1]);
      const service = decodeURIComponent(m[2]);
      if (m[3] === 'stop') {
        s.infra(group, service, 'exited', '', `${service} stopped`);
        return empty(204);
      }
      if (m[3] === 'rebuild') await sleep(1800); // the image is built first
      s.infra(group, service, 'restarting', 'starting', `${service} ${m[3] === 'start' ? 'starting' : 'restarting'}`);
      setTimeout(() => s.infra(group, service, 'running', /cache|collector/.test(service) ? '' : 'healthy', `${service} running`), 2600);
      return empty(204);
    }

    m = /^\/v1\/commands\/([^/]+)(\/runs)?$/.exec(p);
    if (m) {
      const name = decodeURIComponent(m[1]);
      const cmd = s.view.commands.find((c) => c.name === name);
      if (!cmd) return json(404, { error: `no command ${name}` });
      if (m[2]) return json(200, s.runs.filter((r) => r.command === name));
      if (method !== 'POST') return json(405, { error: 'method not allowed' });
      if (cmd.confirm && body?.confirm !== true) return json(428, { confirm: cmd.confirm });
      for (const r of cmd.requires) {
        const svc = s.view.services.find((x) => x.name === r);
        const ctr = s.view.infra.flatMap((g) => g.containers).find((c) => c.service === r);
        const state = svc ? svc.status.state : ctr ? (ctr.state === 'running' ? 'running' : ctr.state) : 'missing';
        // A job that still runs is not ready (#591), as the daemon counts it.
        const isReady = svc ? statusBucket(svc) === 'healthy' : ready(state);
        if (!isReady) return json(409, { error: `${name} requires ${r}, which is not ready (${state})` });
      }
      const run = s.startRun(name, commandPlan(name));
      return json(202, { run: run.id });
    }

    m = /^\/v1\/runs\/(\d+)$/.exec(p);
    if (m) {
      const run = s.runs.find((r) => r.id === Number(m![1]));
      return run ? json(200, run) : json(404, { error: 'no such run' });
    }
    void q;
    return json(404, { error: `no route ${method} ${p}` });
  }

  subscribe<T = unknown>(path: string, handlers: StreamHandlers<T>): Subscription {
    const hub = this.hub;
    let closed = false;
    let route: Route = null;
    let timer: ReturnType<typeof setTimeout> | null = null;
    let attempt = 0;

    const fail = () => {
      route?.stop();
      route = null;
      if (closed) return;
      handlers.onState?.('error');
      timer = setTimeout(open, Math.min(8000, 800 * 2 ** Math.min(attempt++, 4)));
    };
    const send = (d: unknown) => {
      if (!closed) handlers.onMessage(d as T);
    };
    const listener = <E,>(): Listener<E> => ({ send: (d: E) => send(d), kill: () => fail() });

    const open = () => {
      if (closed) return;
      handlers.onState?.('connecting');
      timer = setTimeout(() => {
        if (closed) return;
        route = hub.hubDown ? null : this.attach(viewedAs(path), listener);
        if (!route) return fail();
        attempt = 0;
        handlers.onState?.('open');
      }, 120);
    };

    const untrack = hub.track({
      reconnect: () => {
        if (closed) return;
        if (timer) clearTimeout(timer);
        if (hub.hubDown) fail();
        else if (!route) open();
      },
    });
    open();
    return {
      close() {
        closed = true;
        if (timer) clearTimeout(timer);
        route?.stop();
        untrack();
      },
    };
  }

  /** Connects a stream to the fake hub; null = the server would refuse it (401/503/404). */
  private attach(path: string, listener: <E>() => Listener<E>): Route {
    const hub = this.hub;
    if (hub.unpaired) return null;
    const url = new URL(path, 'http://hub');
    const p = url.pathname;
    if (p === '/hub/events') {
      const l = listener<HubEvent>();
      l.send({ type: 'stacks', stacks: hub.entries() });
      l.send({ type: 'docker', docker: hub.docker });
      l.send({ type: 'release', current: '0.4.0', newer: hub.newer, error: hub.releaseError });
      l.send({ type: 'guests', guests: hub.guests });
      l.send({ type: 'pools', pools: hub.pools });
      l.send({ type: 'skills', skills: hub.poolSkillState });
      l.send({ type: 'worktrees', worktrees: hub.worktreeVersions });
      l.send({ type: 'attention', items: hub.attention() });
      l.send({ type: 'summary', stacks: hub.glances() });
      hub.hubSubs.add(l);
      return { stop: () => hub.hubSubs.delete(l) };
    }
    const m = /^\/hub\/stacks\/([^/]+)\/api(\/.*)$/.exec(p);
    if (!m) return null;
    const s = hub.stack(decodeURIComponent(m[1]));
    if (!s || !s.running) return null;
    const rest = m[2];
    if (rest === '/v1/events') {
      const off = s.subscribeEvents(listener<StackEvent>());
      return { stop: off };
    }
    const lanePath = /^\/v1\/lanes\/[^/]+(\/v1\/.*)$/.exec(rest);
    const restInLane = lanePath ? lanePath[1] : rest;
    if (restInLane === '/v1/events') {
      const off = s.subscribeEvents(listener<StackEvent>());
      return { stop: off };
    }
    let mm = /^\/v1\/services\/([^/]+)\/logs\/stream$/.exec(restInLane);
    if (mm) {
      const tail = Number(url.searchParams.get('tail') ?? '200');
      const off = s.subscribeLogs(decodeURIComponent(mm[1]), tail, listener<LogStreamEvent>());
      return { stop: off };
    }
    // A container's log: the mock replays a service's lines under its name.
    mm = /^\/v1\/infra\/[^/]+\/([^/]+)\/logs\/stream$/.exec(restInLane);
    if (mm) {
      const off = s.subscribeLogs('api', Number(url.searchParams.get('tail') ?? '200'), listener<LogStreamEvent>());
      return { stop: off };
    }
    mm = /^\/v1\/runs\/(\d+)\/log\/stream$/.exec(restInLane);
    if (mm) {
      const off = s.subscribeRunLog(Number(mm[1]), listener<RunLogEvent>());
      return off ? { stop: off } : null;
    }
    return null;
  }
}

function commandPlan(name: string): { lines: string[]; fail?: string; stepMs?: number } {
  switch (name) {
    case 'reset-db':
      return {
        lines: [
          'Stopping api and worker',
          'DROP DATABASE shop',
          'CREATE DATABASE shop',
          'Running migrate: 14 migrations',
          '  20260901_Initial ... ok',
          '  20260915_AddInventory ... ok',
          '  20261015_AddOrderNotes ... ok',
          'Seeding demo data ... 468 rows',
          'Starting api and worker',
          'done in 6.2 s',
        ],
        stepMs: 550,
      };
    case 'seed':
      return { lines: ['Seeding customers... 120', 'Seeding products... 48', 'Seeding orders... 300', 'done in 2.0 s'], stepMs: 500 };
    case 'lint':
      return Math.random() < 0.5
        ? { lines: ['eslint src/', 'stylelint src/**/*.css', 'no problems'] }
        : {
            lines: ['eslint src/', "src/web/checkout.ts:88:3  warning  Unexpected console statement  no-console", "src/web/cart.ts:14:7  error  'total' is assigned a value but never used  no-unused-vars", '1 problem (1 error, 0 warnings)'],
            fail: 'exit code 1',
          };
    default:
      return { lines: [`running ${name}`, 'working...', 'done'] };
  }
}

/** A public link's address in the mock: below the named tunnel's domain when the stack has one (ADR-0090), else a Quick Tunnel's. */
function mockLinkUrl(view: StackView, service: string): string {
  return view.public_link_domain ? `https://${service}-${view.name}.${view.public_link_domain}` : `https://${service}-quiet-river-stone.trycloudflare.com`;
}

/** The pool's public links in the mock (ADR-0092): a domain behind Access, one member's link open. */
const mockPublicLinks: PoolPublicLinksAdmin = {
  settings: { domain: 'dev-team.link', mode: 'access', tag: null },
  token: true,
  access: { Ok: true },
  links: [{ host: 'web-feat-cart-shop--laptop-anna.dev-team.link', member: 'a1b2c3', name: 'laptop-anna', since: Math.floor(Date.now() / 1000) - 1800 }],
  blocked: [],
};
const mockTunnel: PublicLinksState = { configured: false, domain: null, tunnel_id: null, pool: null, suffix: null, connector: { state: 'off', since: Date.now() }, hosts: [], refused: {} };
