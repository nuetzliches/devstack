<script setup lang="ts">
// Deploys of a stack (#701): what a tree of it would deploy (its HEAD, when
// the remote has it), the environments a pool lets this member deploy its
// repository to, each with its last deployments, and the actions on them.
// devstack carries the request; a deploy target the pool names deploys. A
// held deployment is the person's at this page to confirm: no agent tool
// does it. Read again when the pool's `deploy` part changes (ADR-0073), and
// every few seconds only while a deployment is under way.
import { computed, onBeforeUnmount, ref, watch } from 'vue';
import { api, paths } from '@/api';
import type { DeployEnvironment, DeployLog, DeployOverview, Deployment, LaneView } from '@/api/types';
import { act } from '@/lib/actions';
import { ago, useNow } from '@/lib/format';
import { MAIN } from '@/lib/lanes';
import { DEFAULT_POOL, usePool } from '@/stores/pool';
import Icon from '@/components/icons/Icon.vue';

const props = defineProps<{ stack: string; lanes: LaneView[] }>();

const pool = usePool();
const now = useNow();
const data = ref<DeployOverview | null>(null);
const problem = ref<string | null>(null);
/** The tree whose HEAD is deployed: a worktree's path; empty: the main tree. */
const tree = ref('');
const logs = ref<Record<string, string>>({});
const busy = ref<string | null>(null);

const trees = computed(() => props.lanes.filter((l) => l.name !== MAIN && l.path));
const inPool = (path: string, p: string) => (p === DEFAULT_POOL ? path : `${path}${path.includes('?') ? '&' : '?'}pool=${encodeURIComponent(p)}`);
const key = (e: DeployEnvironment) => `${e.pool}/${e.target}/${e.environment}`;

async function load() {
  try {
    const r = await api().request<DeployOverview>('GET', paths.deploy(props.stack, tree.value || null));
    if (r.ok && r.body && typeof r.body === 'object') {
      data.value = r.body as DeployOverview;
      problem.value = null;
    } else problem.value = (r.body && typeof r.body === 'object' && 'error' in r.body ? String((r.body as { error: unknown }).error) : null) ?? `The hub answered ${r.status}.`;
  } catch {
    problem.value = 'The hub does not answer.';
  }
}

watch(() => [props.stack, tree.value], load, { immediate: true });
// The pool's `deploy` part: a target or grant changed, or something went to one.
watch(
  () =>
    Object.values(pool.feeds)
      .map((f) => f.versions.deploy ?? '')
      .join('|'),
  (v, before) => {
    if (v !== before) void load();
  },
);

const moving = (d: Deployment | undefined) => !!d && ['queued', 'building', 'starting'].includes(d.state);
const underWay = computed(() => (data.value?.environments ?? []).some((e) => moving(e.deployments[0])));
let timer: ReturnType<typeof setInterval> | null = null;
watch(
  underWay,
  (on) => {
    if (on && !timer) timer = setInterval(load, 3000);
    if (!on && timer) {
      clearInterval(timer);
      timer = null;
    }
  },
  { immediate: true },
);
onBeforeUnmount(() => {
  if (timer) clearInterval(timer);
});

/** Environments the stack file declares that no pool grants this member. */
const ungranted = computed(() => {
  const d = data.value;
  if (!d) return [];
  return d.declared.filter((n) => !d.environments.some((e) => e.environment === n));
});
const shown = computed(() => !!data.value && (data.value.declared.length > 0 || data.value.environments.length > 0));

function matches(pattern: string, text: string): boolean {
  const parts = pattern.split('*');
  if (parts.length === 1) return pattern === text;
  const first = parts[0];
  const last = parts[parts.length - 1];
  if (!text.startsWith(first) || !text.endsWith(last) || text.length < first.length + last.length) return false;
  let rest = text.slice(first.length, text.length - last.length);
  for (const p of parts.slice(1, -1)) {
    const i = rest.indexOf(p);
    if (i < 0) return false;
    rest = rest.slice(i + p.length);
  }
  return true;
}

/** Why the shown HEAD cannot go to `e`; null: it can. */
function cannot(e: DeployEnvironment): string | null {
  const d = data.value;
  if (!d?.head) return d?.head_error ?? 'No commit to deploy.';
  if (!d.declared.includes(e.environment)) return `The stack file declares no environment ${e.environment}.`;
  if (!e.refs.some((p) => matches(p, d.head!.branch))) return `The pool does not grant deploying ${d.head.branch} to ${e.environment}.`;
  return null;
}

