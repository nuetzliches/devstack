// Deploys in the mock hub (#701): one deploy target for the shop's repository
// with `staging` (any branch) and `production` (main only, held for a
// person), as the hub answers. Deploying, confirming and rolling back change
// the state here; nothing is deployed anywhere.
import type { DeployOverview, DeployTarget, Deployment } from '../types';

const now = () => Math.floor(Date.now() / 1000);
const HEAD = 'f3a9c2e1b7d04a5e9c8b6a2f1e0d9c8b7a6f5e4d';
const me = { id: 'm-dev', name: 'dev-pc' };

let next = 4;
const deployments: Deployment[] = [
  { id: 'd1', environment: 'staging', commit: '0a1b2c3d4e5f60718293a4b5c6d7e8f901234567', ref: 'main', state: 'replaced', requested_by: me, created: now() - 7200, updated: now() - 3600 },
  { id: 'd2', environment: 'staging', commit: HEAD, ref: 'main', state: 'live', requested_by: me, created: now() - 3600, updated: now() - 3500 },
  {
    id: 'd3',
    environment: 'production',
    commit: HEAD,
    ref: 'main',
    state: 'held',
    reason: 'this environment waits for a confirmation',
    requested_by: me,
    created: now() - 600,
    updated: now() - 600,
  },
];
const logs: Record<string, string> = {
  d1: 'pulling the image for 0a1b2c3d4e5f\nstarting beside the live one\nhealthy, switched\n',
  d2: `pulling the image for ${HEAD.slice(0, 12)}\nstarting beside the live one\nhealthy, switched\n`,
  d3: `pulling the image for ${HEAD.slice(0, 12)}\nwaiting for a confirmation\n`,
};

export const mockDeployTargets: DeployTarget[] = [
  {
    name: 'shop',
    url: 'https://deploy.example.com/v1',
    token: true,
    repository: 'acme/shop',
    environments: ['staging', 'production'],
    grants: [
      { who: ['*'], environments: ['staging'], refs: ['*'] },
      { who: ['team:ops', 'm-dev'], environments: ['production'], refs: ['main'] },
    ],
  },
];

function live(env: string): Deployment | undefined {
  return deployments.find((d) => d.environment === env && d.state === 'live');
}

function goLive(d: Deployment) {
  const before = live(d.environment);
  if (before) {
    before.state = 'replaced';
    before.updated = now();
  }
  d.state = 'live';
  delete d.reason;
  d.updated = now();
  logs[d.id] = (logs[d.id] ?? '') + 'healthy, switched\n';
}

/** `GET /hub/stacks/{id}/deploy` for the shop; other stacks declare no environments. */
export function deployOverview(isShop: boolean): DeployOverview {
  if (!isShop) return { head: null, head_error: null, declared: [], environments: [] };
  const envs = ['staging', 'production'];
  const refs: Record<string, string[]> = { staging: ['*'], production: ['main'] };
  return {
    head: { commit: HEAD, branch: 'main', dirty: false },
    head_error: null,
    declared: [...envs, 'qa'],
    environments: envs.map((e) => ({
      pool: 'default',
      target: 'shop',
      repository: 'acme/shop',
      environment: e,
      refs: refs[e],
      deployments: deployments
        .filter((d) => d.environment === e)
        .slice()
        .reverse(),
    })),
  };
}

/** `POST /hub/stacks/{id}/deploy`: refused, as by the hub, when HEAD is not the commit confirmed. */
export function deployCreate(environment: string, commit?: string): { status: number; body: unknown } {
  if (!['staging', 'production'].includes(environment)) return { status: 404, body: { error: `pool \`default\` grants you no deploy target for \`${environment}\`` } };
  if (commit !== HEAD) return { status: 409, body: { error: `HEAD is ${HEAD.slice(0, 12)} now, not ${String(commit).slice(0, 12)}: look again before you deploy` } };
  const d: Deployment = {
    id: `d${next++}`,
    environment,
    commit: HEAD,
    ref: 'main',
    state: environment === 'production' ? 'held' : 'building',
    ...(environment === 'production' ? { reason: 'this environment waits for a confirmation' } : {}),
    requested_by: me,
    created: now(),
    updated: now(),
  };
  deployments.push(d);
  logs[d.id] = `pulling the image for ${HEAD.slice(0, 12)}\n`;
  if (d.state === 'building') setTimeout(() => goLive(d), 2500);
  return { status: 200, body: d };
}

