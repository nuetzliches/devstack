// Types of the dashboard API (docs/dashboard-api.md). All JSON is snake_case,
// all times are Unix milliseconds.

// ---------------------------------------------------------------- hub

export type DaemonInfo = {
  pid: number;
  port: number;
  started: number;
  version: string;
  /** A restart carries its lanes over to the next daemon (ADR-0052); older hubs and daemons omit it (it stops them). */
  carries_lanes?: boolean;
};

export type StackEntry = {
  id: string;
  name: string;
  file: string;
  repo: string;
  running: boolean;
  daemon: DaemonInfo | null;
  last_seen: number | null;
  /** When its repository last got a commit, on any branch (Unix seconds). Absent while unknown; older hubs omit it. */
  last_commit?: number;
  /** How far the branch of its main working tree is ahead of and behind its upstream, as of the last fetch. Absent without an upstream and while level; older hubs omit it. */
  sync?: { branch: string; upstream: string; ahead: number; behind: number };
  /** Why the last start from the dashboard failed, while the stack is down. Older hubs omit it. */
  start_error?: string;
  /** What its main tree's ports are moved by on this machine (ADR-0082); 0: the stack file's ports. Older hubs omit it. */
  shift?: number;
  /** Its stack file is gone: a setup broken off after it was registered, or the file removed since. */
  no_file?: boolean;
};

export type HubSession = {
  version: string;
  /** Why the dashboard cannot start a stopped hub: no `devstack://` link on the hub's platform ("not on macOS yet"); null where it can. Older hubs leave it out. */
  link_unavailable?: string | null;
};

/** The Docker engine as the hub sees it (`GET /hub/docker`, `docker` events). */
export type DockerEngine =
  | { state: 'running'; version: string }
  | { state: 'stopped'; starter: string | null; hint: string }
  | { state: 'missing' };

export type HubEvent =
  | { type: 'stacks'; stacks: StackEntry[] }
  | { type: 'docker'; docker: DockerEngine }
  /** A newer release than the hub (`newer`), or none; why the last check failed (`error`; older hubs leave it out). */
  | { type: 'release'; current: string; newer: string | null; error?: string | null }
  /** The dashboard's update (`POST /hub/update`): running, or how the last one ended. Older hubs never send it. */
  | { type: 'update'; update: UpdateState }
  /** Lanes of other members that run on this machine, every pool; older hubs never send it. */
  | { type: 'guests'; guests: Guest[] }
  /** The pools this machine follows over their coordinators' streams (ADR-0073), by name. */
  | { type: 'pools'; pools: Record<string, PoolFeed> }
  /** The pools' skill sets on this machine (ADR-0074); older hubs never send it. */
  | { type: 'skills'; skills: PoolSkillsState }
  /** A version of each stack's worktrees (ADR-0078): read a stack's lanes again when its version changes. Older hubs never send it. */
  | { type: 'worktrees'; worktrees: Record<string, string> }
  /** A record was added to the agents' activity (`GET /hub/activity`): read it again. Older hubs never send it. */
  | { type: 'activity'; at: number }
  /** What needs attention in every stack (ADR-0097), first and on every change; older hubs never send it. */
  | { type: 'attention'; items: AttentionItem[] }
  /** Every stack's figures for the start page, first and on every change; older hubs never send it. */
  | { type: 'summary'; stacks: StackGlance[] }
  /** Something happened once in the hub that no request reports (ADR-0050): a toast. */
  | { type: 'notice'; level: NoticeLevel; text: string };

/**
 * A stack at a glance (`summary` events, as `GET /hub/summary` has it without
 * the attention items): `ready` of `total` of the main tree's services run,
 * healthy or done; `lanes` started; `jobs` running in the main tree and the
 * lanes; `lane_ready` of `lane_total` the lanes' services, summed. Older hubs
 * leave the last three out. `trees`: each tree whose stream the hub follows.
 */
export type StackGlance = {
  id: string;
  state: 'stopped' | 'starting' | 'stopping' | 'ok' | 'attention';
  ready: number;
  total: number;
  lanes: number;
  jobs?: number;
  lane_ready?: number;
  lane_total?: number;
  /** None while the stack does not run; older hubs leave it out. */
  trees?: TreeGlance[];
};

/**
 * One tree of a stack (the main tree, or a started lane) as its stream shows
 * it now, for the sidebar's dots of every stack.
 */
export type TreeGlance = {
  /** The lane; `null`: the main working tree. */
  lane: string | null;
  ready: number;
  total: number;
  starting: boolean;
  jobs: number;
  /** It runs something of its own: of the main tree, not the services it keeps for running lanes. The hub counts native services only: with `total` 0 the containers decide, which it does not see. */
  active: boolean;
};

/**
 * Something in a stack that needs attention, as the hub's summary lists it
 * (ADR-0060, ADR-0097): a failed service, build, start or lane start
 * (`error`), or a candidate held for promote (`warn`).
 */
export interface AttentionItem {
  stack: string;
  /** The lane it is in; `null`: the main working tree. */
  lane: string | null;
  /** The service it is about; `null`: the stack's or the lane's start. */
  service: string | null;
  text: string;
  detail: string;
  level: 'error' | 'warn';
}

/**
 * A pool as the hub follows it (ADR-0073): `live` while its coordinator's
 * stream is open; `old` for a coordinator without one (read when the pool
 * area opens). `versions`: of each part of the pool (`members`, `nodes`,
 * `leases`, `upstreams`, `telemetry`); a part is read again when its
 * version is not the one read last.
 */
export type PoolFeed = {
  live: 'connecting' | 'live' | 'lost' | 'old';
  error?: string;
  versions: Record<string, string>;
};

/** The pools' skill sets on this machine (ADR-0074), as `GET /hub/skills` and `skills` events give them. */
export type PoolSkillsState = {
  /** The coding agents found here (and those switched on), with their user skill folder and their folder in a working tree (ADR-0079). */
  /** `hooks`: it gets the skills' hooks (ADR-0094); older hubs never send it. */
  agents: { id: string; name: string; dir: string; project?: string; enabled: boolean; hooks?: boolean }[];
  sets: SkillSetState[];
  conflicts: { dir: string; name: string; reason: string }[];
  errors?: string[];
  synced?: number;
};

export type SkillSetState = {
  pool: string;
  set: string;
  /** `github:owner/repo@ref/path` or `folder:path`. */
  source: string;
  /** `changed`: its source is another than the one accepted, offered again. */
  state: 'offered' | 'accepted' | 'declined' | 'changed';
  /** Updates at once; else they wait for the user. */
  auto: boolean;
  fetched?: number;
  commit?: string;
  error?: string;
  skills: SkillState[];
};

