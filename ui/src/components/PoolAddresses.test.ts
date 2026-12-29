// The coordinator's addresses: shown with the one in use, changed while the
// coordinator does not answer, and kept in the form when the hub refuses.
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
const PoolAddresses = (await import('./PoolAddresses.vue')).default;

const OFFICE = 'https://10.0.0.5:4260';
const VPN = 'https://100.64.0.5:4260';
let fake: FakeTransport;

beforeEach(() => {
  fake = new FakeTransport();
  t.current = fake;
});

async function settle() {
  for (let i = 0; i < 8; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await nextTick();
  }
}

async function mounted(entry: object, put: (body: unknown) => ReturnType<typeof ok>) {
  fake.on('/hub/pools', () => ok([{ name: 'default', joined: true, state: 'approved', coordinator: OFFICE, ...entry }]));
  // The coordinator does not answer: all of this is known without it.
  fake.on('/hub/pool', { status: 502, ok: false, body: { error: 'the coordinator does not answer' } });
  fake.on('/hub/pool/addresses', (_m, _p, body) => put(body));
  const el = document.createElement('div');
  document.body.appendChild(el);
  const app = createApp(() => h(PoolAddresses));
  const pinia = createPinia();
  setActivePinia(pinia);
  app.use(pinia);
  await usePool().load();
  app.mount(el);
  await settle();
  return { el, app };
}

const click = async (el: HTMLElement, id: string) => {
  el.querySelector<HTMLButtonElement>(`[data-testid="${id}"]`)!.click();
  await settle();
};
const type = (i: HTMLInputElement, v: string) => {
  i.value = v;
  i.dispatchEvent(new Event('input'));
};
const inputs = (el: HTMLElement) => [...el.querySelectorAll<HTMLInputElement>('[data-testid="pool-address-input"]')];
const submit = async (el: HTMLElement) => {
  el.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }));
  await settle();
};
const sent = () => fake.requests.filter((r) => r.method === 'PUT').map((r) => r.body);

describe('PoolAddresses', () => {
  it('marks the address in use', async () => {
    const { el, app } = await mounted({ addresses: [OFFICE, VPN], in_use: VPN }, () => ok({}));
    const rows = [...el.querySelectorAll('[data-testid="pool-address"]')];
    expect(rows.map((r) => r.textContent!.includes('in use'))).toEqual([false, true]);
    app.unmount();
  });

  it('adds a second address and orders them while the coordinator is silent', async () => {
    const { el, app } = await mounted({ addresses: [OFFICE] }, () => ok({ addresses: [{ address: VPN }, { address: OFFICE, problem: 'no answer' }] }));
    await click(el, 'pool-addresses-edit');
    await click(el, 'pool-address-add');
    type(inputs(el)[1], ` ${VPN} `);
    await settle();
    await click(el, 'pool-address-up');
    await submit(el);
    expect(sent()).toEqual([{ addresses: [VPN, OFFICE] }]);
    expect(el.querySelector('form')).toBeNull();
    app.unmount();
  });

  it('keeps what was typed when the hub refuses it', async () => {
    const { el, app } = await mounted({ addresses: [OFFICE] }, () => ({ status: 400, ok: false, body: { error: 'not this coordinator' } }));
    await click(el, 'pool-addresses-edit');
    type(inputs(el)[0], VPN);
    await submit(el);
    expect(inputs(el).map((i) => i.value)).toEqual([VPN]);
    app.unmount();
  });
});
