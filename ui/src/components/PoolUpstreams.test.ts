// The pool's MCP upstreams for admins: the switch that makes one exclusive
// (#741) is shown, kept on a change, and taken away as the admin sets it.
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
const PoolUpstreams = (await import('./PoolUpstreams.vue')).default;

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

async function mounted() {
  fake.on('/hub/pool/upstreams', (method) =>
    ok(
      method === 'GET'
        ? [
            { name: 'docs', url: 'https://docs.example.com/mcp', auth: { kind: 'oauth' } },
            { name: 'crm', url: 'https://crm.example.com/mcp', auth: { kind: 'oauth' }, exclusive: true },
          ]
        : [],
    ),
  );
  const el = document.createElement('div');
  document.body.appendChild(el);
  const app = createApp(() => h(PoolUpstreams));
  app.component('RouterLink', { render: () => h('a') });
  const pinia = createPinia();
  setActivePinia(pinia);
  app.use(pinia);
  Object.defineProperty(usePool(), 'isAdmin', { get: () => true });
  app.mount(el);
  await settle();
  return { el, app };
}

describe('PoolUpstreams', () => {
  it('marks an exclusive upstream, keeps it on a change and takes it away when unticked', async () => {
    const { el, app } = await mounted();
    expect(el.querySelector('[data-name="crm"] [data-testid="pool-upstream-only"]')).not.toBeNull();
    expect(el.querySelector('[data-name="docs"] [data-testid="pool-upstream-only"]')).toBeNull();

    el.querySelector<HTMLButtonElement>('[data-name="crm"] .actions .btn')!.click();
    await settle();
    const box = el.querySelector<HTMLInputElement>('[data-testid="pool-upstream-exclusive"] input')!;
    expect(box.checked).toBe(true);
    el.querySelector<HTMLButtonElement>('[data-testid="pool-upstream-form"] button[type="submit"]')!.click();
    await settle();
    let sent = fake.requests.filter((r) => r.method === 'POST');
    expect(sent).toHaveLength(1);
    expect(sent[0].body).toMatchObject({ name: 'crm', exclusive: true });

    el.querySelector<HTMLButtonElement>('[data-name="crm"] .actions .btn')!.click();
    await settle();
    const again = el.querySelector<HTMLInputElement>('[data-testid="pool-upstream-exclusive"] input')!;
    again.checked = false;
    again.dispatchEvent(new Event('change'));
    await settle();
    el.querySelector<HTMLButtonElement>('[data-testid="pool-upstream-form"] button[type="submit"]')!.click();
    await settle();
    sent = fake.requests.filter((r) => r.method === 'POST');
    expect(sent).toHaveLength(2);
    expect(sent[1].body).not.toHaveProperty('exclusive');
    app.unmount();
  });

  it('starts a new upstream with the switch off', async () => {
    const { el, app } = await mounted();
    el.querySelector<HTMLButtonElement>('[data-testid="pool-upstream-add"]')!.click();
    await settle();
    expect(el.querySelector<HTMLInputElement>('[data-testid="pool-upstream-exclusive"] input')!.checked).toBe(false);
    app.unmount();
  });
});