/** A skill of a set on this machine (ADR-0074, ADR-0077). */
export type SkillState = {
  name: string;
  description: string;
  sha256: string;
  /** In every folder of the agents switched on, as the set has it. */
  installed: boolean;
  /** A version the user has not taken yet (updates wait). */
  pending: boolean;
  /** Switched on; older hubs leave it out (on). */
  enabled?: boolean;
  /** `metadata.group` and `metadata.tags` of its frontmatter. */
  group?: string;
  tags?: string[];
  /** When this hub last wrote it into an agent's folder (Unix ms). */
  updated?: number;
  /** The agents whose folder holds it. */
  agents?: string[];
  /** The repositories it is bound to (`metadata.repos`, ADR-0079): it goes into their working trees only. */
  repos?: string[];
  /** The working trees it is in, a bound skill. */
  trees?: string[];
  /** How many hooks its `hooks.toml` has (ADR-0094): texts given to the agents at a session's start or on a matching prompt. */
  hooks?: number;
  /** Its hooks as they are given, for the flow (#482); only a skill switched on, and newer hubs. */
  hook_details?: HookDetail[];
};

/** When a hook gives its text. */
export type HookEvent = 'session-start' | 'prompt-submit' | 'lane-stop' | 'session-end' | 'stop' | 'subagent-start' | 'subagent-stop';

/** A hook of a skill as the hub gives it (#482). */
export type HookDetail = {
  /** Its place in the skill's `hooks.toml`. */
  index: number;
  event: HookEvent;
  /** A regex on the prompt (`prompt-submit`). */
  pattern?: string;
  /** Once a session, or once per match. */
  once: 'session' | 'match';
  /** The pool's MCP upstream it is bound to. */
  upstream?: string;
  /** The tool of `upstream` it calls on every event, whose answer is its text. */
  tool?: string;
  /** The start of its text; for a tool hook, what it calls. */
  preview: string;
  /** The agents that get it, by name. */
  agents: string[];
  /** Its upstream is there (accepted, or set up in an agent). */
  applies: boolean;
  why?: string;
};

/** A hook given, by where it is. */
export type HookRef = { pool: string; set: string; skill: string; index: number };

/** A record of the agents' activity (`GET /hub/activity`, #482): never a prompt, text, argument or answer. */
export type ActivityRecord =
  | { kind: 'hook'; at: number; event: HookEvent; agent: string; session?: string; tree: string; hooks: HookRef[]; recorded?: boolean }
  | {
      kind: 'tool';
      at: number;
      /** With its upstream's prefix (`<prefix>__<tool>`), or one of devstack's own. */
      tool: string;
      client?: string;
      tree: string;
      pid: number;
      ms: number;
      ok: boolean;
      /** The session it is put to: the latest that started in its working tree before it. */
      session?: string;
      agent?: string;
      /** A pool's upstream's tool: the upstream, and the skills whose hooks name it. */
      upstream?: string;
      skills?: string[];
    };

/** An agent's session, from its hooks' records. */
export type ActivitySession = { agent: string; session: string; tree: string; started: number; last: number; ended: boolean };

export type ActivityView = { sessions: ActivitySession[]; records: ActivityRecord[] };

/** An answer of the model in a session: when, which model, the tokens it took. */
export type TimelineTurn = {
  at: number;
  model?: string;
  /** Input not from the cache, written to the cache, read from it; output. */
  input: number;
  cache_write: number;
  cache_read: number;
  output: number;
  /** A sub-agent's: its tokens count, the context is its own. */
  sidechain?: boolean;
};

/** Where a call went: devstack's own tool, a pool upstream's through it, another MCP server, the agent's built-in tool, a sub-agent. */
export type TimelineCallKind = 'devstack' | 'upstream' | 'mcp' | 'builtin' | 'agent';

/** A tool call: its name and how long it took, never its arguments or answer. */
export type TimelineCall = {
  at: number;
  /** null: it has no answer yet (still running, or the session ended first). */
  ms: number | null;
  tool: string;
  kind: TimelineCallKind;
  ok: boolean;
  /** `upstream`: which; `mcp`: the server. */
  upstream?: string;
};

/** A moment in a session: a prompt sent (never its text), an interruption, the context compacted or cleared, an error of the model's API. */
export type TimelineMark = { at: number; kind: 'prompt' | 'interrupt' | 'compact' | 'clear' | 'error' };

/** A session in time (`GET /hub/activity/timeline`). */
export type SessionTimeline = ActivitySession & {
  /** Where the turns and calls come from: the agent's transcript, or devstack's records only. */
  source: 'transcript' | 'activity';
  /** Why the transcript was not read: `off` (not switched on), `agent` (no reader for this agent), `missing` (not found). */
  why?: 'off' | 'agent' | 'missing';
  turns: TimelineTurn[];
  calls: TimelineCall[];
  marks: TimelineMark[];
  /** The hooks devstack gave in it. */
  hooks: Extract<ActivityRecord, { kind: 'hook' }>[];
};

/** Whether the hub reads the agents' transcripts for the timeline (`/hub/activity/transcripts`); off by default. */
export type TranscriptSetting = { enabled: boolean };

/** A pool's skill set as an admin names it (`/hub/pool/skills`). */
export type PoolSkillSet = {
  name: string;
  source: { kind: 'github'; repo: string; ref: string; path: string } | { kind: 'folder'; path: string };
  to: string[];
  /** The repositories its skills without `metadata.repos` are bound to (ADR-0079). */
  repos?: string[];
  /** Folders of the source, each given to its own members (ADR-0079); then `to` and `repos` are empty. */
  folders?: { path: string; to: string[]; repos?: string[] }[];
};

/** `GET /hub/pool/skills` (admins): the sets with what the coordinator last fetched. */
export type PoolSkillsAdmin = {
  sets: (PoolSkillSet & {
    manifest: { source: string; fetched?: number; commit?: string; error?: string; skills: { name: string; description: string; repos?: string[]; folder?: string }[]; skipped?: string[] };
  })[];
  github_token: boolean;
  refresh_signed: boolean;
};

export type NoticeLevel = 'warn' | 'error';
/** A condition the user should know of that no request reports, while it holds (ADR-0050). */
export type Notice = { id: string; level: NoticeLevel; text: string; since: number };

/** A lane of another member on this machine (a lease whose node is this machine). */
export type Guest = {
  pool: string;
  lease: string;
  member: string;
  /** How the pool names the member. */
  owner: string;
  repo: string;
  lane: string;
  /** `offered`: admitted, not started yet. */
  state: 'offered' | 'running' | (string & {});
  /** Unix seconds. */
  since: number;
  /** What it asked for. */
  cpus: number;
  memory: number;
};

/**
 * The dashboard's update. A successful one stops the hub that started it; the
 * new hub reports `installed`. `finished` (ms) tells a fresh outcome from an
 * old one; older hubs send neither.
 */
export interface UpdateState {
  running: boolean;
  /** Why the last update failed: the end of its output. */
  error: string | null;
  /** The version the last update installed. */
  installed?: string | null;
  /** When the last update ended (ms since the epoch). */
  finished?: number | null;
}

// ---------------------------------------------------------------- daemon state

