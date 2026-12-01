import type { Candidate, CandidateState, Rebuild, ContainerView, KnownCandidateState, KnownServiceKind, ServiceView, Status } from '@/api/types';
import type { IconName } from '@/components/icons/icons';
import type { MenuItem } from '@/lib/laneActions';

export type Tone = 'ok' | 'warn' | 'danger' | 'info' | 'accent' | 'neutral';

export type StatusLook = { label: string; tone: Tone; busy: boolean; detail: string | null };

export function statusLook(s: Status): StatusLook {
  switch (s.state) {
    case 'healthy':
      return { label: 'Healthy', tone: 'ok', busy: false, detail: null };
    case 'running':
      return { label: 'Running', tone: 'ok', busy: false, detail: null };
    case 'starting':
      return { label: 'Starting', tone: 'accent', busy: true, detail: null };
    case 'building':
      return { label: 'Building', tone: 'accent', busy: true, detail: null };
    case 'stopped':
      return { label: 'Stopped', tone: 'neutral', busy: false, detail: null };
    case 'unhealthy':
      return { label: 'Unhealthy', tone: 'warn', busy: false, detail: s.reason };
    case 'failed':
      return { label: 'Failed', tone: 'danger', busy: false, detail: s.reason };
    case 'completed':
      return { label: s.exit_code === 0 ? 'Completed' : `Completed (${s.exit_code})`, tone: s.exit_code === 0 ? 'neutral' : 'danger', busy: false, detail: null };
    case 'exited':
      return { label: `Exited (${s.exit_code})`, tone: s.exit_code === 0 ? 'neutral' : 'danger', busy: false, detail: null };
  }
  // A state from a newer daemon: shown by its name, never a crash.
  const state = String((s as { state?: unknown }).state ?? 'unknown');
  return { label: cap(state), tone: 'neutral', busy: false, detail: null };
}

/** Whether the service's rebuild is its first build, failed while it starts (#635). */
export function firstBuildFailed(s: Pick<ServiceView, 'status' | 'rebuild'>): boolean {
  return s.status.state === 'starting' && s.rebuild?.state === 'failed';
}

/**
 * A service's status as its row shows it: the status, and what it says more
 * (#635): a dev server whose first build failed while it starts, a service
 * that waits for one it comes after.
 */
export function serviceLook(s: Pick<ServiceView, 'status' | 'rebuild' | 'waiting_for'>): StatusLook {
  const look = statusLook(s.status);
  if (firstBuildFailed(s)) {
    const e = s.rebuild?.errors?.[0];
    return { ...look, tone: 'danger', detail: e ? `first build failed: ${e}` : 'first build failed' };
  }
  if (s.status.state === 'stopped' && s.waiting_for) {
    return { label: 'Waiting', tone: 'neutral', busy: true, detail: `waiting for ${s.waiting_for.service}: ${s.waiting_for.reason}` };
  }
  return look;
}

export type Bucket = 'healthy' | 'starting' | 'job' | 'failed' | 'idle';

/**
 * Healthy/starting/failed buckets for the summary. Takes the service, not its
 * status alone: a job is `running` while it runs, and counts as ready only
 * once it completed (#591, as the daemon's #573 and the hub's #575 count).
 * Until then it is in a bucket of its own, not "starting": a training of
 * hours is not a service stuck in its start (#611).
 */
export function statusBucket(svc: Pick<ServiceView, 'status' | 'kind'>): Bucket {
  const s = svc.status;
  switch (s.state) {
    case 'healthy':
      return 'healthy';
    case 'running':
      return svc.kind === 'job' ? 'job' : 'healthy';
    case 'starting':
    case 'building':
      return 'starting';
    case 'failed':
    case 'unhealthy':
      return 'failed';
    case 'exited':
      return s.exit_code === 0 ? 'idle' : 'failed';
    default:
      return 'idle';
  }
}

