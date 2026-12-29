// The one seam between the dashboard and the outside world. `real.ts` talks to
// the hub over HTTP, and reads the event streams over its WebSocket
// (`/hub/ws`); `mock/` fakes the hub in the
// browser. Everything above this file is identical for both.

/** State of one event stream subscription. */
export type StreamState = 'connecting' | 'open' | 'error';

export type StreamHandlers<T> = {
  onMessage(data: T): void;
  /** Called on every state change; `error` is followed by a reconnect with backoff. */
  onState?(state: StreamState): void;
};

export type Subscription = { close(): void };

/** The answer to an HTTP request. `body` is parsed JSON when the response is JSON, else text (or null). */
export type Response<T = unknown> = {
  status: number;
  ok: boolean;
  body: T | string | null;
};

/** Thrown when the hub cannot be reached at all (network error, hub process gone). */
export class Unreachable extends Error {
  constructor(message = 'devstack hub is not reachable') {
    super(message);
    this.name = 'Unreachable';
  }
}

export interface Transport {
  /** Human-readable name shown in the UI ("live" or "mock"). */
  readonly kind: 'real' | 'mock';
  /**
   * One HTTP request, same-origin with credentials; `body` is sent as JSON.
   * Rejects with `Unreachable` when the network fails; HTTP errors resolve.
   */
  request<T = unknown>(method: string, path: string, body?: unknown): Promise<Response<T>>;
  /**
   * Opens an event stream (SSE, one JSON object per message). The transport
   * reconnects with backoff on errors until `close()` is called.
   */
  subscribe<T = unknown>(path: string, handlers: StreamHandlers<T>): Subscription;
}