export type KnownServiceKind = 'service' | 'job' | 'devserver' | 'tool' | 'static';
/** The daemon sends a `String`: a newer daemon may name a kind this page does not know. */
export type ServiceKind = KnownServiceKind | (string & {});

export type Status =
  | { state: 'stopped' | 'starting' | 'running' | 'healthy' }
  | { state: 'building'; build_id: string | null }
  | { state: 'unhealthy' | 'failed'; reason: string }
  | { state: 'completed' | 'exited'; exit_code: number };

export type StatusState = Status['state'];

export type KnownCandidateState = 'changed' | 'building' | 'superseded' | 'starting' | 'switching' | 'held' | 'failed';
/** The daemon sends a `String`: a newer daemon may send a state this page does not know. */
export type CandidateState = KnownCandidateState | (string & {});

export type Candidate = {
  state: CandidateState;
  build_id: string | null;
  since: number;
  reason: string | null;
};

/** A dev server's last rebuild, read from its output (ADR-0042). */
export type Rebuild = {
  state: 'rebuilding' | 'ok' | 'failed' | (string & {});
  /** Unix ms: when it started (or ended, for one the tool reports only when done). */
  since: number;
  ms?: number;
  /** `angular`, `vite`, `webpack`, `next`, `dotnet-watch`, `tsc`, `custom`. */
  tool: string;
  errors?: string[];
};

/** What a service waits for before it starts (#635). */
export type WaitingFor = {
  service: string;
  /** `its first build failed`, `starting`, … */
  reason: string;
};

export type ProxyView = {
  port: number;
  upstream: number | null;
  build: string | null;
  pending: string | null;
  active: number;
  served: number;
  last_error: string | null;
};

/** A lane: another git worktree of the repository, running the stack beside the main one (plan §3.5). */
/** What `POST /v1/lanes/{lane}/reset` (and prune) found and did, per place. */
export type Pruned = { place: string; lane: string; bytes: number | null; why: string; removed: boolean; error: string | null };

export type LaneView = {
  name: string;
  path: string;
  /** The branch checked out in it; null: a detached HEAD. Older daemons omit it. */
  branch?: string | null;
  number: number;
  /** Started (`devstack up` in it); a lane not started runs nothing. Older daemons omit it (all started). */
  active?: boolean;
  port_offset: number;
  owns_main: boolean;
  running: number;
  services: number;
  /** Its Compose containers devstack starts that run, and all of them. Older daemons omit them. */
  containers_running?: number;
  containers?: number;
  /** The node of the pool it runs on (ADR-0025); absent: this machine. */
  node?: string;
  /** The pool of that node (ADR-0034). */
  pool?: string;
  /** Whom it is shared with in its pool (ADR-0035): member ids, tags, `*` for everyone. */
  shared_with?: string[];
  /** The profile it runs with (ADR-0041), while it runs. */
  profile?: string;
  /** Its background workers run (`--workers` or its profile), while it runs. Older daemons omit it. */
  workers?: boolean;
  /** What went wrong with it on its node lately (a sync, a renewal). */
  node_error?: string;
  /** Its node or the pool's coordinator runs another devstack than this machine, or does not say which. */
  node_warning?: string;
  /** Of a lane on a node, its containers' published ports this machine does not forward (`5353/udp`): UDP its node does not relay (ADR-0056), another protocol than TCP and UDP. Older daemons omit it. */
  not_forwarded?: string[];
  /** Why they are not (the node's devstack forwards TCP only, with its release). Older daemons omit it. */
  not_forwarded_reason?: string;
  /** A start on a node or a move under way (step of steps), or one that failed lately. */
  moving?: LaneMove;
  /** Its worktree is gone: it stops and its data goes (ADR-0024 point 7); it leaves the list after. */
  removing?: boolean;
  /** Its worktree has no stack file of its own: it runs with the main working tree's (ADR-0055). Older daemons omit it. */
  main_stack_file?: boolean;
  /** Why it cannot start on a node of the pool: the stack file it runs with names no lane image (ADR-0028). Older daemons omit it. */
  not_in_pool?: string;
  /** The dashboard's own: the daemon no longer lists it, it is shown as it was last. */
  gone?: boolean;
  /** Its notices (ADR-0050): its tree's while it runs here, and what the main tree knows of it (`worktree_missing`). */
  notices?: Notice[];
  /** Of a lane on a node, what `prepare` makes linked into its worktree from a copy on this machine (ADR-0063). Older daemons omit it. */
  links?: NodeLink[];
};

export type NodeLink = {
  path: string;
  service: string;
  state: 'linked' | 'linked (store)' | 'preparing' | 'linked (stale)' | 'not linked';
  why?: string;
};

export type LaneMove = {
  kind: 'start' | 'move';
  /** The node, `pool` (the coordinator chooses) or `local`. */
  to: string;
  step: number;
  steps: number;
  what: string;
  /** Unix ms. */
  since: number;
  error?: string;
  failed_at?: number;
  /** The phases over so far, with their time (older daemons omit it). */
  phases?: { phase: string; ms: number }[];
  /** Unix ms the current phase began. */
  phase_since?: number;
};

export type ServiceView = {
  name: string;
  kind: ServiceKind;
  groups: string[];
  port: number | null;
  /** Of a lane on a node, why its port does not reach it from here: something else holds the port here (#615). Older daemons omit it. */
  not_forwarded_here?: string;
  /** Where a browser opens it (`https://localhost:4200`); null without a port. Older daemons omit it. */
  url?: string | null;
  autostart: boolean;
  status: Status;
  build_id: string | null;
  pid: number | null;
  since: number;
  log: string | null;
  instance_port: number | null;
  proxy: ProxyView | null;
  candidate: Candidate | null;
  /** A dev server's last rebuild (ADR-0042), also its first build that failed while it starts (#635); older daemons omit it. */
  rebuild?: Rebuild | null;
  /** While it waits to start for a service it comes `after`: which, and why that one is not ready (#635). Older daemons omit it. */
  waiting_for?: WaitingFor | null;
  /** Runs the toolchain's watcher from the source tree instead of a build (older daemons omit it). */
  hot_reload?: boolean;
  /** The stack file gives the service a hot-reload mode. */
  hot_reload_available?: boolean;
  /** Where its last `prepare` outputs came from (ADR-0062), since the daemon started. Older daemons omit it. */
  prepare?: PrepareView;
  /** The last action a client took on it, and which (ADR-0067). Older daemons omit it. */
  last_action?: Change;
  /** It runs once per machine, in the main working tree only (`singleton = true`, ADR-0080): the stack's, not a lane's. Older daemons omit it. */
  singleton?: boolean;
  /** The main tree's stop keeps it while lanes run: a `singleton`, or a service one comes `after`. Older daemons omit it. */
  kept_for_lanes?: boolean;
  /** Its public link (a Cloudflare Quick Tunnel to its port), while one is open or failed; absent otherwise. */
  public_link?: PublicLink;
  /** A public link may be opened to it (a `port`, no `tunnel = false`). Older daemons omit it. */
  public_link_available?: boolean;
  /** Its running instance's own link, as it printed it (`link = { from_log }`): may hold a token. Absent until printed, and from older daemons. */
  link?: string;
  /** The stack file marks it `shortcut = true`: the overview shows it as a card of its own. Older daemons omit it. */
  shortcut?: boolean;
};

