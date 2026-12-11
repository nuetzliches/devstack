// The pool's deploy targets for admins (#701): editing keeps the name, since
// a new name would be a second target without the token (code review before
// 0.59.0, finding 6).
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createApp, h, nextTick } from 'vue';
import { createPinia, setActivePinia } from 'pinia';
import { FakeTransport, ok } from '@/test/fake';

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

const { usePool } = await import('@/stores/pool');
const PoolDeployTargets = (await import('./PoolDeployTargets.vue')).default;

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

describe('PoolDeployTargets', () => {
  it('keeps the name when a target is edited, and sends no token it does not have', async () => {
    fake.on('/hub/pool/deploy-targets', (method) =>
      ok(
        method === 'GET'
          ? [{ name: 'shop', url: 'https://deploy.example.com', token: true, repository: 'acme/shop', environments: ['staging'], grants: [] }]
          : [],
      ),
    );
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(() => h(PoolDeployTargets));
    const pinia = createPinia();
    setActivePinia(pinia);
    app.use(pinia);
    const pool = usePool();
    Object.defineProperty(pool, 'isAdmin', { get: () => true });
    app.mount(el);
    await settle();
    el.querySelector<HTMLButtonElement>('[data-target="shop"] .btn')!.click();
    await settle();
    // The form's first field is the name.
    const name = el.querySelector<HTMLInputElement>('[data-testid="pool-deploy-target-form"] input')!;
    expect(name.readOnly).toBe(true);
    el.querySelector<HTMLButtonElement>('[data-testid="pool-deploy-target-form"] button[type="submit"]')!.click();
    await settle();
    const sent = fake.requests.filter((r) => r.method === 'POST');
    expect(sent).toHaveLength(1);
    expect(sent[0].body).toMatchObject({ name: 'shop' });
    expect(sent[0].body).not.toHaveProperty('token');
    app.unmount();
  });

  it('lets a new target be named', async () => {
    fake.on('/hub/pool/deploy-targets', ok([]));
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(() => h(PoolDeployTargets));
    const pinia = createPinia();
    setActivePinia(pinia);
    app.use(pinia);
    Object.defineProperty(usePool(), 'isAdmin', { get: () => true });
    app.mount(el);
    await settle();
    el.querySelector<HTMLButtonElement>('[data-testid="pool-deploy-target-add"]')!.click();
    await settle();
    expect(el.querySelector<HTMLInputElement>('[data-testid="pool-deploy-target-form"] input')!.readOnly).toBe(false);
    app.unmount();
  });
});
