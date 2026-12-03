<script setup lang="ts">
import { computed, ref } from 'vue';
import { isMock } from '@/api';
import { ago, useNow } from '@/lib/format';
import { usePopover } from '@/lib/popover';
import { useHub } from '@/stores/hub';
import { useStack } from '@/stores/stack';
import { useUi } from '@/stores/ui';
import { useWhatsNew } from '@/stores/whatsNew';
import StackSwitcher from './StackSwitcher.vue';
import PendingIndicator from './PendingIndicator.vue';
import NotifyMenu from './NotifyMenu.vue';
import BrandMark from './BrandMark.vue';
import Icon from './icons/Icon.vue';

const hub = useHub();
const stack = useStack();
const ui = useUi();
const whatsNew = useWhatsNew();

// The hub's connection; whether the shown stack or lane is live is in its
// own header (StackHeader).
const conn = computed(() => {
  if (hub.status === 'unreachable' || (hub.status === 'ok' && hub.stream === 'error')) return { tone: 'danger', label: 'Hub offline', title: 'The devstack hub is not reachable' };
  if (hub.status === 'loading' || hub.stream === 'connecting') return { tone: 'neutral', label: 'Connecting', title: 'Connecting to the hub' };
  return { tone: 'ok', label: 'Hub', title: 'Connected to the hub' };
});

const themeIcon = computed(() => (ui.theme === 'system' ? 'monitor' : ui.theme === 'light' ? 'sun' : 'moon'));
const themeLabel = computed(() => `Theme: ${ui.theme} (click to change)`);
const version = computed(() => hub.version ?? __APP_VERSION__);
const openPalette = () => window.dispatchEvent(new Event('devstack:palette'));

async function copyUpdate() {
  try {
    await navigator.clipboard.writeText('devstack update');
    ui.toast('info', 'Copied: devstack update', `Run it in a terminal to install ${hub.newer}; running stacks switch at their next restart.`);
  } catch {
    ui.toast('info', 'Run: devstack update', `It installs ${hub.newer}; running stacks switch at their next restart.`);
  }
}
const now = useNow();
const verRoot = ref<HTMLElement | null>(null);
const verTrigger = ref<HTMLButtonElement | null>(null);
const { open: verOpen, toggle: verToggle } = usePopover(verRoot, verTrigger);
function install() {
  verOpen.value = false;
  void hub.installUpdate();
}
function showNews() {
  verOpen.value = false;
  whatsNew.show();
}

const mismatch = computed(() => {
  const d = stack.entry?.daemon?.version;
  const h = hub.version;
  if (!d || !h) return null;
  const minor = (v: string) => v.split('.').slice(0, 2).join('.');
  return minor(d) !== minor(h) ? d : null;
});
</script>