/** A service's public link: reachable from the internet by anyone with `url`. */
export type PublicLink = {
  state: 'starting' | 'open' | 'failed';
  /** `https://<words>.trycloudflare.com`, once cloudflared named it. */
  url?: string;
  /** Unix ms: when it was asked for. */
  since: number;
  /** Why it failed, or ended on its own. */
  error?: string;
};

/** Who changed something at runtime, and when (ADR-0067). */
export type Change = { via: Client; at: number; action?: string };
/** The client a change came through; `auto`: devstack itself. */
export type Client = 'cli' | 'mcp' | 'dashboard' | 'tray' | 'auto' | 'unknown';

/** A change the daemon's journal recorded (ADR-0067): a request that changed something, refused ones included, or devstack's own (`AUTO`). */
export type JournalEntry = {
  /** Unix ms. */
  at: number;
  via: Client;
  /** The lane it was for; absent: the main working tree (and every entry of a lane's daemon on a node). */
  lane?: string;
  /** `POST`, `DELETE`; `AUTO` for devstack's own. */
  method: string;
  path: string;
  status: number;
  error?: string;
};

/** Where a service's last `prepare` outputs came from (ADR-0062). */
export type PrepareView = {
  /** Copied out of the store, or `prepare` ran. */
  source: 'store' | 'run' | (string & {});
  /** Unix ms, when it was done. */
  at: number;
  /** How long: the copy, or the run. */
  ms: number;
  /** The store's key: of the entry copied, or of the one the run put. */
  key?: string;
  /** Of a copy: how long the `prepare` that made the entry took. */
  prepare_ms?: number;
  /** Of a run: why the store gave nothing; absent: the `prepare` names no `outputs`. */
  miss?: string;
  /** Of a run: what it made went into the store. */
  stored?: boolean;
};

/** `GET /v1/store`: the store of what `prepare` makes (ADR-0062). */
export type StoreView = {
  /** The daemon writes it; false: a node's store, seen from a lane there (read-only). */
  owned: boolean;
  bytes: number;
  entries: StoreEntry[];
};

export type StoreEntry = {
  service: string;
  key: string;
  outputs: string[];
  bytes: number;
  files: number;
  /** Unix ms. */
  created: number;
  /** Unix ms of the last copy out of it, else of its making. */
  last_used: number;
  prepare_ms: number;
  copy_ms?: number;
  /** Lane names whose last `prepare` came from it or went into it; `""` the main tree. */
  used_by: string[];
};

export type ContainerView = {
  /** Published ports Docker no longer forwards (accepted, closed at once); older daemons omit it. */
  unreachable?: string[];
  /** Of a lane on a node, its published ports the developer's machine does not reach (`5353/udp`): another protocol than TCP, UDP too unless the requester relays it (ADR-0056). Older daemons omit it. */
  not_forwarded?: string[];
  /** Of a lane on a node, why a published TCP port of it does not reach it from here: something else holds the port here (#615). Older daemons omit it. */
  not_forwarded_here?: string;
  service: string;
  name: string;
  state: string;
  health: string;
  /** Exit code once it is not running; 0/130/137/143 is a stop. Older daemons omit it. */
  exit_code?: number;
  ports: string[];
  /** Links for the dashboard (stack file `urls`, or http://localhost:<port> per published port). Older daemons omit it. */
  urls?: string[];
  /** The group starts it (in its `services`); false: another container of the project, which can only be stopped. Older daemons omit it. */
  managed?: boolean;
  /** Built from a `build` section: a restart builds its image first, a rebuild without the build cache (in a lane on a node, its node builds it). Older daemons omit it. */
  built?: boolean;
  /** Its fixed ports devstack holds (`main_ports`, ADR-0048): `upstream` the instance port, or the lane's while a lane serves the main ports. */
  held?: { port: number; upstream: number | null; active: number; served: number }[];
};

export type InfraView = { group: string; project: string; containers: ContainerView[]; error: string | null };

export type GroupView = { name: string; label: string; order: number | null; members: string[] };

/**
 * `GET /hub/stacks/{id}/upgrade`: the devstack the stack file was last brought
 * up to date with (`[stack] reviewed`), apart from the agent skills.
 */
export type UpgradeState = {
  reviewed: string | null;
  /** The devstack to read the changes after: `reviewed`, or for a file without it the agent skills' version when older. */
  from: string | null;
  current: string;
  /** `reviewed` is older than this devstack, or not set; `false` for a file that does not load. */
  behind: boolean;
  /** Whether there is a stack file to hold against this devstack at all. Older hubs omit it. */
  file?: 'ok' | 'missing' | 'invalid';
  /** Why it does not load (`file: 'invalid'`). */
  error?: string | null;
};

/**
 * `GET /hub/stacks/{id}/mcp`: the agent configuration files (the project's,
 * then the user's) that register `devstack mcp` for the repository.
 */
/** An entry that runs `devstack mcp` beside another one of the same agent under another name: its tools load twice. */
export type McpDouble = { agent: string; file: string; name: string };

export type McpState = { registered: boolean; files: string[]; doubles?: McpDouble[] };

/** Where devstack's MCP server is registered for a coding agent (`/hub/mcp/scope`). */
export type McpScope = 'repository' | 'user';

export type McpScopeAgent = {
  id: string;
  name: string;
  scope: McpScope;
  /** Its user configuration. */
  file: string | null;
  /** Its configuration's folder is there. */
  installed: boolean;
  /** Its user configuration registers `devstack mcp`, by the hub or not. */
  registered: boolean;
  /** Why the entry could not be written or removed. */
  error?: string;
};

export type McpScopeView = { agents: McpScopeAgent[] };

export type CommandView = { name: string; description: string; confirm: string | null; requires: string[] };

export type StackView = {
  name: string;
  /** A lane on a node: its ports something else holds on this machine, as `port` here and why (#615). Older daemons omit it. */
  not_forwarded_here?: { port: number; error: string }[];
  /** The domain of the user's named tunnel (ADR-0090): public links answer below it, at stable addresses. Absent: Quick Tunnels. */
  public_link_domain?: string;
  repo: string;
  version: string;
  /** What the main tree's ports are moved by on this machine (ADR-0082); absent: none. */
  shift?: number;
  services: ServiceView[];
  infra: InfraView[];
  groups: GroupView[];
  commands: CommandView[];
  /** The branch checked out in this working tree. Older daemons omit it. */
  branch?: string | null;
  /** The stack file changed since the daemon started; applies with the next start. Older daemons omit it. */
  config_changed?: boolean;
  /** The profile this tree runs with (ADR-0041). */
  profile?: string;
  /** The stack file's profiles, for a start with one. */
  profiles?: ProfileView[];
  /** Nothing moves with the main slot (Compose containers only, #184): serving the main ports is refused. */
  no_main_ports?: boolean;
  /** The lane on the main ports and who put it there (ADR-0067); `at` absent when the journal does not say. Older daemons omit it. */
  main_served?: { lane: string; via: Client; at?: number };
  /** The file watcher could not be set up, or lost events: edits make no candidates (or every built service got one). */
  watcher_error?: string | null;
  /** What no request reports, while it holds (ADR-0050). Older daemons omit it. */
  notices?: Notice[];
};