/** Paths, relative to the hub origin. */
export const paths = {
  session: '/hub/session',
  hubEvents: '/hub/events',
  hubUpdate: '/hub/update',
  hubUpdateCheck: '/hub/update/check',
  notify: '/hub/notify',
  notifyTest: '/hub/notify/test',
  dockerStart: '/hub/docker/start',
  inspect: (path: string) => `/hub/inspect?path=${encodeURIComponent(path)}`,
  stackAdd: '/hub/stacks/add',
  pickFolder: '/hub/pick-folder',
  openers: '/hub/openers',
  openerIcon: (id: string) => `/hub/openers/${encodeURIComponent(id)}/icon`,
  open: '/hub/open',
  clone: '/hub/clone',
  prompt: (kind: string, target: { stack?: string; path?: string }) =>
    `/hub/prompt?kind=${encodeURIComponent(kind)}${target.stack !== undefined ? `&stack=${encodeURIComponent(target.stack)}` : ''}${target.path !== undefined ? `&path=${encodeURIComponent(target.path)}` : ''}`,
  agent: '/hub/agent',
  scanStacks: '/hub/stacks/scan',
  up: (stack: string) => `/hub/stacks/${enc(stack)}/up`,
  /** `restart`: the daemon leaves its lanes to the next one (ADR-0052); `all`: the lanes stop too, and the daemon exits. */
  down: (stack: string, infra = true, restart = false, all = false) =>
    `/hub/stacks/${enc(stack)}/down?infra=${infra}${restart ? '&restart=true' : ''}${all ? '&all=true' : ''}`,
  forget: (stack: string) => `/hub/stacks/${enc(stack)}`,
  branches: (stack: string) => `/hub/stacks/${enc(stack)}/branches`,
  worktrees: (stack: string) => `/hub/stacks/${enc(stack)}/worktrees`,
  worktreeRemove: (stack: string) => `/hub/stacks/${enc(stack)}/worktrees/remove`,
  laneStart: (stack: string) => `/hub/stacks/${enc(stack)}/lanes/start`,
  fetch: (stack: string) => `/hub/stacks/${enc(stack)}/fetch`,
  push: (stack: string) => `/hub/stacks/${enc(stack)}/push`,
  /** What a tree of the stack would deploy, and where it may (`path`: a worktree; none: the main tree). */
  deploy: (stack: string, path?: string | null) => `/hub/stacks/${enc(stack)}/deploy${path ? `?path=${encodeURIComponent(path)}` : ''}`,
  deployLog: (target: string, id: string, offset = 0) => `/hub/pool/deploy/${enc(target)}/deployments/${enc(id)}/log?offset=${offset}`,
  deployConfirm: (target: string, id: string) => `/hub/pool/deploy/${enc(target)}/deployments/${enc(id)}/confirm`,
  deployRollback: (target: string) => `/hub/pool/deploy/${enc(target)}/rollback`,
  poolDeployTargets: '/hub/pool/deploy-targets',
  poolDeployTarget: (name: string) => `/hub/pool/deploy-targets/${enc(name)}`,
  upgrade: (stack: string) => `/hub/stacks/${enc(stack)}/upgrade`,
  mcp: (stack: string) => `/hub/stacks/${enc(stack)}/mcp`,
  /** Where devstack's MCP server is registered for each coding agent. */
  mcpScope: '/hub/mcp/scope',
  pool: '/hub/pool',
  upstreams: '/hub/upstreams',
  upstreamFilters: '/hub/upstreams/filters',
  upstreamFilterTest: '/hub/upstreams/filters/test',
  upstream: (name: string) => `/hub/upstreams/${enc(name)}`,
  upstreamLogin: (name: string) => `/hub/upstreams/${enc(name)}/login`,
  upstreamToken: (name: string) => `/hub/upstreams/${enc(name)}/token`,
  upstreamLogout: (name: string) => `/hub/upstreams/${enc(name)}/logout`,
  upstreamAccept: (pool: string, name: string) => `/hub/upstreams/pool/${enc(pool)}/${enc(name)}/accept`,
  upstreamDecline: (pool: string, name: string) => `/hub/upstreams/pool/${enc(pool)}/${enc(name)}/decline`,
  pools: '/hub/pools',
  poolShared: '/hub/pool/shared',
  poolTelemetry: '/hub/pool/telemetry',
  poolHistory: (pool: string, node: string | undefined, range: string) =>
    `/hub/pool/history?range=${range}${pool !== 'default' ? `&pool=${enc(pool)}` : ''}${node ? `&node=${enc(node)}` : ''}`,
  poolSharedOpen: (lease: string) => `/hub/pool/shared/${enc(lease)}/open`,
  poolSharedConnect: (lease: string) => `/hub/pool/shared/${enc(lease)}/connect`,
  poolSharedDisconnect: (lease: string) => `/hub/pool/shared/${enc(lease)}/disconnect`,
  poolDefaultOn: '/hub/pool/default-on',
  poolPlacement: (pool: string, repo: string, lane: string, profile?: string, gpus?: number) =>
    `/hub/pool/placement?repo=${enc(repo)}&lane=${enc(lane)}${pool !== 'default' ? `&pool=${enc(pool)}` : ''}${profile ? `&profile=${enc(profile)}` : ''}${gpus ? `&gpus=${gpus}` : ''}`,
  poolShare: '/hub/pool/share',
  poolShareCheck: '/hub/pool/share/check',
  poolApprove: (id: string) => `/hub/pool/members/${enc(id)}/approve`,
  poolRemove: (id: string) => `/hub/pool/members/${enc(id)}/remove`,
  poolRole: (id: string) => `/hub/pool/members/${enc(id)}/role`,
  poolPause: (id: string, paused: boolean) => `/hub/pool/nodes/${enc(id)}/${paused ? 'pause' : 'resume'}`,
  poolEnd: (lease: string) => `/hub/pool/leases/${enc(lease)}/end`,
  poolUpdate: (id: string) => `/hub/pool/nodes/${enc(id)}/update`,
  poolPrune: (id: string) => `/hub/pool/nodes/${enc(id)}/prune`,
  poolJoin: '/hub/pool/join',
  poolAddresses: '/hub/pool/addresses',
  poolTags: (id: string) => `/hub/pool/members/${enc(id)}/tags`,
  poolNode: (id: string) => `/hub/pool/members/${enc(id)}/node`,
  poolPolicy: (id: string) => `/hub/pool/nodes/${enc(id)}/policy`,
  poolProvision: (id: string) => `/hub/pool/members/${enc(id)}/provision`,
  poolConfirm: (id: string) => `/hub/pool/nodes/${enc(id)}/confirm`,
  poolGiveBack: (id: string) => `/hub/pool/nodes/${enc(id)}/give-back`,
  poolProvisioning: '/hub/pool/provisioning',
  poolProvisioned: '/hub/pool/provisioned',
  poolUpstreams: '/hub/pool/upstreams',
  /** The pool's public links as an admin sees and sets them (ADR-0092). */
  poolPublicLinks: '/hub/pool/public-links',
  poolPublicLinkClose: '/hub/pool/public-links/close',
  /** This machine's named tunnel (ADR-0091), and what the pools offer (ADR-0092). */
  publicLinks: '/hub/public-links',
  publicLinksPools: '/hub/public-links/pools',
  publicLinksPool: '/hub/public-links/pool',
  publicLinksTunnel: '/hub/public-links/tunnel',
  poolSkills: '/hub/pool/skills',
  poolSkill: (name: string) => `/hub/pool/skills/${enc(name)}`,
  poolSkillsRefresh: '/hub/pool/skills/refresh',
  hubSkills: '/hub/skills',
  activity: (q: { tree?: string; session?: string } = {}) => {
    const p = new URLSearchParams();
    if (q.tree) p.set('tree', q.tree);
    if (q.session) p.set('session', q.session);
    const s = p.toString();
    return `/hub/activity${s ? `?${s}` : ''}`;
  },
  /** A session in time: its turns, calls and marks. */
  timeline: (session: string, agent: string) => `/hub/activity/timeline?${new URLSearchParams({ session, agent }).toString()}`,
  /** Whether the hub reads the agents' transcripts (off by default). */
  transcripts: '/hub/activity/transcripts',
  /** Every registered stack's ports and their overlaps (ADR-0082). */
  hubPorts: '/hub/ports',
  skillsSync: '/hub/skills/sync',
  skillsAgent: (id: string) => `/hub/skills/agents/${enc(id)}`,
  skillSet: (pool: string, set: string) => `/hub/skills/sets/${enc(pool)}/${enc(set)}`,
  skillSetDo: (pool: string, set: string, what: 'accept' | 'decline' | 'update') => `/hub/skills/sets/${enc(pool)}/${enc(set)}/${what}`,
  skillSwitch: (pool: string, set: string, name: string) => `/hub/skills/sets/${enc(pool)}/${enc(set)}/skills/${enc(name)}`,
  skillGroup: (pool: string, set: string, group: string) => `/hub/skills/sets/${enc(pool)}/${enc(set)}/groups/${enc(group || '-')}`,
  poolUpstream: (name: string) => `/hub/pool/upstreams/${enc(name)}`,
  /**
   * A daemon path of `stack`. With a `lane` (plan §3.5) it goes to that
   * lane's API, except the lane routes themselves, which the main tree's
   * daemon answers; `null`: the main working tree. The caller names the
   * lane: the stack store knows which one is shown (`useStack().apiLane`).
   */
  api: (stack: string, path: string, lane: string | null = null) => {
    // A lane shared with this machine (ADR-0040): read through its node.
    const shared = sharedRef(stack);
    if (shared) return `/hub/pool/shared/${enc(shared.lease)}/api${path}${path.includes('?') ? '&' : '?'}pool=${enc(shared.pool)}`;
    return `/hub/stacks/${enc(stack)}/api${lane && path.startsWith('/v1/') && !path.startsWith('/v1/lanes') ? `/v1/lanes/${enc(lane)}` : ''}${path}`;
  },
};

