// The routes of a stack and its lanes (ADR-0081), and the sidebar on them:
// the stack's row opens its page, each tree its lane's views, the highlight
// follows the route; older links land on a lane's view.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createApp, nextTick } from 'vue';
import { createPinia, setActivePinia } from 'pinia';
import type { StackEntry } from '@/api/types';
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

const { router } = await import('@/router');
const { useHub } = await import('@/stores/hub');
const { persist } = await import('@/lib/persist');
const { useUi } = await import('@/stores/ui');
const { useHidden } = await import('@/lib/stackOrder');
const { rereadSections } = await import('@/lib/stackSections');
const Sidebar = (await import('./Sidebar.vue')).default;

const entry: StackEntry = { id: 'ab12', name: 'shop', file: '/src/shop/devstack.toml', repo: '/src/shop', running: true, daemon: { pid: 1, port: 7000, started: 0, version: '0.9.8' }, last_seen: null };
const feat = { name: 'feat', path: '/src/feat', branch: 'feat', number: 1, active: true, port_offset: 100, owns_main: false, running: 1, services: 1 };

let fake: FakeTransport;

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  rereadSections();
  setActivePinia(createPinia());
  fake = new FakeTransport();
  t.current = fake;
  fake.on('/hub/session', ok({ version: '0.9.8' }));
  fake.on('/hub/stacks/ab12/api/v1/lanes', ok([feat]));
});

async function settle() {
  for (let i = 0; i < 5; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await nextTick();
  }
}

describe('routes of a stack and its lanes', () => {
  it('a stack is a page; a lane, main too, has the views', () => {
    expect(router.resolve('/s/ab12').name).toBe('stack');
    expect(router.resolve('/s/ab12/l/main').name).toBe('overview');
    expect(router.resolve('/s/ab12/l/feat/services/api')).toMatchObject({ name: 'service', params: { stack: 'ab12', lane: 'feat', name: 'api' } });
    expect(router.resolve('/s/ab12/l/feat/usage').name).toBe('usage');
  });

  it('an older link lands on the lane it named, or the one shown last', async () => {
    await router.push('/s/ab12/services/api?lane=feat');
    expect(router.currentRoute.value.fullPath).toBe('/s/ab12/l/feat/services/api');
    await router.push('/s/ab12?lane=');
    expect(router.currentRoute.value.fullPath).toBe('/s/ab12/l/main');
    persist.set('lane.ab12', 'feat');
    await router.push('/s/ab12/usage');
    expect(router.currentRoute.value.fullPath).toBe('/s/ab12/l/feat/usage');
    await router.push('/s/ab12');
    expect(router.currentRoute.value.name).toBe('stack');
  });
});