/** A branch of a stack's repository (ADR-0047), `GET /hub/stacks/{id}/branches`. */
export type BranchView = {
  /** `feat/login`, or `origin/feat/login` for a remote-tracking one. */
  name: string;
  /** The remote of a remote-tracking branch. */
  remote?: string;
  /** What a local branch tracks. */
  upstream?: string;
  /** Commits it has that its upstream has not, and the other way round, as of the last fetch (ADR-0088); absent without an upstream, when it is gone, or from an older hub. */
  ahead?: number;
  behind?: number;
  /** The worktree that has it checked out. */
  worktree?: string;
  /** That worktree is the main working tree. */
  main: boolean;
  /** Its last commit, Unix seconds. */
  date: number;
  /** It has a stack file at the main one's path (ADR-0055): in its worktree, else in its last commit. Older hubs omit it. */
  stack_file?: boolean;
};

export type Branches = { branches: BranchView[]; fetched?: number };

/** A profile of the stack file (ADR-0041). */
export type ProfileView = { name: string; description?: string; fresh?: boolean; command?: string };

// ---------------------------------------------------------------- usage

export type Load = { cpu: number; memory: number };
export type Point = { at: number; cpu: number; memory: number };

export type ServiceUsage = { name: string; cpu_time_ms?: number; processes?: number; history?: Point[] } & Load;
export type BuildsUsage = { name: 'builds'; cpu_time_ms?: number; processes?: number; history?: Point[] } & Load;
/** A container's hard limit from the tree's profile: cores and bytes. */
export type UsageLimit = { cpus?: number; memory?: number };
export type ContainerUsage = { group: string; service: string; history?: Point[]; /** Its profile's hard limit; older daemons omit it. */ limit?: UsageLimit } & Load;
export type GroupUsage = { name: string; history?: Point[] } & Load;
export type LaneDisk = { snapshot: number; artifacts: number; logs: number; volumes: number | null };
/** A lane's GPUs together (only a lane on a node holds its own): load in percent of one GPU, summed. */
export type LaneGpu = { count: number; name: string; memory: number; memory_used: number; load: number };
export type LaneUsage = { name: string; disk?: LaneDisk; gpu?: LaneGpu; history?: Point[] } & Load;

export type UsageReport = {
  at: number;
  services: ServiceUsage[];
  builds: BuildsUsage;
  containers: ContainerUsage[];
  groups: GroupUsage[];
  lanes: LaneUsage[];
  docker_error?: string;
};

// ---------------------------------------------------------------- events

export type RunStatus = 'running' | 'succeeded' | 'failed';

export type StackEventBody =
  | { type: 'snapshot'; stack: StackView }
  | { type: 'service'; service: string; status: Status; build_id: string | null }
  | { type: 'candidate'; service: string; candidate: Candidate | null }
  | { type: 'devserver_rebuild'; service: string; rebuild: Rebuild | null }
  | { type: 'waiting'; service: string; waiting_for: WaitingFor | null }
  | { type: 'public_link'; service: string; link: PublicLink | null }
  /** The running instance's own link is known, or gone (`null`). */
  | { type: 'service_link'; service: string; link: string | null }
  | { type: 'infra'; group: string; message: string }
  | { type: 'command'; command: string; run: number; status: RunStatus }
  | { type: 'config'; changed: boolean }
  /** The file watcher failed or lost events, or works again (`null`). */
  | { type: 'watcher'; error: string | null }
  /** This tree's notices changed: all of them (ADR-0050). */
  | { type: 'notices'; notices: Notice[] }
  /** Something happened once that no request reports (ADR-0050): a toast. */
  | { type: 'notice'; level: NoticeLevel; text: string }
  /** A worktree added or removed, a branch checked out, a lane started or stopped, the main ports moved. */
  | { type: 'lanes'; lanes: LaneView[] }
  /** A change the journal recorded (ADR-0067): the main tree's stream carries every entry, a lane's those of its lane. */
  | { type: 'journal'; entry: JournalEntry }
  | ({ type: 'usage' } & UsageReport);

export type StackEvent = { seq: number; at: number } & StackEventBody;

export type LogStreamEvent = { type: 'line'; text: string } | { type: 'instance'; build_id: string | null };

export type RunLogEvent =
  | { type: 'line'; text: string }
  | { type: 'end'; status: 'succeeded' | 'failed'; error: string | null };

// ---------------------------------------------------------------- commands

export type Run = {
  id: number;
  command: string;
  started: number;
  finished: number | null;
  status: RunStatus;
  error: string | null;
  log: string | null;
};

// ---------------------------------------------------------------- pool (ADR-0031, ADR-0032)

export type PoolRole = 'member' | 'admin';
export type PoolMemberState = 'pending' | 'approved' | 'removed';

/** A member of the pool. Times here are Unix seconds, as the coordinator keeps them. */
export type PoolMember = {
  id: string;
  name: string;
  state: PoolMemberState;
  role: PoolRole;
  requested_at: number;
  /** Where the request came from; only an admin sees it. */
  address?: string;
  /** Set by admins (ADR-0033): `team:backend`, `customer:acme`. */
  tags?: string[];
  /** As a node: what it lets run on it (ADR-0033). */
  policy?: NodePolicy;
  /** An admin granted it to run the pool's lanes (a node); absent: no. */
  node?: boolean;
  /** An admin let its lanes cause provisioning (ADR-0051 point 3); absent: no. */
  provision?: boolean;
  /** It keeps its lanes off provisioned nodes (ADR-0051 point 10); absent: it does not. */
  no_provisioned?: boolean;
  /** A node a provisioner made (ADR-0051). */
  provisioned?: { request: string; machine: string; address: string; confirmed?: boolean };
};

export type NodePolicy = {
  /** Member ids or tags that may start lanes there; empty: everyone. */
  allow?: string[];
  /** Repositories (`[stack] name`) it runs; empty: any. */
  repos?: string[];
  /** A lane's memory limit: its expected need times this (at least 2 GiB). */
  memory_headroom?: number;
  /** The most CPU cores one lane may use. */
  max_cpus?: number;
  /** What of its free CPU and memory the node offers the pool, percent (1 to 100); absent: half. */
  share_percent?: number;
  /** `lan`: the internet and the local network; `internet`: not the local network; `none`: only the lane's own containers. */
  network?: 'lan' | 'internet' | 'none';
};

