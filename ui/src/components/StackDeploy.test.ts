// A stack's deploys (#701): the environments a pool grants with their last
// deployment; Deploy only where the HEAD's branch is granted and the stack
// file declares the environment; Confirm only for a held one, and only after
// the person at the page said yes; environments declared but not granted
// are named.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createApp, h, nextTick } from 'vue';
import { createPinia, setActivePinia } from 'pinia';
import { FakeTransport, ok } from '@/test/fake';
import type { DeployOverview, Deployment } from '@/api/types';

const t = vi.hoisted(() => ({ current: null as FakeTransport | null }));

vi.mock('@/api', async (importOriginal) => {
  const real = await importOriginal<typeof import('@/api')>();
  return {
    ...real,
    api: () => {
      if (!t.current) throw new Error('no fake transport');
      return t.current;
    },
  };
});

const { useUi } = await import('@/stores/ui');
const StackDeploy = (await import('./StackDeploy.vue')).default;

let fake: FakeTransport;

beforeEach(() => {
  fake = new FakeTransport();
  t.current = fake;
});

async function settle() {
  for (let i = 0; i < 5; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await nextTick();
  }
}

const by = { id: 'm1', name: 'dev-pc' };
const HEAD = 'f3a9c2e1b7d04a5e9c8b6a2f1e0d9c8b7a6f5e4d';
const held: Deployment = { id: 'd3', environment: 'production', commit: HEAD, ref: 'main', state: 'held', reason: 'waits', requested_by: by, created: 1, updated: 1 };
const live: Deployment = { id: 'd2', environment: 'staging', commit: HEAD, ref: 'main', state: 'live', requested_by: by, created: 1, updated: 1 };

function overview(branch: string): DeployOverview {
  return {
    head: { commit: HEAD, branch, dirty: false },
    head_error: null,
    declared: ['staging', 'production', 'qa'],
    environments: [
      { pool: 'default', target: 'shop', repository: 'acme/shop', environment: 'staging', refs: ['*'], deployments: [live] },
      { pool: 'default', target: 'shop', repository: 'acme/shop', environment: 'production', refs: ['main'], deployments: [held] },
    ],
  };
}

async function mount(branch = 'main') {
  fake.on('/hub/stacks/ab12/deploy', (method) => (method === 'GET' ? ok(overview(branch)) : ok({ ...live, id: 'd9' })));
  fake.on('/hub/pool/deploy/shop/deployments/d3/confirm', ok({ ...held, state: 'live' }));
  const el = document.createElement('div');
  document.body.appendChild(el);
  const app = createApp(() => h(StackDeploy, { stack: 'ab12', lanes: [] }));
  const pinia = createPinia();
  setActivePinia(pinia);
  app.use(pinia);
  app.mount(el);
  await settle();
  return { el, app, ui: useUi() };
}

const row = (el: HTMLElement, env: string) => el.querySelector<HTMLElement>(`[data-testid="stack-deploy-env"][data-env="${env}"]`)!;

describe('StackDeploy', () => {
  it('shows each granted environment with its last deployment, and the declared ones nobody grants', async () => {
    const { el, app } = await mount();
    expect(row(el, 'staging').querySelector('[data-testid="stack-deploy-state"]')?.textContent).toBe('live');
    expect(row(el, 'production').querySelector('[data-testid="stack-deploy-state"]')?.textContent).toBe('held');
    expect(el.querySelector('[data-testid="stack-deploy-ungranted"]')?.textContent).toContain('qa');
    app.unmount();
  });

  it('offers a deploy only where the branch is granted', async () => {
    const { el, app } = await mount('feature/x');
    expect(row(el, 'staging').querySelector<HTMLButtonElement>('[data-testid="stack-deploy-go"]')!.disabled).toBe(false);
    const prod = row(el, 'production').querySelector<HTMLButtonElement>('[data-testid="stack-deploy-go"]')!;
    expect(prod.disabled).toBe(true);
    expect(prod.title).toContain('does not grant deploying feature/x');
    app.unmount();
  });

  it('confirms a held deployment only after the person said yes', async () => {
    const { el, app, ui } = await mount();
    expect(row(el, 'staging').querySelector('[data-testid="stack-deploy-confirm"]')).toBeNull();
    row(el, 'production').querySelector<HTMLButtonElement>('[data-testid="stack-deploy-confirm"]')!.click();
    await vi.waitFor(() => expect(ui.confirmRequest).not.toBeNull());
    const path = '/hub/pool/deploy/shop/deployments/d3/confirm';
    expect(fake.requests.filter((r) => r.path === path)).toHaveLength(0);
    ui.confirmRequest!.resolve(true);
    await settle();
    expect(fake.requests.filter((r) => r.path === path && r.method === 'POST')).toHaveLength(1);
    app.unmount();
  });

  it('deploys the HEAD shown through the pool and target of the environment', async () => {
    const { el, app, ui } = await mount();
    row(el, 'staging').querySelector<HTMLButtonElement>('[data-testid="stack-deploy-go"]')!.click();
    await vi.waitFor(() => expect(ui.confirmRequest).not.toBeNull());
    expect(ui.confirmRequest!.text).toContain('goes to staging through shop');
    ui.confirmRequest!.resolve(true);
    await settle();
    const sent = fake.requests.filter((r) => r.path === '/hub/stacks/ab12/deploy' && r.method === 'POST');
    expect(sent).toHaveLength(1);
    // The commit confirmed goes with it: the hub refuses another HEAD.
    expect(sent[0].body).toMatchObject({ environment: 'staging', pool: 'default', target: 'shop', commit: HEAD });
    app.unmount();
  });

  it('says why nothing can be deployed when HEAD is not pushed', async () => {
    fake.on('/hub/stacks/ab12/deploy', ok({ ...overview('main'), head: null, head_error: '`main` has 1 commit the remote does not: push first' }));
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(() => h(StackDeploy, { stack: 'ab12', lanes: [] }));
    const pinia = createPinia();
    setActivePinia(pinia);
    app.use(pinia);
    app.mount(el);
    await settle();
    expect(el.querySelector('[data-testid="stack-deploy-head"]')?.textContent).toContain('push first');
    expect(row(el, 'staging').querySelector<HTMLButtonElement>('[data-testid="stack-deploy-go"]')!.disabled).toBe(true);
    app.unmount();
  });
});