describe('the sidebar', () => {
  async function mounted() {
    const hub = useHub();
    await hub.init();
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [entry] });
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(Sidebar);
    app.use(router);
    app.mount(el);
    await settle();
    return { el, unmount: () => app.unmount() };
  }
  const q = (el: HTMLElement, sel: string) => el.querySelector<HTMLElement>(sel)!;

  it('lists main first, then the lanes, and highlights what the route shows', async () => {
    await router.push('/s/ab12');
    const { el, unmount } = await mounted();
    const rows = [...el.querySelectorAll<HTMLElement>('[data-testid="sidebar-lane-main"], [data-testid="sidebar-lane"]')];
    expect(rows.map((r) => r.querySelector('.label')?.textContent?.trim())).toEqual(['main', 'feat']);
    expect(q(el, '[data-testid="sidebar-stack"]').classList.contains('active')).toBe(true);
    expect(rows.some((r) => r.classList.contains('active'))).toBe(false);

    await router.push('/s/ab12/l/feat/usage');
    await settle();
    expect(q(el, '[data-testid="sidebar-stack"]').classList.contains('active')).toBe(false);
    expect(q(el, '[data-testid="sidebar-lane"][data-lane="feat"]').classList.contains('active')).toBe(true);
    expect(q(el, '[data-testid="sidebar-lane-main"]').classList.contains('active')).toBe(false);
    unmount();
  });

  it('shows main stopped while only what it keeps for a running lane runs', async () => {
    await router.push('/s/ab12/l/main');
    const { el, unmount } = await mounted();
    fake.stream('/hub/events').handlers.onState?.('open');
    const { useStack } = await import('@/stores/stack');
    useStack().select('ab12');
    await settle();
    const svc = (name: string, state: string, more: object = {}) => ({ name, status: { state }, ...more });
    const view = (services: unknown[]) => ({ name: 'shop', repo: '/src/shop', version: '0.9.8', services, infra: [], groups: [], commands: [] });
    const events = fake.stream('/hub/stacks/ab12/api/v1/events');
    events.handlers.onMessage({ type: 'snapshot', stack: view([svc('api', 'stopped'), svc('tray', 'running', { singleton: true })]) } as never);
    events.handlers.onMessage({ type: 'lanes', lanes: [feat] });
    await settle();
    const main = q(el, '[data-testid="sidebar-lane-main"]');
    expect(main.querySelector('.dot')!.classList.contains('off')).toBe(true);
    expect(main.querySelector('[data-testid="sidebar-main-ports"]')).toBeNull();

    // Its own service runs: it is on, and holds the main ports.
    events.handlers.onMessage({ type: 'snapshot', stack: view([svc('api', 'running'), svc('tray', 'running', { singleton: true })]) } as never);
    await settle();
    expect(main.querySelector('.dot')!.classList.contains('on')).toBe(true);
    expect(main.querySelector('[data-testid="sidebar-main-ports"]')).not.toBeNull();

    // A service held back by another's failure is not red of its own: the
    // hub's items are the only rule for red, the shown tree's too.
    events.handlers.onMessage({ type: 'snapshot', stack: view([svc('api', 'running'), svc('web', 'failed', { status: { state: 'failed', reason: 'not started: api failed' } })]) } as never);
    await settle();
    expect(main.querySelector('.dot')!.classList.contains('err')).toBe(false);
    fake.stream('/hub/events').handlers.onMessage({ type: 'attention', items: [{ stack: 'ab12', lane: null, service: 'mailer', text: 'mailer: unhealthy', detail: '', level: 'error' }] });
    await settle();
    expect(main.querySelector('.dot')!.classList.contains('err')).toBe(true);
    unmount();
  });

  // A stack not shown: its daemon ran for a lane, and the sidebar showed
  // `main` green until the stack was opened; a lane's candidate held for
  // promote left its dot green.
  it("takes every tree's dot from the hub, for a stack not shown", async () => {
    await router.push('/pool');
    const { el, unmount } = await mounted();
    const events = fake.stream('/hub/events').handlers;
    events.onState?.('open');
    const dot = (sel: string) => q(el, sel).querySelector('.dot')!.className;
    const tree = (lane: string | null, active: boolean) => ({ lane, ready: 1, total: 2, starting: false, jobs: 0, active });
    const glance = (trees: unknown[]) => ({ type: 'summary', stacks: [{ id: 'ab12', state: 'ok', ready: 0, total: 2, lanes: 1, trees }] });
    events.onMessage(glance([tree(null, false), tree('feat', true)]) as never);
    await settle();
    expect(dot('[data-testid="sidebar-lane-main"]')).toContain('off');
    expect(q(el, '[data-testid="sidebar-lane-main"]').querySelector('[data-testid="sidebar-main-ports"]')).toBeNull();
    expect(dot('[data-testid="sidebar-lane"][data-lane="feat"]')).toContain('on');

    const item = (lane: string | null, level: 'error' | 'warn') => ({ stack: 'ab12', lane, service: 'api', text: 'api: …', detail: '', level });
    events.onMessage({ type: 'attention', items: [item('feat', 'warn')] });
    await settle();
    expect(dot('[data-testid="sidebar-lane"][data-lane="feat"]')).toContain('warn');
    expect(dot('[data-testid="sidebar-lane-main"]')).toContain('off');

    // A failure wins, and stays in its tree.
    events.onMessage({ type: 'attention', items: [item('feat', 'warn'), item('feat', 'error')] });
    await settle();
    expect(dot('[data-testid="sidebar-lane"][data-lane="feat"]')).toContain('err');
    expect(dot('[data-testid="sidebar-lane-main"]')).toContain('off');

    // The main tree runs something of its own again.
    events.onMessage({ type: 'attention', items: [] });
    events.onMessage(glance([tree(null, true), tree('feat', true)]) as never);
    await settle();
    expect(dot('[data-testid="sidebar-lane-main"]')).toContain('on');
    expect(dot('[data-testid="sidebar-lane"][data-lane="feat"]')).toContain('on');
    unmount();
  });

  // Code review before 0.58.0, finding 2: the hub counts native services
  // only, and called a tree without any active; a lane whose containers all
  // stopped showed green.
  it('takes a tree without native services by its containers, not the hub', async () => {
    // The first route wins: a transport of its own, its lane with containers only.
    fake = new FakeTransport();
    t.current = fake;
    fake.on('/hub/session', ok({ version: '0.9.8' }));
    fake.on('/hub/stacks/ab12/api/v1/lanes', ok([{ ...feat, running: 0, services: 0, containers: 1, containers_running: 0 }]));
    await router.push('/pool');
    const { el, unmount } = await mounted();
    const events = fake.stream('/hub/events').handlers;
    events.onState?.('open');
    const tree = (lane: string | null) => ({ lane, ready: 0, total: 0, starting: false, jobs: 0, active: true });
    events.onMessage({ type: 'summary', stacks: [{ id: 'ab12', state: 'ok', ready: 0, total: 0, lanes: 1, trees: [tree(null), tree('feat')] }] } as never);
    await settle();
    expect(q(el, '[data-testid="sidebar-lane"][data-lane="feat"]').querySelector('.dot')!.className).toContain('warn');
    unmount();
  });

  it('opens the stack page from the stack, a lane view from a tree, on the tab shown', async () => {
    await router.push('/s/ab12/l/feat/events');
    const { el, unmount } = await mounted();
    q(el, '[data-testid="sidebar-lane-main"]').click();
    await settle();
    expect(router.currentRoute.value.fullPath).toBe('/s/ab12/l/main/events');
    q(el, '[data-testid="sidebar-stack"]').click();
    await settle();
    expect(router.currentRoute.value.fullPath).toBe('/s/ab12');
    q(el, '[data-testid="sidebar-lane"][data-lane="feat"]').click();
    await settle();
    expect(router.currentRoute.value.fullPath).toBe('/s/ab12/l/feat/events');
    unmount();
  });

  it('orders the stacks by name, or by last opened as a snapshot that opening does not move (#377)', async () => {
    const zoo: StackEntry = { ...entry, id: 'cd34', name: 'zoo', repo: '/src/zoo', running: false, daemon: null };
    fake.on('/hub/stacks/cd34/worktrees', ok([]));
    persist.set('sidebar.opened', { cd34: 10 });
    await router.push('/pool');
    const hub = useHub();
    await hub.init();
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [zoo, entry] });
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(Sidebar);
    app.use(router);
    app.mount(el);
    await settle();
    const names = () => [...el.querySelectorAll('[data-testid="sidebar-stack"] .label')].map((x) => x.textContent?.trim());
    expect(names()).toEqual(['shop', 'zoo']);

    q(el, '[data-testid="sidebar-order"]').click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="sidebar-order-menu"] [data-order="opened"]')!.click();
    await settle();
    // zoo was opened here, shop never.
    expect(names()).toEqual(['zoo', 'shop']);
    expect(persist.get('sidebar.order')).toBe('opened');

    // Opening shop notes it, and moves nothing until the page loads again.
    await router.push('/s/ab12');
    await settle();
    expect(names()).toEqual(['zoo', 'shop']);
    expect((persist.get<Record<string, number>>('sidebar.opened') ?? {}).ab12).toBeGreaterThan(10);
    app.unmount();
  });

  it('folds every stack at once, and keeps it folded', async () => {
    await router.push('/pool');
    const { el, unmount } = await mounted();
    const fold = () => q(el, '[data-testid="sidebar-fold-all"]') as HTMLButtonElement;
    expect(el.querySelectorAll('[data-testid="sidebar-lane-main"]').length).toBe(1);
    expect(fold().disabled).toBe(false);
    fold().click();
    await settle();
    expect(el.querySelectorAll('[data-testid="sidebar-lane-main"]').length).toBe(0);
    expect(fold().disabled).toBe(true);
    expect(persist.get('sidebar.collapsed')).toEqual({ ab12: true });
    unmount();
  });

  it('opens a folded stack when the route shows one of its lanes, and lets it be folded again there', async () => {
    persist.set('sidebar.collapsed', { ab12: true });
    await router.push('/s/ab12/l/feat');
    const { el, unmount } = await mounted();
    const lane = () => el.querySelector<HTMLElement>('[data-testid="sidebar-lane"][data-lane="feat"]');
    expect(lane()?.classList.contains('active')).toBe(true);
    expect(persist.get('sidebar.collapsed')).toEqual({ ab12: false });

    // Folded by hand while the lane shows: it stays folded until the route goes to a lane again.
    q(el, '[data-testid="sidebar-fold"]').click();
    await settle();
    expect(lane()).toBeNull();
    await router.push('/s/ab12/l/feat/usage');
    await settle();
    expect(lane()).toBeNull();
    await router.push('/s/ab12/l/main');
    await settle();
    expect(lane()).not.toBeNull();
    unmount();
  });

  it('stops every running stack after one question', async () => {
    const zoo: StackEntry = { ...entry, id: 'cd34', name: 'zoo', repo: '/src/zoo' };
    const idle: StackEntry = { ...entry, id: 'ef56', name: 'idle', repo: '/src/idle', running: false, daemon: null };
    fake.on('/hub/stacks/cd34/api/v1/lanes', ok([]));
    fake.on('/hub/stacks/ef56/worktrees', ok([]));
    fake.on(/\/down\?/, ok({}));
    await router.push('/pool');
    const hub = useHub();
    await hub.init();
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [entry, zoo, idle] });
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(Sidebar);
    app.use(router);
    app.mount(el);
    await settle();
    const ui = useUi();
    const stopAll = q(el, '[data-testid="sidebar-stop-all"]') as HTMLButtonElement;
    expect(stopAll.disabled).toBe(false);

    stopAll.click();
    await settle();
    expect(ui.confirmRequest?.title).toBe('Stop all stacks');
    ui.confirmRequest!.resolve(false);
    await settle();
    expect(fake.requests.some((r) => r.path.includes('/down?'))).toBe(false);

    stopAll.click();
    await settle();
    ui.confirmRequest!.resolve(true);
    await settle();
    expect(fake.requests.filter((r) => r.path.includes('/down?')).map((r) => r.path)).toEqual([
      '/hub/stacks/ab12/down?infra=true&all=true',
      '/hub/stacks/cd34/down?infra=true&all=true',
    ]);

    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [{ ...entry, running: false }, { ...zoo, running: false }, idle] });
    await settle();
    expect(stopAll.disabled).toBe(true);
    app.unmount();
  });

  it('lists a favourite first at once, marked by its star or its menu (ADR-0086)', async () => {
    const zoo: StackEntry = { ...entry, id: 'cd34', name: 'zoo', repo: '/src/zoo', running: false, daemon: null };
    fake.on('/hub/stacks/cd34/worktrees', ok([]));
    await router.push('/pool');
    const hub = useHub();
    await hub.init();
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [zoo, entry] });
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(Sidebar);
    app.use(router);
    app.mount(el);
    await settle();
    const names = () => [...el.querySelectorAll('[data-testid="sidebar-stack"] .label')].map((x) => x.textContent?.trim());
    const star = (id: string) => q(el, `[data-stack="${id}"] [data-testid="sidebar-stack-fav"]`);
    expect(names()).toEqual(['shop', 'zoo']);

    star('cd34').click();
    await settle();
    expect(names()).toEqual(['zoo', 'shop']);
    expect(star('cd34').getAttribute('aria-pressed')).toBe('true');
    expect(persist.get('sidebar.favourites')).toEqual(['cd34']);

    // The menu says what the star does.
    q(el, '[data-stack="cd34"] [data-testid="sidebar-stack-menu"]').click();
    await settle();
    const entryFav = document.querySelector<HTMLElement>('[data-testid="sidebar-menu-fav"]')!;
    expect(entryFav.textContent?.trim()).toBe('Remove from favourites');
    entryFav.click();
    await settle();
    expect(names()).toEqual(['shop', 'zoo']);
    expect(star('cd34').getAttribute('aria-pressed')).toBe('false');
    expect(persist.get('sidebar.favourites')).toEqual([]);
    app.unmount();
  });

  /** Two stacks: `shop` running with the lane `feat`, `zoo` offline with no worktree. */
  async function twoStacks(extra: Partial<StackEntry> = {}, shopExtra: Partial<StackEntry> = {}) {
    const zoo: StackEntry = { ...entry, id: 'cd34', name: 'zoo', repo: '/src/zoo', running: false, daemon: null, ...extra };
    fake.on('/hub/stacks/cd34/worktrees', ok([]));
    await router.push('/pool');
    const hub = useHub();
    await hub.init();
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [zoo, { ...entry, ...shopExtra }] });
    const el = document.createElement('div');
    document.body.appendChild(el);
    const app = createApp(Sidebar);
    app.use(router);
    app.mount(el);
    await settle();
    const names = () => [...el.querySelectorAll('[data-testid="sidebar-stack"] .label')].map((x) => x.textContent?.trim());
    return { el, app, names };
  }
  const input = (el: HTMLElement, sel: string, value: string) => {
    const i = q(el, sel) as HTMLInputElement;
    i.value = value;
    i.dispatchEvent(new Event('input'));
  };

  it('orders by last edited, as a snapshot a new commit does not move', async () => {
    const { el, app, names } = await twoStacks({ last_commit: 500 }, { last_commit: 100 });
    // By name first: shop, zoo.
    expect(names()).toEqual(['shop', 'zoo']);
    q(el, '[data-testid="sidebar-order"]').click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="sidebar-order-menu"] [data-order="edited"]')!.click();
    await settle();
    expect(names()).toEqual(['zoo', 'shop']);
    expect(persist.get('sidebar.order')).toBe('edited');

    // shop gets a newer commit while the page is open: nothing moves.
    const zoo: StackEntry = { ...entry, id: 'cd34', name: 'zoo', repo: '/src/zoo', running: false, daemon: null, last_commit: 500 };
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [zoo, { ...entry, last_commit: 900 }] });
    await settle();
    expect(names()).toEqual(['zoo', 'shop']);

    // The order would change now, so the header offers to update it; a click takes a fresh snapshot.
    expect(el.querySelector('[data-testid="sidebar-order-refresh"]')).not.toBeNull();
    q(el, '[data-testid="sidebar-order-refresh"]').click();
    await settle();
    expect(names()).toEqual(['shop', 'zoo']);
    expect(el.querySelector('[data-testid="sidebar-order-refresh"]')).toBeNull();

    // A newer commit that keeps the order offers nothing.
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [zoo, { ...entry, last_commit: 950 }] });
    await settle();
    expect(el.querySelector('[data-testid="sidebar-order-refresh"]')).toBeNull();

    // Choosing the order again takes a fresh snapshot too.
    fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: [{ ...zoo, last_commit: 2000 }, { ...entry, last_commit: 950 }] });
    await settle();
    expect(names()).toEqual(['shop', 'zoo']);
    q(el, '[data-testid="sidebar-order"]').click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="sidebar-order-menu"] [data-order="edited"]')!.click();
    await settle();
    expect(names()).toEqual(['zoo', 'shop']);
    expect(el.querySelector('[data-testid="sidebar-order-refresh"]')).toBeNull();
    app.unmount();
  });

  it('hides a stack that does not run, lists it under Hidden, and shows it again (this browser only)', async () => {
    const { el, app, names } = await twoStacks();
    // A running stack is not hidden.
    q(el, '[data-stack="ab12"] [data-testid="sidebar-stack-menu"]').click();
    await settle();
    expect((document.querySelector('[data-testid="sidebar-menu-hide"]') as HTMLButtonElement).disabled).toBe(true);
    document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }));
    await settle();

    q(el, '[data-stack="cd34"] [data-testid="sidebar-stack-menu"]').click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="sidebar-menu-hide"]')!.click();
    await settle();
    expect(names()).toEqual(['shop']);
    expect(persist.get('sidebar.hidden')).toEqual(['cd34']);
    const toggle = q(el, '[data-testid="sidebar-hidden-toggle"]');
    expect(toggle.textContent).toContain('1');

    toggle.click();
    await settle();
    expect(names()).toEqual(['shop', 'zoo']);
    expect(el.querySelector('[data-stack="cd34"]')!.classList.contains('is-hidden')).toBe(true);

    q(el, '[data-stack="cd34"] [data-testid="sidebar-stack-menu"]').click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="sidebar-menu-show"]')!.click();
    await settle();
    expect(persist.get('sidebar.hidden')).toEqual([]);
    expect(el.querySelector('[data-testid="sidebar-hidden-toggle"]')).toBeNull();
    expect(names()).toEqual(['shop', 'zoo']);
    app.unmount();
  });

  it('lists a hidden stack that starts: it is not missed', async () => {
    const { el, app, names } = await twoStacks();
    q(el, '[data-stack="cd34"] [data-testid="sidebar-stack-menu"]').click();
    await settle();
    document.querySelector<HTMLElement>('[data-testid="sidebar-menu-hide"]')!.click();
    await settle();
    expect(names()).toEqual(['shop']);
    fake.stream('/hub/events').handlers.onMessage({
      type: 'stacks',
      stacks: [{ ...entry, id: 'cd34', name: 'zoo', repo: '/src/zoo', running: true, daemon: entry.daemon }, entry],
    });
    await settle();
    expect(names()).toEqual(['shop', 'zoo']);
    // The hidden list is kept by the page's module: leave it as found.
    useHidden().show('cd34');
    app.unmount();
  });

  it('filters by stack and by worktree, opens the stack a worktree matched, and closes with Esc', async () => {
    const { el, app, names } = await twoStacks();
    expect(el.querySelector('[data-testid="sidebar-filter"]')).toBeNull();
    // The label opens the field.
    q(el, '[data-testid="sidebar-filter-toggle"]').click();
    await settle();
    expect(document.activeElement).toBe(q(el, '[data-testid="sidebar-filter"]'));

    input(el, '[data-testid="sidebar-filter"]', 'ZOO');
    await settle();
    expect(names()).toEqual(['zoo']);

    // Only shop has a worktree `feat`: it shows, with just that worktree, though folded.
    q(el, '[data-testid="sidebar-fold-all"]').click();
    await settle();
    input(el, '[data-testid="sidebar-filter"]', 'feat');
    await settle();
    expect(names()).toEqual(['shop']);
    expect([...el.querySelectorAll('[data-testid="sidebar-lane"]')].map((x) => x.getAttribute('data-lane'))).toEqual(['feat']);

    input(el, '[data-testid="sidebar-filter"]', 'nothing like it');
    await settle();
    expect(names()).toEqual([]);
    expect(el.querySelector('[data-testid="sidebar-filter-empty"]')).not.toBeNull();

    q(el, '[data-testid="sidebar-filter"]').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await settle();
    expect(el.querySelector('[data-testid="sidebar-filter"]')).toBeNull();
    expect(names()).toEqual(['shop', 'zoo']);
    app.unmount();
  });

  it('ends the filter when a stack or a worktree is picked from it', async () => {
    const { el, app, names } = await twoStacks();
    q(el, '[data-testid="sidebar-filter-toggle"]').click();
    await settle();
    input(el, '[data-testid="sidebar-filter"]', 'zoo');
    await settle();
    q(el, '[data-testid="sidebar-stack"]').click();
    await settle();
    expect(router.currentRoute.value.path).toBe('/s/cd34');
    expect(el.querySelector('[data-testid="sidebar-filter"]')).toBeNull();
    expect(names()).toEqual(['shop', 'zoo']);

    // A worktree the filter found: its lane opens, the list is whole again.
    q(el, '[data-testid="sidebar-filter-toggle"]').click();
    await settle();
    input(el, '[data-testid="sidebar-filter"]', 'feat');
    await settle();
    q(el, '[data-testid="sidebar-lane"][data-lane="feat"]').click();
    await settle();
    expect(router.currentRoute.value.params).toMatchObject({ stack: 'ab12', lane: 'feat' });
    expect(el.querySelector('[data-testid="sidebar-filter"]')).toBeNull();
    expect(names()).toEqual(['shop', 'zoo']);
    app.unmount();
  });

  it('keeps the filter when the sidebar is mounted again, and when the page reloads', async () => {
    const first = await twoStacks();
    q(first.el, '[data-testid="sidebar-filter-toggle"]').click();
    await settle();
    input(first.el, '[data-testid="sidebar-filter"]', 'zoo');
    await settle();
    expect(first.names()).toEqual(['zoo']);
    first.app.unmount();

    // Mounted again (the hub's list was empty for a moment): same store.
    const again = await twoStacks();
    expect((q(again.el, '[data-testid="sidebar-filter"]') as HTMLInputElement).value).toBe('zoo');
    expect(again.names()).toEqual(['zoo']);
    again.app.unmount();

    // A reload: the store is new, the tab's session storage is not.
    setActivePinia(createPinia());
    const reloaded = await twoStacks();
    expect((q(reloaded.el, '[data-testid="sidebar-filter"]') as HTMLInputElement).value).toBe('zoo');
    expect(reloaded.names()).toEqual(['zoo']);

    // Esc still clears and closes it, for good.
    q(reloaded.el, '[data-testid="sidebar-filter"]').dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await settle();
    expect(reloaded.names()).toEqual(['shop', 'zoo']);
    expect(sessionStorage.getItem('devstack.sidebar.filter.query')).toBe('""');
    reloaded.app.unmount();
  });

  // ------------------------------------------------- sections (ADR-0135)

  const doc = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)!;
  /** Each heading with the stacks under it. */
  const parts = (el: HTMLElement) => {
    const out: [string, string[]][] = [];
    for (const li of el.querySelectorAll<HTMLElement>('[data-part], [data-stack]')) {
      if (li.dataset.part) out.push([li.querySelector('.part-name')!.textContent!.trim(), []]);
      else out.at(-1)![1].push(li.querySelector('[data-testid="sidebar-stack"] .label')!.textContent!.trim());
    }
    return out;
  };
  async function menuOf(el: HTMLElement, id: string) {
    q(el, `[data-stack="${id}"] [data-testid="sidebar-stack-menu"]`).click();
    await settle();
  }
  async function saveSection(name?: string) {
    if (name !== undefined) {
      const field = doc('section-name') as HTMLInputElement;
      field.value = name;
      field.dispatchEvent(new Event('input'));
    }
    await settle();
    document.querySelector<HTMLFormElement>('#section-form')!.dispatchEvent(new Event('submit', { cancelable: true }));
    await settle();
  }
  async function newRule(el: HTMLElement, rule: string) {
    q(el, '[data-testid="sidebar-order"]').click();
    await settle();
    doc('sidebar-new-section').click();
    await settle();
    const radio = doc(`section-fill-${rule}`) as HTMLInputElement;
    radio.checked = true;
    radio.dispatchEvent(new Event('change'));
    await saveSection();
  }

  it('has no heading without a section, and one per part once a stack is moved into a new one', async () => {
    const { el, app } = await twoStacks();
    expect(el.querySelector('[data-part]')).toBeNull();

    await menuOf(el, 'cd34');
    doc('sidebar-menu-move').click();
    await settle();
    doc('sidebar-move-new').click();
    await settle();
    await saveSection('  ');
    expect(doc('section-problem').textContent).toBe('Enter a name.');
    await saveSection('Tools');
    expect(parts(el)).toEqual([['Tools', ['zoo']], ['Other', ['shop']]]);

    // Back to none from the same menu.
    await menuOf(el, 'cd34');
    doc('sidebar-menu-move').click();
    await settle();
    expect(doc('sidebar-move-to').getAttribute('aria-checked')).toBe('true');
    doc('sidebar-move-none').click();
    await settle();
    expect(parts(el)).toEqual([['Other', ['shop', 'zoo']]]);
    app.unmount();
  });

  it('moves a stack to Running when it starts and back to its section when it stops', async () => {
    const { el, app } = await twoStacks();
    const zoo: StackEntry = { ...entry, id: 'cd34', name: 'zoo', repo: '/src/zoo', running: false, daemon: null };
    const send = async (list: StackEntry[]) => {
      fake.stream('/hub/events').handlers.onMessage({ type: 'stacks', stacks: list });
      await settle();
    };
    await menuOf(el, 'cd34');
    doc('sidebar-menu-move').click();
    await settle();
    doc('sidebar-move-new').click();
    await settle();
    await saveSection('Tools');
    await newRule(el, 'running');
    expect(parts(el)).toEqual([['Running', ['shop']], ['Tools', ['zoo']]]);
    fake.on('/hub/stacks/cd34/api/v1/lanes', ok([]));
    await send([entry, { ...zoo, running: true }]);
    expect(parts(el)).toEqual([['Running', ['shop', 'zoo']]]);
    await send([{ ...entry, running: false }, zoo]);
    expect(parts(el)).toEqual([['Tools', ['zoo']], ['Other', ['shop']]]);

    // Empty, so without a heading: the dialog still lists it, to be removed.
    q(el, '[data-testid="sidebar-order"]').click();
    await settle();
    doc('sidebar-new-section').click();
    await settle();
    expect(doc('section-unseen').textContent).toContain('Running');
    expect((doc('section-fill-running') as HTMLInputElement).disabled).toBe(true);
    app.unmount();
  });

  it('folds a section, says what runs in it, and opens it for the filter and for a route to its stack', async () => {
    const { el, app } = await twoStacks();
    fake.stream('/hub/events').handlers.onState?.('open');
    await router.push('/pool');
    await settle();
    await menuOf(el, 'ab12');
    doc('sidebar-menu-move').click();
    await settle();
    doc('sidebar-move-new').click();
    await settle();
    await saveSection('Apps');
    expect(el.querySelector('[data-testid="sidebar-section-dot"]')).toBeNull();
    q(el, '[data-testid="sidebar-section"]').click();
    await settle();
    expect(parts(el)).toEqual([['Apps', []], ['Other', ['zoo']]]);
    expect(q(el, '[data-testid="sidebar-section-dot"]').classList.contains('on')).toBe(true);

    q(el, '[data-testid="sidebar-filter-toggle"]').click();
    await settle();
    input(el, '[data-testid="sidebar-filter"]', 'shop');
    await settle();
    expect(parts(el)).toEqual([['Apps', ['shop']]]);
    input(el, '[data-testid="sidebar-filter"]', '');
    await settle();
    expect(parts(el)[0]).toEqual(['Apps', []]);

    await router.push('/s/ab12');
    await settle();
    expect(parts(el)[0]).toEqual(['Apps', ['shop']]);
    app.unmount();
  });

  it('offers to update when a stack opened since belongs to Recently opened', async () => {
    await router.push('/pool');
    const { el, app } = await twoStacks();
    await newRule(el, 'opened');
    const before = parts(el);
    await router.push('/s/cd34');
    await settle();
    expect(parts(el)).toEqual(before);
    q(el, '[data-testid="sidebar-order-refresh"]').click();
    await settle();
    expect(parts(el)[0]).toEqual(['Recently opened', expect.arrayContaining(['zoo'])]);
    expect(el.querySelector('[data-testid="sidebar-order-refresh"]')).toBeNull();
    app.unmount();
  });

  it('renames a section, and removing it keeps its stacks in the list', async () => {
    const { el, app } = await twoStacks();
    await menuOf(el, 'cd34');
    doc('sidebar-menu-move').click();
    await settle();
    doc('sidebar-move-new').click();
    await settle();
    await saveSection('Tools');
    q(el, '[data-testid="sidebar-section-menu"]').click();
    await settle();
    doc('sidebar-section-rename').click();
    await settle();
    await saveSection('Helpers');
    expect(parts(el)[0]).toEqual(['Helpers', ['zoo']]);

    const ui = useUi();
    vi.spyOn(ui, 'confirm').mockResolvedValue(true);
    q(el, '[data-testid="sidebar-section-menu"]').click();
    await settle();
    doc('sidebar-section-remove').click();
    await settle();
    expect(el.querySelector('[data-part]')).toBeNull();
    expect([...el.querySelectorAll('[data-stack]')]).toHaveLength(2);
    app.unmount();
  });
});