/** The pool routes of deploys, or `null` for another path. */
export function deployRoute(p: string, method: string, body: Record<string, unknown> | undefined, query: URLSearchParams): { status: number; body: unknown } | null {
  const log = /^\/hub\/pool\/deploy\/([^/]+)\/deployments\/([^/]+)\/log$/.exec(p);
  if (log && method === 'GET') {
    const text = logs[decodeURIComponent(log[2])];
    if (text === undefined) return { status: 404, body: { error: 'no such deployment' } };
    const offset = Number(query.get('offset') ?? 0);
    const d = deployments.find((x) => x.id === decodeURIComponent(log[2]));
    return { status: 200, body: { text: text.slice(offset), offset: text.length, done: !!d && ['live', 'failed', 'replaced'].includes(d.state) } };
  }
  const confirm = /^\/hub\/pool\/deploy\/([^/]+)\/deployments\/([^/]+)\/confirm$/.exec(p);
  if (confirm && method === 'POST') {
    const d = deployments.find((x) => x.id === decodeURIComponent(confirm[2]));
    if (!d) return { status: 404, body: { error: 'no such deployment' } };
    if (d.state !== 'held') return { status: 409, body: { error: `\`${d.id}\` waits for no confirmation` } };
    d.confirmed_by = me;
    goLive(d);
    return { status: 200, body: d };
  }
  const rollback = /^\/hub\/pool\/deploy\/([^/]+)\/rollback$/.exec(p);
  if (rollback && method === 'POST') {
    const env = String(body?.environment ?? '');
    const back = deployments
      .slice()
      .reverse()
      .find((d) => d.environment === env && d.state === 'replaced');
    if (!back) return { status: 409, body: { error: `the deploy target \`shop\`: nothing to roll \`${env}\` back to` } };
    const d: Deployment = { id: `d${next++}`, environment: env, commit: back.commit, ref: back.ref, state: 'starting', requested_by: me, rollback_of: back.id, created: now(), updated: now() };
    deployments.push(d);
    logs[d.id] = `rolling back to ${back.id}\n`;
    goLive(d);
    return { status: 200, body: d };
  }
  if (p === '/hub/pool/deploy-targets' && method === 'GET') return { status: 200, body: mockDeployTargets };
  if (p === '/hub/pool/deploy-targets' && method === 'POST') {
    const t = body as unknown as DeployTarget;
    if (!/^https:\/\//.test(t.url)) return { status: 400, body: { error: `\`${t.url}\`: a deploy target is reached over https` } };
    const at = mockDeployTargets.findIndex((o) => o.name === t.name);
    const kept = at >= 0 && mockDeployTargets[at].token === true;
    const saved: DeployTarget = { ...t, token: t.token === '' ? undefined : t.token || kept ? true : undefined };
    if (at >= 0) mockDeployTargets[at] = saved;
    else mockDeployTargets.push(saved);
    return { status: 200, body: mockDeployTargets };
  }
  const one = /^\/hub\/pool\/deploy-targets\/([^/]+)$/.exec(p);
  if (one && method === 'DELETE') {
    const at = mockDeployTargets.findIndex((o) => o.name === decodeURIComponent(one[1]));
    if (at < 0) return { status: 404, body: { error: 'the pool has no such deploy target' } };
    mockDeployTargets.splice(at, 1);
    return { status: 204, body: null };
  }
  return null;
}