<template>
  <header class="topbar" :class="{ 'side-open': ui.sidebarOpen }">
    <div class="topbar-inner">
      <button
        type="button"
        class="btn btn-ghost btn-sm btn-icon side-toggle"
        :aria-expanded="ui.sidebarShown"
        aria-controls="sidebar"
        :title="`${ui.sidebarShown ? 'Hide' : 'Show'} the sidebar (Ctrl+B)`"
        :aria-label="`${ui.sidebarShown ? 'Hide' : 'Show'} the sidebar`"
        aria-keyshortcuts="Control+B Meta+B"
        data-testid="sidebar-toggle"
        @click="ui.toggleSidebar()"
      >
        <Icon name="panelLeft" />
      </button>
      <RouterLink to="/" class="brand" aria-label="devstack home">
        <BrandMark />
        <span class="brand-name hide-xs"><span class="brand-dev">dev</span>stack</span>
      </RouterLink>
      <span class="sep hide-xs switcher-narrow" aria-hidden="true">/</span>
      <StackSwitcher class="switcher-narrow" />
      <span class="grow" />
      <button
        type="button"
        class="btn btn-ghost btn-sm palette-btn"
        title="Go to or run anything (Ctrl+K)"
        aria-label="Open the command palette"
        aria-keyshortcuts="Control+K Meta+K"
        data-testid="palette-open"
        @click="openPalette"
      >
        <Icon name="search" :size="14" /><kbd class="hide-sm">Ctrl K</kbd>
      </button>
      <PendingIndicator />
      <span class="conn" :class="`tone-${conn.tone}`" :title="conn.title" data-testid="connection-indicator" role="status">
        <span class="cdot" aria-hidden="true" />
        <span class="hide-sm">{{ conn.label }}</span>
        <span class="sr-only">{{ conn.title }}</span>
      </span>
      <NotifyMenu />
      <button type="button" class="btn btn-ghost btn-sm btn-icon" :aria-label="themeLabel" :title="themeLabel" data-testid="theme-toggle" @click="ui.cycleTheme()">
        <Icon :name="themeIcon" />
      </button>
      <button
        v-if="hub.newer"
        type="button"
        class="btn btn-sm update"
        :disabled="hub.updating"
        :title="`devstack ${hub.newer} is out. Click to install it (devstack update); right-click copies the command`"
        data-testid="update-available"
        @click="hub.installUpdate()"
        @contextmenu.prevent="copyUpdate()"
      >
        <span v-if="hub.updating" class="spinner" /><Icon v-else name="download" :size="13" /> {{ hub.updating ? `Installing ${hub.newer}…` : `Update to ${hub.newer}` }}
      </button>
      <div ref="verRoot" class="ver-wrap hide-sm">
        <button
          ref="verTrigger"
          type="button"
          class="ver"
          :aria-expanded="verOpen"
          aria-haspopup="dialog"
          :title="mismatch ? `daemon ${mismatch} differs from the hub's minor version` : 'Versions, and a check for updates'"
          data-testid="version"
          @click="verToggle()"
        >
          <span v-if="isMock" class="pill sm info">mock</span>
          <span>v{{ version }}</span>
          <Icon v-if="mismatch" name="alert" :size="13" class="mismatch" label="version mismatch" />
        </button>
        <div v-if="verOpen" class="ver-pop" role="dialog" aria-label="devstack version" data-testid="version-popover">
          <dl>
            <dt>Hub</dt>
            <dd class="mono">{{ version }}</dd>
            <template v-if="stack.entry?.daemon">
              <dt>{{ stack.entry.name }}</dt>
              <dd class="mono">
                {{ stack.entry.daemon.version }}
                <span v-if="mismatch" class="mismatch small">restart the stack to switch</span>
              </dd>
            </template>
          </dl>
          <p v-if="hub.newer" class="news" data-testid="version-newer">devstack {{ hub.newer }} is out.</p>
          <p v-else-if="hub.lastCheck?.error" class="err small" data-testid="version-error">{{ hub.lastCheck.error }}</p>
          <p v-else-if="hub.releaseError" class="err small" data-testid="version-check-failed">The last check for updates failed: {{ hub.releaseError }}</p>
          <p v-else-if="hub.lastCheck" class="faint small" data-testid="version-current">Up to date · checked {{ ago(hub.lastCheck.at, now) }}</p>
          <div class="ver-actions">
            <button v-if="whatsNew.current" type="button" class="btn btn-sm" data-testid="version-whats-new" @click="showNews()">
              <Icon name="info" :size="13" /> What's new
            </button>
            <button v-if="!hub.newer" type="button" class="btn btn-sm" :disabled="hub.checkingUpdate" data-testid="version-check" @click="hub.checkUpdate()">
              <span v-if="hub.checkingUpdate" class="spinner" /><Icon v-else name="restart" :size="13" /> Check for updates
            </button>
            <button v-if="hub.newer" type="button" class="btn btn-sm btn-primary" :disabled="hub.updating" @click="install()">
              <Icon name="download" :size="13" /> Update to {{ hub.newer }}
            </button>
          </div>
        </div>
      </div>
    </div>
  </header>
</template>