export type PoolNode = {
  id: string;
  name: string;
  online: boolean;
  /** Seconds since its last report. */
  seen?: number;
  report?: {
    sharing: boolean;
    cpus: number;
    memory: number;
    api?: string;
    /** What the machine has, what its lanes use (ADR-0036). */
    total?: PoolAmount;
    used?: PoolAmount;
    /** `lane` (`<repo>/<lane>`): the lane that holds it, then not offered (ADR-0112); `busy`: in use on the machine, not offered; older nodes omit them. */
    gpus?: { name: string; memory: number; memory_used: number; load: number; offered: boolean; lane?: string; busy?: boolean }[];
    /** Stopped lanes it keeps for their next start (ADR-0038); older nodes omit it. */
    kept?: { lanes: number; bytes: number; /** Of `bytes`, the members' stores of what `prepare` makes (ADR-0062); older nodes omit it. */ store_bytes?: number };
    /** How the last update an admin ordered goes (ADR-0039). */
    update?: { at: number; state: 'draining' | 'installing' | 'restarting' | 'done' | 'refused' | 'failed' | 'cancelled' | (string & {}); target?: string; error?: string };
    /** Why it would refuse an ordered update (in a container its image is updated instead); absent: it updates itself. */
    no_update?: string;
    /** The devstack it runs; absent from a release before version reporting. */
    devstack?: PoolRelease;
  };
  /** Paused by an admin: no new lanes. */
  paused?: boolean;
  /** `server` (dedicated node), `node` (runs lanes, may reclaim), `machine` (asks for lanes), `unknown` (never reported). */
  kind?: 'server' | 'node' | 'machine' | 'unknown';
  /** A node a provisioner made (ADR-0051 point 9); absent: an enrolled machine of someone's. */
  provisioned?: ProvisionedNode;
};

/** What the coordinator tells of a provisioned node (ADR-0051 point 9). */
export type ProvisionedNode = {
  /** The provider's id of the machine. */
  machine: string;
  /** The address it enrolled from. */
  address: string;
  /** The SHA-256 of the node certificate's key it enrolled with (ADR-0051 point 6). */
  key?: string;
  size?: PoolAmount;
  /** When it enrolled (Unix seconds). */
  since: number;
  /** Seconds until it is given back, while it has no lane. */
  idle_left?: number;
  /** It admits no lane until an admin confirms it. */
  unconfirmed?: boolean;
  /** The repository it runs lanes of, when the pool provisions per repository. */
  repo?: string;
};

/** A machine the coordinator asked a provisioner for (ADR-0051), kept until it is deleted. */
export type ProvisionMachine = {
  request: string;
  /** The provider's id; empty until the provisioner answered. */
  machine: string;
  address: string;
  size?: PoolAmount;
  repo?: string;
  state: 'provisioning' | 'ready' | 'returning' | (string & {});
  /** The member whose lane caused it. */
  requester: string;
  created: number;
  deadline: number;
  /** The member it enrolled as. */
  member?: string;
  idle_since?: number;
  /** A second use of its enrolment token, or one from another address. */
  alarm?: string;
  /** Why the last deletion failed. */
  error?: string;
};

/** `GET /hub/pool/provisioning` (admins): the provisioner, the pool's settings, the machines. */
export type Provisioning = {
  /** The provisioner's address; absent: the coordinator has none. */
  provisioner?: string;
  settings: { per: 'pool' | 'repo'; confirm: 'none' | 'admin'; idle_minutes: number; max_nodes: number; max_cpus?: number; max_memory?: number };
  machines: ProvisionMachine[];
};

/** A lane on a node, as the coordinator knows it. */
export type PoolLease = {
  id: string;
  node: string;
  member: string;
  repo: string;
  lane: string;
  state: 'offered' | 'running';
  created: number;
  expires_in?: number;
};

export type PoolAuditEntry = {
  at: number;
  by: string;
  /** The coordinator's `String`: these today, others from a newer coordinator. */
  action: 'approve' | 'reject' | 'remove' | 'role' | 'pause' | 'resume' | 'end' | 'tags' | 'policy' | 'node' | 'provision' | 'confirm' | 'enrol' | (string & {});
  member: string;
  name: string;
  detail?: string;
};

/** `GET /hub/pool`: what this machine sees of its pool. */
export type PoolOverview = {
  joined: boolean;
  me?: { id: string; name: string; state: PoolMemberState; role?: PoolRole; coordinator: string; /** The address of the coordinator that answered last. */ in_use?: string | null; /** Its lanes stay off provisioned nodes (ADR-0051 point 10). */ no_provisioned?: boolean };
  members?: PoolMember[];
  nodes?: PoolNode[];
  leases?: PoolLease[];
  /** What another machine runs to join this pool. */
  join?: { coordinator: string; fingerprint: string; command: string };
  /** Admins only. */
  audit?: PoolAuditEntry[];
  /** Admins only, from a coordinator that knows provisioning (ADR-0051). */
  provisioning?: Provisioning;
};

/** Which devstack a party of the pool runs; `protocol` changes when releases no longer work together. */
export type PoolRelease = { version: string; protocol: number };

/** CPU cores and memory (bytes). */
export type PoolAmount = { cpus: number; memory: number };
/** `GET /hub/pool/share`: what this machine shares (ADR-0031 point 3). */
export type ShareStatus = {
  total: PoolAmount;
  free: PoolAmount;
  /** An approved member of a pool: only then is anything reported. */
  member: boolean;
  /** Unix ms of the last report that reached the coordinator. */
  reported_at: number | null;
  error: string | null;
  /** A node agent of the same membership runs here and reports the machine, not the hub (#170); absent from an older hub. */
  agent?: boolean;
  /** The devstack the coordinator runs, from its answer to the last report; absent from an older one. */
  coordinator?: PoolRelease;
  /** The machine's GPUs as measured; absent without one, or from an older hub. */
  gpus?: { name: string; memory: number; memory_used: number; load: number; offered: boolean; busy?: boolean }[];
  /** The share switch (ADR-0113); absent from an older hub. */
  switch?: ShareSwitch;
  /** The node agent the switch runs; absent from an older hub. */
  host?: ShareHost;
};
/** The share switch of one pool: `PUT /hub/pool/share`. `distro` is the WSL distribution on Windows. */
export type ShareSwitch = { enabled: boolean; max_cpus?: number; max_memory?: number; max_gpus?: number; distro?: string; port?: number };
/** One thing the node agent needs, and whether this machine has it; `optional`: it starts without. `fix` is the command alone, `fix_note` where it runs (absent from an older hub, whose `fix` says both). */
export type ShareCheck = { name: string; ok: boolean; detail: string; fix?: string; fix_note?: string; optional?: boolean };
/** `POST /hub/pool/share/check`: what the node agent would find with a switch, before it is on. */
export type SharePreflight = { ready: boolean; problem?: string; checks?: ShareCheck[]; distros?: string[]; prompt?: string };
/** The node agent the share switch runs, as the hub last saw it. */
export type ShareHost = {
  state: 'off' | 'unsupported' | 'blocked' | 'starting' | 'running' | 'draining' | 'failed' | 'foreign';
  detail?: string;
  api?: string;
  /** An admin granted this machine to run lanes; absent when not asked. */
  granted?: boolean;
  /** Other members' lanes running here. */
  guests: number;
  checks?: ShareCheck[];
  /** Windows: the WSL distributions there are. */
  distros?: string[];
  /** For a coding agent: how to set up what the checks miss. */
  prompt?: string;
  /** The agent's last lines of output. */
  output?: string[];
};