export type CandidateLook = { label: string; tone: Tone; busy: boolean; icon: IconName; explain: string };

const candidateLooks: Record<KnownCandidateState, CandidateLook> = {
  changed: { label: 'Changed', tone: 'info', busy: true, icon: 'zap', explain: 'A change was detected; the build starts after the debounce.' },
  building: { label: 'Building', tone: 'accent', busy: true, icon: 'wrench', explain: 'The new build is compiling. The running instance keeps serving.' },
  superseded: { label: 'Superseded', tone: 'neutral', busy: true, icon: 'history', explain: 'A newer change arrived; this build was cancelled and a new one follows.' },
  starting: { label: 'Starting', tone: 'accent', busy: true, icon: 'play', explain: 'The build succeeded; the candidate starts on a free port and is health-checked.' },
  switching: { label: 'Switching', tone: 'accent', busy: true, icon: 'restart', explain: 'The candidate is healthy; traffic is moving over to it.' },
  held: { label: 'Held', tone: 'warn', busy: false, icon: 'hourglass', explain: 'Built and health-checked, but it waits for an explicit promote.' },
  failed: { label: 'Failed', tone: 'danger', busy: false, icon: 'xCircle', explain: 'The build or health check failed. The running instance stays.' },
};

function knownCandidate(s: CandidateState): s is KnownCandidateState {
  return Object.hasOwn(candidateLooks, s);
}

/** A state from a newer daemon: shown by its name, never a crash. */
function unknownCandidateLook(s: string): CandidateLook {
  return { label: cap(s || 'unknown'), tone: 'neutral', busy: false, icon: 'history', explain: `The daemon reports "${s}", which this dashboard does not know yet.` };
}

export function candidateLook(c: Candidate): CandidateLook {
  return knownCandidate(c.state) ? candidateLooks[c.state] : unknownCandidateLook(c.state);
}

/** One line: "Not yet active: building" etc. */
export function candidateSummary(c: Candidate): string {
  switch (c.state) {
    case 'changed':
      return 'change detected';
    case 'building':
      return 'building';
    case 'superseded':
      return 'superseded by a newer change';
    case 'starting':
      return 'starting candidate';
    case 'switching':
      return 'switching over';
    case 'held':
      return 'held, waiting for promote';
    case 'failed':
      return 'build failed';
    default:
      return c.state || 'unknown';
  }
}

export function containerLook(c: ContainerView): StatusLook {
  const state = c.state.toLowerCase();
  const health = c.health.toLowerCase();
  if (state === 'running') {
    if (health === 'unhealthy') return { label: 'Unhealthy', tone: 'warn', busy: false, detail: null };
    if (health === 'starting') return { label: 'Starting', tone: 'accent', busy: true, detail: null };
    if (health === 'healthy') return { label: 'Healthy', tone: 'ok', busy: false, detail: null };
    return { label: 'Running', tone: 'ok', busy: false, detail: null };
  }
  if (state === 'restarting' || state === 'created') return { label: cap(state), tone: 'accent', busy: true, detail: null };
  // 0, 130, 137, 143: stopped (by devstack, Docker or a signal), not failed.
  if (state === 'exited' && [0, 130, 137, 143].includes(c.exit_code ?? -1)) return { label: 'Stopped', tone: 'neutral', busy: false, detail: null };
  if (state === 'exited' || state === 'dead') return { label: cap(state), tone: 'danger', busy: false, detail: c.exit_code ? `exit code ${c.exit_code}` : null };
  if (state === 'paused') return { label: 'Paused', tone: 'warn', busy: false, detail: null };
  return { label: cap(state || 'unknown'), tone: 'neutral', busy: false, detail: null };
}

/** Why the daemon refuses `start` and `restart` of a container, or null when it does not. */
export function containerRefuses(c: ContainerView | null): string | null {
  // Older daemons omit `managed`: every container they show is the group's.
  if (!c || c.managed !== false) return null;
  return `${c.name} belongs to the Compose project, but the group does not start it (not in its \`services\` in the stack file): devstack can stop it, not start or restart it.`;
}