<style scoped>
.palette-btn kbd {
  font-size: 11px;
  border: 1px solid var(--border);
  border-radius: 4px;
  padding: 0 4px;
  margin-left: 4px;
  font-family: inherit;
}
/* The sidebar lists the stacks on a wide screen, unless hidden (App.vue). */
@media (min-width: 1000px) {
  .side-open .switcher-narrow {
    display: none;
  }
}
.topbar {
  position: sticky;
  top: 0;
  z-index: 30;
  background: color-mix(in srgb, var(--bg-elev) 88%, transparent);
  backdrop-filter: saturate(1.4) blur(10px);
  border-bottom: 1px solid var(--border);
  /* The border counts: the sticky parts below it are `100vh - --topbar-h`
     tall, and one pixel more here made the page scroll by one. */
  height: var(--topbar-h);
}
.topbar-inner {
  height: 100%;
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 0 var(--space-5);
}
@media (max-width: 640px) {
  .topbar-inner {
    padding: 0 var(--space-3);
    gap: 6px;
  }
}
.side-toggle {
  margin-left: -6px;
  flex: none;
}
/* The lockup of docs/brand/README.md: the mark's height 1.26 × the cap
   height (a 22 px mark, Inter's caps at 0.727 em: 24 px), centred on the
   capitals, one cap height × 0.55 away (about 10 px). */
.brand {
  display: inline-flex;
  align-items: center;
  gap: 10px;
  color: var(--text);
  font-weight: 700;
  letter-spacing: -0.02em;
  text-decoration: none;
  flex: none;
}
.brand:hover {
  text-decoration: none;
}
.brand-name {
  font-size: 24px;
  line-height: 1;
  /* The box is the capitals: flex centres them on the mark, not the em box. */
  text-box: trim-both cap alphabetic;
}
@media (max-width: 640px) {
  .brand {
    gap: 8px;
  }
  .brand-name {
    font-size: 20px;
  }
}
/* The wordmark: `dev` at 55 % opacity (docs/brand/README.md). */
.brand-dev {
  opacity: 0.55;
}
.sep {
  color: var(--text-faint);
  font-size: 18px;
}
.conn {
  --tone: var(--text-faint);
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font-size: 12.5px;
  font-weight: 550;
  color: var(--text-2);
  white-space: nowrap;
  padding: 0 4px;
}
.cdot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--tone);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--tone) 22%, transparent);
}
.tone-ok {
  --tone: var(--ok);
}
.tone-warn {
  --tone: var(--warn);
}
.tone-danger {
  --tone: var(--danger);
}
.tone-neutral .cdot {
  animation: pulse 1.4s ease-in-out infinite;
}
.update {
  color: var(--accent);
  font-size: 12px;
  gap: 4px;
}
.ver-wrap {
  position: relative;
}
.ver {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  font: inherit;
  font-size: 12px;
  color: var(--text-muted);
  font-variant-numeric: tabular-nums;
  border: 0;
  border-radius: 6px;
  background: transparent;
  padding: 4px 6px;
  cursor: pointer;
}
.ver:hover,
.ver[aria-expanded='true'] {
  background: var(--surface-hover);
  color: var(--text);
}
.ver-pop {
  position: absolute;
  right: 0;
  top: calc(100% + 6px);
  z-index: 40;
  width: 280px;
  padding: 12px;
  border: 1px solid var(--border);
  border-radius: 10px;
  background: var(--bg-elev);
  box-shadow: var(--shadow-lg);
  display: flex;
  flex-direction: column;
  gap: 8px;
  font-size: 13px;
}
.ver-pop dl {
  display: grid;
  grid-template-columns: auto 1fr;
  gap: 4px 12px;
  margin: 0;
}
.ver-pop dt {
  color: var(--text-muted);
}
.ver-pop dd {
  margin: 0;
}
.ver-pop p {
  margin: 0;
}
.news {
  color: var(--accent);
  font-weight: 550;
}
.err {
  color: var(--danger);
}
.small {
  font-size: 12px;
}
.ver-actions {
  display: flex;
  gap: 6px;
  flex-wrap: wrap;
}
.mismatch {
  color: var(--warn);
}
@media (max-width: 640px) {
  .hide-sm {
    display: none;
  }
}
@media (max-width: 420px) {
  .hide-xs {
    display: none;
  }
}
</style>