/** The id under which the dashboard shows a lane shared with this machine (ADR-0040). */
export function sharedId(pool: string, lease: string): string {
  return `shared~${pool}~${lease}`;
}

/** The pool and lease of a [`sharedId`], or `null` for a stack of this machine. */
export function sharedRef(id: string | null | undefined): { pool: string; lease: string } | null {
  const m = id ? /^shared~([^~]+)~(.+)$/.exec(id) : null;
  return m ? { pool: m[1], lease: m[2] } : null;
}

export const v1 = {
  stack: '/v1/stack',
  lanes: '/v1/lanes',
  laneMain: (lane: string) => `/v1/lanes/${enc(lane)}/main`,
  lane: (lane: string) => `/v1/lanes/${enc(lane)}`,
  laneStop: (lane: string) => `/v1/lanes/${enc(lane)}/stop`,
  laneReset: (lane: string) => `/v1/lanes/${enc(lane)}/reset`,
  laneRestart: (lane: string) => `/v1/lanes/${enc(lane)}/restart`,
  laneMove: (lane: string) => `/v1/lanes/${enc(lane)}/move`,
  events: '/v1/events',
  journal: (since = 0) => `/v1/journal?since=${since}`,
  usage: '/v1/usage?history=true',
  store: '/v1/store',
  storeEntry: (service: string, key: string) => `/v1/store/${enc(service)}/${enc(key)}`,
  up: '/v1/up',
  down: '/v1/down',
  /** The tree's own stop: its services and containers; the daemon and the other lanes stay. */
  downTree: '/v1/down?infra=true',
  /** Without history: what a tree uses now. */
  usageNow: '/v1/usage',
  /** The ports the tree holds or uses; the main tree's include its lanes' (ADR-0082). */
  ports: '/v1/ports',
  logStream: (service: string, tail = 500, build?: string) =>
    `/v1/services/${enc(service)}/logs/stream?tail=${tail}${build ? `&build=${enc(build)}` : ''}`,
  buildLog: (service: string) => `/v1/services/${enc(service)}/build-log`,
  logFiles: (service: string) => `/v1/services/${enc(service)}/logs/files`,
  builds: (service: string, limit = 50) => `/v1/services/${enc(service)}/builds?limit=${limit}`,
  keptLog: (service: string, file: string, tail = 2000) => `/v1/services/${enc(service)}/logs?file=${enc(file)}&tail=${tail}`,
  serviceAction: (service: string, action: ServiceAction) => `/v1/services/${enc(service)}/${action}`,
  /** POST opens a public link to every service of the tree that may have one, DELETE closes them. */
  publicLinks: '/v1/public-link',
  /** POST opens a service's public link, DELETE closes it. */
  publicLink: (service: string) => `/v1/services/${enc(service)}/public-link`,
  groupAction: (group: string, action: GroupAction) => `/v1/groups/${enc(group)}/${action}`,
  infraAction: (group: string, service: string, action: 'start' | 'stop' | 'restart' | 'rebuild') => `/v1/infra/${enc(group)}/${enc(service)}/${action}`,
  infraLogs: (group: string, service: string, tail = 1000) => `/v1/infra/${enc(group)}/${enc(service)}/logs?tail=${tail}`,
  infraLogStream: (group: string, service: string, tail = 500) => `/v1/infra/${enc(group)}/${enc(service)}/logs/stream?tail=${tail}`,
  command: (name: string) => `/v1/commands/${enc(name)}`,
  commandRuns: (name: string) => `/v1/commands/${enc(name)}/runs`,
  run: (id: number) => `/v1/runs/${id}`,
  runLogStream: (id: number) => `/v1/runs/${id}/log/stream`,
};

export type ServiceAction = 'start' | 'stop' | 'restart' | 'rebuild' | 'promote' | 'rollback' | 'hot-reload-on' | 'hot-reload-off';
export type GroupAction = 'start' | 'stop' | 'restart' | 'rebuild';
/** How a lane restarts: `warm` from the artifacts there are, `rebuild` built again, `cold` built again with its data seeded again. */
export type RestartMode = 'warm' | 'rebuild' | 'cold';

function enc(s: string): string {
  return encodeURIComponent(s);
}