async function deploy(e: DeployEnvironment) {
  const head = data.value?.head;
  if (!head) return;
  busy.value = key(e);
  await act({
    label: `Deploy to ${e.environment}`,
    path: paths.deploy(props.stack),
    // The commit shown is the one confirmed: the hub refuses another HEAD.
    body: { path: tree.value || undefined, environment: e.environment, pool: e.pool, target: e.target, commit: head.commit },
    confirmText: `${head.commit.slice(0, 12)} (${head.branch}) goes to ${e.environment} through ${e.target}${head.dirty ? '. Changes not committed are not deployed.' : '.'}`,
    confirmLabel: 'Deploy',
    danger: false,
    success: (d) => `${(d as Deployment | null)?.id ?? 'The deployment'} is ${(d as Deployment | null)?.state ?? 'on its way'}`,
  });
  busy.value = null;
  await load();
}

async function confirm(e: DeployEnvironment, d: Deployment) {
  busy.value = key(e);
  await act({
    label: `Confirm ${d.id}`,
    path: inPool(paths.deployConfirm(e.target, d.id), e.pool),
    confirmText: `${d.commit.slice(0, 12)} (${d.ref}) goes on to ${e.environment}${d.reason ? `. It waited: ${d.reason}` : ''}.`,
    confirmLabel: 'Let it go on',
    success: `${d.id} goes on`,
  });
  busy.value = null;
  await load();
}

async function rollback(e: DeployEnvironment) {
  busy.value = key(e);
  await act({
    label: `Roll ${e.environment} back`,
    path: inPool(paths.deployRollback(e.target), e.pool),
    body: { environment: e.environment },
    confirmText: `The deployment before the live one goes back to ${e.environment}.`,
    confirmLabel: 'Roll back',
    success: (d) => `${e.environment} goes back to ${(d as Deployment | null)?.commit.slice(0, 12) ?? 'the one before'}`,
  });
  busy.value = null;
  await load();
}

async function toggleLog(e: DeployEnvironment, d: Deployment) {
  const k = `${key(e)}/${d.id}`;
  if (k in logs.value) {
    const rest = { ...logs.value };
    delete rest[k];
    logs.value = rest;
    return;
  }
  try {
    const r = await api().request<DeployLog>('GET', inPool(paths.deployLog(e.target, d.id), e.pool));
    const text = r.ok && r.body && typeof r.body === 'object' ? (r.body as DeployLog).text : `The log could not be read (${r.status}).`;
    logs.value = { ...logs.value, [k]: text || '(empty)' };
  } catch {
    logs.value = { ...logs.value, [k]: 'The hub does not answer.' };
  }
}

const look: Record<string, string> = { live: 'ok', held: 'warn', failed: 'danger', queued: 'info', building: 'info', starting: 'info', replaced: '' };
</script>