/** The restart menu of a container built from a `build` section: its Rebuild, without the build cache. */
export function containerRestartItems(service: string): MenuItem[] {
  return [{ key: 'rebuild', label: 'Rebuild', icon: 'wrench', hint: 'built again', title: `Build the image of ${service} again without the build cache, and restart it` }];
}

export function containerBucket(c: ContainerView): 'healthy' | 'starting' | 'failed' | 'idle' {
  const t = containerLook(c).tone;
  return t === 'ok' ? 'healthy' : t === 'accent' ? 'starting' : t === 'danger' || t === 'warn' ? 'failed' : 'idle';
}

function cap(s: string): string {
  return s.charAt(0).toUpperCase() + s.slice(1);
}

const kindLabels: Record<KnownServiceKind, string> = { service: 'service', job: 'job', devserver: 'dev server', tool: 'tool', static: 'static site' };
const kindIcons: Record<KnownServiceKind, IconName> = { service: 'server', job: 'play', devserver: 'globe', tool: 'wrench', static: 'file' };

function knownKind(k: string): k is KnownServiceKind {
  return Object.hasOwn(kindLabels, k);
}

/** A kind from a newer daemon is shown by its name. */
export function kindLabel(s: ServiceView): string {
  return knownKind(s.kind) ? kindLabels[s.kind] : s.kind;
}

export function kindIcon(s: ServiceView): IconName {
  return knownKind(s.kind) ? kindIcons[s.kind] : 'server';
}

/** "compose.<group>.<service>" -> [group, service]. Group names do not contain dots. */
export function parseComposeMember(m: string): [string, string] | null {
  if (!m.startsWith('compose.')) return null;
  const rest = m.slice('compose.'.length);
  const dot = rest.indexOf('.');
  if (dot < 0) return null;
  return [rest.slice(0, dot), rest.slice(dot + 1)];
}

/** How a dev server's rebuild looks (ADR-0042), like a candidate's; `first`: its first build, while it starts (#635). */
export function rebuildLook(r: Rebuild, first = false): CandidateLook {
  switch (r.state) {
    case 'rebuilding':
      return { label: 'Rebuilding', tone: 'accent', busy: true, icon: 'wrench', explain: 'The dev server saw a change and rebuilds. It keeps serving the last build meanwhile.' };
    case 'ok':
      return { label: 'Rebuilt', tone: 'ok', busy: false, icon: 'checkCircle', explain: 'The dev server rebuilt; the browser gets the change by hot reload or a reload.' };
    case 'failed':
      if (first)
        return { label: 'First build failed', tone: 'danger', busy: false, icon: 'xCircle', explain: 'The dev server could not build at its start and does not answer yet. It keeps watching: a save that fixes the error lets it start.' };
      return { label: 'Rebuild failed', tone: 'danger', busy: false, icon: 'xCircle', explain: 'The dev server could not build the change. It still serves its last build, and stays "healthy".' };
    default:
      return { label: cap(r.state || 'unknown'), tone: 'neutral', busy: false, icon: 'history', explain: `The daemon reports "${r.state}", which this dashboard does not know yet.` };
  }
}

/** One line: "rebuilding", "rebuilt in 11.9 s", "rebuild failed"; `first`: "first build failed". */
export function rebuildSummary(r: Rebuild, first = false): string {
  const took = r.ms !== undefined ? ` in ${r.ms >= 1000 ? `${(r.ms / 1000).toFixed(1)} s` : `${r.ms} ms`}` : '';
  switch (r.state) {
    case 'rebuilding':
      return 'rebuilding';
    case 'ok':
      return `rebuilt${took}`;
    case 'failed':
      return `${first ? 'first build' : 'rebuild'} failed${took}`;
    default:
      return r.state || 'unknown';
  }
}