/** A pool this machine belongs to or asked to join (ADR-0034), `GET /hub/pools`. */
export type PoolEntry = {
  name: string;
  joined: boolean;
  state?: 'pending' | 'approved' | 'removed' | null;
  coordinator?: string | null;
  /** Where this machine reaches the coordinator, the preferred address first; known without asking it. */
  addresses?: string[] | null;
  /** The one that answered last. */
  in_use?: string | null;
};

/** An address after `PUT /hub/pool/addresses`; `problem`: it does not answer now, and is kept. */
export type PoolAddress = { address: string; problem?: string };

/** A service of a lane someone shares (ADR-0035). `forwarded`: its port here while this machine is connected to the lane (ADR-0053). */
export type SharedService = { name: string; port: number; scheme: string; here: number; forwarded?: number };

/** A lane another member shares with this machine, `GET /hub/pool/shared`. */
export type SharedLane = {
  lease: string;
  repo: string;
  lane: string;
  owner: string;
  owner_name: string;
  node: { id: string; name: string; api: string; devstack?: PoolRelease };
  services: SharedService[];
  /** The owner's devstack, from its last report. */
  owner_devstack?: PoolRelease;
};

/** Where the coordinator would start a lane, best first (ADR-0026 point 3), `GET /hub/pool/placement`.
 * `disk`: what the lane needs there beyond what is there already, `disk_room`: what the node has for lanes (ADR-0049). */
export type Placement = {
  node: string;
  name: string;
  eligible: boolean;
  why: string;
  cpus: number;
  memory: number;
  disk?: number;
  disk_room?: number;
  /** What the lane would hold there, and where that comes from (its footprint, or the estimate); absent from an older coordinator. */
  need?: { cpus: number; memory: number };
  need_from?: string;
  /** What the lane uses once up (its build not counted): the most of its last runs' 95th percentile. Shown, never admitted by; absent until a run measured it. */
  steady?: { cpus: number; memory: number };
};

/** A node's or the pool's capacity at one moment (ADR-0036), `GET /hub/pool/history`. */
export type CapacityPoint = {
  at: number;
  total_cpus: number;
  total_memory: number;
  offered_cpus: number;
  offered_memory: number;
  used_cpus: number;
  used_memory: number;
  gpus: number;
  gpus_offered: number;
  gpu_load: number;
  gpu_memory: number;
  gpu_memory_used: number;
};

/** A program this machine can open a stack's folder with (`GET /hub/openers`, ADR-0046). */
export type Opener = {
  id: string;
  label: string;
  kind: 'files' | 'terminal' | 'editor' | 'git' | 'agent';
  /** An agent started with a prompt the hub writes: shown for the user to send, or sent at once. */
  prompt?: 'prefill' | 'send';
};

/** The prompts the hub writes for a coding agent (`GET /hub/prompt`, ADR-0046 amendment 2026-10-22). */
export type PromptKind = 'setup' | 'fix-file' | 'upgrade' | 'start-failed' | 'lane-file' | 'lane-image' | 'mcp';
/** What a prompt is about: a registered stack, a folder before it is one, or a worktree of a stack (`lane-file`, `lane-image`). */
export type PromptTarget = { stack: string } | { path: string } | { stack: string; path: string };

/** A kind of desktop notification and whether it is on (ADR-0045). */
export type NotifyKind = { kind: string; label: string; on: boolean; default: boolean };

/** `GET /hub/notify`: what notifies, and whether the desktop shows it. */
export type NotifySettings = {
  available: boolean;
  /** Why nothing shows (no desktop session, switched off in the system's settings). */
  unavailable: string | null;
  /** What does not work as it should while notifications show (devstack's name not registered with Windows, a click that could not open the dashboard); older hubs leave it out. */
  trouble?: string | null;
  kinds: NotifyKind[];
  /** Stack ids, and `<stack id>/<lane>`. */
  muted: string[];
};

/**
 * An OAuth app's client secret: the hub answers `true` (one is set), never
 * the value; sent, a string sets it, `''` takes it away, and leaving it out
 * keeps the one set.
 */
export type OauthClientSecret = true | string;

/** How an MCP upstream logs in (ADR-0069). */
export type McpUpstreamAuth = { kind: 'none' } | { kind: 'token'; env?: string } | { kind: 'oauth'; client_id?: string; client_secret?: OauthClientSecret; scopes?: string[] };

/** An MCP upstream as the hub lists it: never a secret. */
export type McpUpstream = {
  name: string;
  /** Its endpoint (Streamable HTTP); absent for one that is a command. */
  url?: string;
  /** The command the hub starts for it (stdio), program and arguments. */
  command?: string[];
  /** The variables that command gets besides a base; no secret. */
  env?: Record<string, string>;
  /** For a command with a token the hub keeps: the variable it is given in. */
  token_var?: string;
  /** Its tools are `<prefix>__<tool>`. */
  prefix: string;
  /** The tools offered; absent or empty: all. */
  allow?: string[];
  auth: McpUpstreamAuth;
  logged_in: boolean;
  /** It is one a pool names (ADR-0069 option B); `name` is then `<pool>:<name>`. */
  pool?: McpUpstreamFromPool;
};

/** What the user made of an upstream a pool names: `offered` (not answered), `accepted` (in use), `declined`, `changed` (the pool changed its URL since), `conflict` (`why` says with what). */
export type McpUpstreamFromPool = {
  pool: string;
  /** Its name in the pool's list. */
  name: string;
  status: 'offered' | 'accepted' | 'declined' | 'changed' | 'conflict';
  why?: string;
  /** The prefix the pool gives it. */
  pool_prefix: string;
  /** Where an agent has a server of its own at this URL (#473). */
  direct?: AgentOwnServer[];
  /** The pool reaches this service only through devstack (#741); an own entry is a duplicate to remove. */
  exclusive?: boolean;
};

/** An MCP server a coding agent has configured itself, outside devstack. */
export type AgentOwnServer = {
  /** The agent's id (`claude-code`, `codex`). */
  agent: string;
  agent_name: string;
  scope: 'user' | 'local' | 'project';
  /** The entry's name in the agent's configuration. */
  name: string;
  url: string;
  /** The folder of a local or project entry. */
  folder?: string;
  file: string;
  /** What takes it out again. */
  remove: string;
};