<template>
  <section v-if="shown || problem" class="card" data-testid="stack-deploy">
    <header class="card-header">
      <Icon name="promote" :size="16" />
      <h2>Deploy</h2>
      <span class="grow" />
      <select v-if="trees.length" v-model="tree" class="input input-sm" data-testid="stack-deploy-tree" aria-label="The tree whose HEAD is deployed">
        <option value="">main working tree</option>
        <option v-for="l in trees" :key="l.name" :value="l.path">{{ l.name }}</option>
      </select>
    </header>
    <div class="card-body">
      <p v-if="problem" class="err">{{ problem }}</p>
      <template v-if="data">
        <p class="small" data-testid="stack-deploy-head">
          <template v-if="data.head">
            HEAD <span class="mono">{{ data.head.commit.slice(0, 12) }}</span> on <span class="mono">{{ data.head.branch }}</span>, pushed.
            <span v-if="data.head.dirty" class="muted"> Changes not committed are not deployed.</span>
          </template>
          <span v-else class="muted">{{ data.head_error }}</span>
        </p>
        <table v-if="data.environments.length" class="table">
          <thead>
            <tr>
              <th>Environment</th>
              <th>Last deployment</th>
              <th />
            </tr>
          </thead>
          <tbody>
            <template v-for="e in data.environments" :key="key(e)">
              <tr data-testid="stack-deploy-env" :data-env="e.environment">
                <td>
                  <strong>{{ e.environment }}</strong>
                  <div class="faint small">{{ e.target }}<template v-if="e.pool !== DEFAULT_POOL">, pool {{ e.pool }}</template> · {{ e.refs.join(', ') }}</div>
                </td>
                <td class="small">
                  <span v-if="e.error" class="err">{{ e.error }}</span>
                  <template v-else-if="e.deployments[0]">
                    <span class="pill sm" :class="look[e.deployments[0].state]" data-testid="stack-deploy-state">{{ e.deployments[0].state }}</span>
                    <span class="mono"> {{ e.deployments[0].commit.slice(0, 12) }}</span> {{ e.deployments[0].ref }}
                    <span class="muted"> by {{ e.deployments[0].requested_by.name }}, {{ ago(e.deployments[0].updated * 1000, now) }}</span>
                    <div v-if="e.deployments[0].reason" class="muted">{{ e.deployments[0].reason }}</div>
                    <pre v-if="`${key(e)}/${e.deployments[0].id}` in logs" class="log small" data-testid="stack-deploy-log">{{ logs[`${key(e)}/${e.deployments[0].id}`] }}</pre>
                  </template>
                  <span v-else class="muted">nothing deployed yet</span>
                </td>
                <td class="actions">
                  <button v-if="e.deployments[0]" type="button" class="btn btn-sm btn-ghost" @click="toggleLog(e, e.deployments[0])">
                    {{ `${key(e)}/${e.deployments[0].id}` in logs ? 'Hide log' : 'Log' }}
                  </button>
                  <button
                    v-if="e.deployments[0]?.state === 'held'"
                    type="button"
                    class="btn btn-sm primary"
                    :disabled="busy === key(e)"
                    data-testid="stack-deploy-confirm"
                    @click="confirm(e, e.deployments[0])"
                  >
                    Confirm
                  </button>
                  <button
                    type="button"
                    class="btn btn-sm"
                    :disabled="busy === key(e) || !!cannot(e)"
                    :title="cannot(e) ?? `Deploy the HEAD shown to ${e.environment}`"
                    data-testid="stack-deploy-go"
                    @click="deploy(e)"
                  >
                    Deploy
                  </button>
                  <button
                    type="button"
                    class="btn btn-sm"
                    :disabled="busy === key(e) || !e.deployments.some((d) => d.state === 'replaced')"
                    title="Put the deployment before the live one back"
                    data-testid="stack-deploy-rollback"
                    @click="rollback(e)"
                  >
                    Roll back
                  </button>
                </td>
              </tr>
              <tr v-for="d in e.deployments.slice(1, 5)" :key="`${key(e)}/${d.id}`" class="sub">
                <td class="mono small faint">{{ d.id }}</td>
                <td class="small">
                  <span class="pill sm" :class="look[d.state]">{{ d.state }}</span>
                  <span class="mono"> {{ d.commit.slice(0, 12) }}</span> {{ d.ref }}
                  <span class="muted"> by {{ d.requested_by.name }}<template v-if="d.confirmed_by">, confirmed by {{ d.confirmed_by.name }}</template><template v-if="d.rollback_of">, back to {{ d.rollback_of }}</template></span>
                  <pre v-if="`${key(e)}/${d.id}` in logs" class="log small" data-testid="stack-deploy-log">{{ logs[`${key(e)}/${d.id}`] }}</pre>
                </td>
                <td class="actions">
                  <button type="button" class="btn btn-sm btn-ghost" @click="toggleLog(e, d)">{{ `${key(e)}/${d.id}` in logs ? 'Hide log' : 'Log' }}</button>
                </td>
              </tr>
            </template>
          </tbody>
        </table>
        <p v-if="ungranted.length" class="muted small" data-testid="stack-deploy-ungranted">
          Declared in the stack file, but no pool grants you a deploy target for it: {{ ungranted.join(', ') }}. An admin of the pool names one and grants
          it.
        </p>
      </template>
    </div>
  </section>
</template>

<style scoped>
.actions {
  text-align: right;
  white-space: nowrap;
}
.actions .btn + .btn {
  margin-left: 0.4rem;
}
tr.sub td {
  border-top: none;
  padding-top: 0.15rem;
  padding-bottom: 0.15rem;
}
.log {
  margin: 0.4rem 0 0;
  max-height: 16rem;
  overflow: auto;
  white-space: pre-wrap;
}
</style>