/** An MCP upstream a pool names for its members (`GET /hub/pool/upstreams`): a URL, never a secret. */
export type PoolUpstream = {
  name: string;
  url: string;
  prefix?: string;
  allow?: string[];
  auth: { kind: 'none' } | { kind: 'token' } | { kind: 'oauth'; client_id?: string; client_secret?: OauthClientSecret; scopes?: string[] };
  /** The pool reaches this service only through devstack (#741): agents are told to use no other server or connector for it. Absent: off. */
  exclusive?: boolean;
};

/** Where a deployment is: as a candidate moves, plus `replaced` once a later one is live. */
export type DeployState = 'queued' | 'building' | 'starting' | 'held' | 'live' | 'failed' | 'replaced';

/** Who asked, as the pool names its members. */
export type DeployRequester = { id: string; name: string };

/** A deployment as its deploy target reports it. */
export type Deployment = {
  id: string;
  environment: string;
  commit: string;
  ref: string;
  state: DeployState;
  /** Why it is held or failed. */
  reason?: string;
  requested_by: DeployRequester;
  confirmed_by?: DeployRequester;
  rollback_of?: string;
  /** Unix seconds. */
  created: number;
  updated: number;
};

/** An environment a pool lets this member deploy the stack's repository to. */
export type DeployEnvironment = {
  pool: string;
  target: string;
  repository: string;
  environment: string;
  /** The branch patterns granted there. */
  refs: string[];
  /** The last ones, newest first. */
  deployments: Deployment[];
  error?: string;
};

/** `GET /hub/stacks/{id}/deploy`: what the tree would deploy, and where it may. */
export type DeployOverview = {
  /** HEAD, when the remote has it. */
  head: { commit: string; branch: string; dirty: boolean } | null;
  /** Why HEAD cannot be deployed. */
  head_error: string | null;
  /** The environments the stack file declares. */
  declared: string[];
  environments: DeployEnvironment[];
};

/** A part of a deployment's log. */
export type DeployLog = { text: string; offset: number; done: boolean };

/** A deploy target as an admin sees it (`GET /hub/pool/deploy-targets`): a token only as `true`. */
export type DeployTarget = {
  name: string;
  url: string;
  token?: string | boolean;
  repository: string;
  environments: string[];
  grants?: { who: string[]; environments: string[]; refs: string[] }[];
};

/**
 * A filter on an upstream tool's result (`GET /hub/upstreams/filters`): the
 * hub runs `command` on each field at `paths` before an agent reads the
 * result, and stores the command's `write` back through `write.tool`.
 */
export type UpstreamFilter = {
  /** The upstream's name: the user's own, or `<pool>:<name>`. */
  upstream: string;
  tool: string;
  /** Names joined by `.`, `[*]` for an array's items. */
  paths: string[];
  command: string[];
  /** Arguments are a text, `$write`, or `$args.<name>`. */
  write?: { tool: string; arguments: Record<string, string> };
};

/** What a filter's command answered (`POST /hub/upstreams/filters/test`). */
export type FilterAnswer = { text: string; write?: string };

/** `GET /hub/upstreams`. `file`: no keychain on this machine (Linux without a Secret Service). */
export type McpUpstreams = { store: 'keychain' | 'file'; upstreams: McpUpstream[] };

/**
 * One port a stack holds or uses on this machine (ADR-0082): `GET /v1/ports`
 * of a daemon (`{ports: PortEntry[]}`), and the entries of `GET /hub/ports`.
 */
export type PortEntry = {
  port: number;
  proto: 'tcp' | 'udp';
  /** `main` for the main working tree, else the lane's name. */
  lane: string;
  /**
   * `fixed`: a service's port (the main slot's in `main`, moved by the offset
   * in a lane); `instance`: a running instance's port behind the proxy or a
   * front; `published`: a container's host port; `held`: a `main_ports`
   * container's fixed port devstack holds (ADR-0048); `node`: a port of a lane
   * on a node, forwarded here; `declared`: named by the stack file of a stack
   * whose daemon does not run.
   */
  kind: 'fixed' | 'instance' | 'published' | 'held' | 'node' | 'declared';
  /** A service, or a container as `<group>.<service>`; absent: not known. */
  holder?: string;
  /** Who listens on it: devstack's HTTP proxy, a devstack forward, the process itself, Docker. */
  via: 'proxy' | 'forward' | 'direct' | 'docker';
  /** Where it leads: the instance's port, the lane's port, the container's port, the port on the node. */
  target?: number;
  /** The lane `target` belongs to when it is not this entry's (the lane serving the main slot). */
  target_lane?: string;
  /** The node of a lane on a node. */
  node?: string;
  /** Something listens on it now, as devstack knows it. */
  listening: boolean;
};

/** One stack in `GET /hub/ports`: its daemon's entries, or its stack file's (`declared`) while it does not run. */
/** One stack's ports; `containers`: its daemon does not run, but containers of it do and hold ports (ADR-0096). */
export type StackPorts = { id: string; name: string; running: boolean; containers?: boolean; ports: PortEntry[] };

/** A port and protocol more than one stack uses: each stack's use of it. */
export type PortOverlap = {
  port: number;
  proto: 'tcp' | 'udp';
  stacks: { id: string; name: string; lane: string; holder?: string; kind: PortEntry['kind'] }[];
};

/** `GET /hub/ports`: the ports of every registered stack on this machine, and their overlaps. */
export type HubPorts = { stacks: StackPorts[]; overlaps: PortOverlap[] };

/** What a pool offers this machine of public links (ADR-0092). */
export type PublicLinksOffer = { domain: string | null; mode: 'off' | 'access' | 'open'; allowed: boolean; why?: string; suffix?: string };
/** `GET /hub/public-links/pools`: per pool, its offer or why it was not reached. */
export type PublicLinksPoolOffer = { pool: string; offer?: PublicLinksOffer; error?: string };
/** `GET /hub/public-links`: the named tunnel this machine uses (ADR-0091, ADR-0092), never its credentials. */
export type PublicLinksState = {
  configured: boolean;
  domain: string | null;
  tunnel_id: string | null;
  /** The pool whose tunnel it is; null: the user's own. */
  pool: string | null;
  suffix: string | null;
  connector: { state: 'off' | 'starting' | 'running' | 'failed'; error?: string; since: number };
  hosts: string[];
  refused: Record<string, string>;
};
/** `GET /hub/pool/public-links`: what an admin sees (ADR-0092). */
export type PoolPublicLinksAdmin = {
  settings: { domain?: string | null; mode: 'off' | 'access' | 'open'; tag?: string | null; zone_id?: string; account_id?: string };
  /** The coordinator has a Cloudflare token (never what it is). */
  token: boolean;
  /** In the mode `access`: whether an Access application covers the domain. */
  access?: { Ok: boolean; Err?: undefined } | { Ok?: undefined; Err: string };
  links: { host: string; member: string; name: string; since: number }[];
  blocked: string[];
};
