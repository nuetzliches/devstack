<script setup lang="ts">
// The pool's deploy targets (#701), for its admins: the services that deploy
// a pushed commit to an environment, each for one repository, and who may
// deploy what through them. Nobody may until a grant says so. A target's
// token is written here and never shown again; the coordinator keeps it and
// audits each change.
import { onMounted, ref, watch } from 'vue';
import { api, paths } from '@/api';
import type { DeployTarget } from '@/api/types';
import { act } from '@/lib/actions';
import { DEFAULT_POOL, usePool } from '@/stores/pool';
import Icon from '@/components/icons/Icon.vue';

const pool = usePool();
const list = ref<DeployTarget[] | null>(null);
const problem = ref<string | null>(null);
const at = (path: string) => (pool.current === DEFAULT_POOL ? path : `${path}?pool=${encodeURIComponent(pool.current)}`);

async function load() {
  if (!pool.isAdmin) return;
  try {
    const r = await api().request<DeployTarget[]>('GET', at(paths.poolDeployTargets));
    if (r.ok && Array.isArray(r.body)) {
      list.value = r.body;
      problem.value = null;
    } else problem.value = (r.body && typeof r.body === 'object' && 'error' in r.body ? String((r.body as { error: unknown }).error) : null) ?? `The hub answered ${r.status}.`;
  } catch {
    problem.value = 'The hub does not answer.';
  }
}
onMounted(load);
watch(() => [pool.current, pool.isAdmin], load);

type Form = {
  name: string;
  url: string;
  /** A new token; empty keeps the one set. */
  token: string;
  token_set: boolean;
  drop_token: boolean;
  repository: string;
  environments: string;
  /** One grant per line: `who; environments; branches`, each comma-separated. */
  grants: string;
};
const empty = (): Form => ({ name: '', url: '', token: '', token_set: false, drop_token: false, repository: '', environments: 'staging, production', grants: '' });
const form = ref<Form>(empty());
const formOpen = ref(false);
/** The form edits an existing target (its name is fixed), not a new one. */
const editing = ref(false);
const busy = ref(false);
const split = (s: string) =>
  s
    .split(',')
    .map((x) => x.trim())
    .filter(Boolean);

function startAdd() {
  form.value = empty();
  editing.value = false;
  formOpen.value = true;
}

function startEdit(t: DeployTarget) {
  editing.value = true;
  form.value = {
    name: t.name,
    url: t.url,
    token: '',
    token_set: t.token === true,
    drop_token: false,
    repository: t.repository,
    environments: t.environments.join(', '),
    grants: (t.grants ?? []).map((g) => `${g.who.join(', ')}; ${g.environments.join(', ')}; ${g.refs.join(', ')}`).join('\n'),
  };
  formOpen.value = true;
}

/** The grants of the form; a line that is not `who; environments; branches` is an error. */
function grantsOf(text: string): DeployTarget['grants'] | string {
  const out: NonNullable<DeployTarget['grants']> = [];
  for (const [i, line] of text.split('\n').entries()) {
    if (!line.trim()) continue;
    const parts = line.split(';');
    if (parts.length !== 3) return `Grant ${i + 1}: who; environments; branches`;
    const [who, environments, refs] = parts.map(split);
    if (!who.length || !environments.length || !refs.length) return `Grant ${i + 1}: who; environments; branches, each at least one`;
    out.push({ who, environments, refs });
  }
  return out;
}

async function save() {
  const f = form.value;
  const grants = grantsOf(f.grants);
  if (typeof grants === 'string') {
    problem.value = grants;
    return;
  }
  const body: DeployTarget = {
    name: f.name.trim(),
    url: f.url.trim(),
    repository: f.repository.trim(),
    environments: split(f.environments),
    grants,
    ...(f.drop_token ? { token: '' } : f.token ? { token: f.token } : {}),
  };
  busy.value = true;
  const r = await act<DeployTarget[]>({ label: `Save deploy target ${body.name}`, path: at(paths.poolDeployTargets), body, success: `The pool deploys ${body.repository} through ${body.name}` });
  busy.value = false;
  if (r.ok) {
    formOpen.value = false;
    problem.value = null;
    await load();
  }
}

async function remove(t: DeployTarget) {
  const r = await act({
    label: `Take ${t.name} off the pool`,
    method: 'DELETE',
    path: at(paths.poolDeployTarget(t.name)),
    confirmText: `Nobody deploys ${t.repository} through it any longer; the coordinator forgets its token.`,
    confirmLabel: 'Take it off',
    success: `The pool no longer has ${t.name}`,
  });
  if (r.ok) await load();
}
</script>

<template>
  <section v-if="pool.isAdmin" class="card" data-testid="pool-deploy-targets">
    <header class="card-header">
      <Icon name="promote" :size="18" />
      <h2>Deploy targets</h2>
      <span class="faint small">{{ list ? `${list.length} named` : '' }}</span>
      <button type="button" class="btn btn-sm add" data-testid="pool-deploy-target-add" @click="startAdd"><Icon name="plus" :size="14" /> Add</button>
    </header>
    <div class="card-body">
      <p class="muted small">
        Services that deploy a pushed commit of a repository to its environments. Whoever runs one decides what runs there; the coordinator calls it
        with the token given here, which no member sees. Nobody deploys until a grant names them: a member, a tag or <code>*</code>, the environments,
        and the branches.
      </p>
      <p v-if="problem" class="err">{{ problem }}</p>

      <form v-if="formOpen" class="form" data-testid="pool-deploy-target-form" @submit.prevent="save">
        <!-- Fixed when editing: a new name would be a second target, without the token. -->
        <label
          >Name
          <input v-model="form.name" class="input" placeholder="shop" spellcheck="false" :readonly="editing" :title="editing ? 'Remove the target and add it again to rename it' : undefined" data-testid="pool-deploy-target-name"
        /></label>
        <label>Repository <input v-model="form.repository" class="input" placeholder="acme/shop" spellcheck="false" /></label>
        <label class="wide">URL <input v-model="form.url" class="input" placeholder="https://deploy.example.com/v1" spellcheck="false" /></label>
        <label
          >Token
          <input v-model="form.token" class="input" type="password" autocomplete="off" :placeholder="form.token_set ? 'set; empty keeps it' : 'the bearer token it expects'" :disabled="form.drop_token"
        /></label>
        <label v-if="form.token_set" class="check"><input v-model="form.drop_token" type="checkbox" /> no token</label>
        <label class="wide">Environments <input v-model="form.environments" class="input" placeholder="staging, production" spellcheck="false" /></label>
        <label class="wide"
          >Grants, one per line: who; environments; branches
          <textarea v-model="form.grants" class="input" rows="3" spellcheck="false" placeholder="team:dev; staging; *&#10;ops; production; main, release/*" data-testid="pool-deploy-target-grants" />
        </label>
        <div class="buttons wide">
          <button type="submit" class="btn btn-sm primary" :disabled="busy">Save</button>
          <button type="button" class="btn btn-sm" @click="formOpen = false">Cancel</button>
        </div>
      </form>

      <table v-if="list && list.length" class="table">
        <tbody>
          <tr v-for="t in list" :key="t.name" data-testid="pool-deploy-target" :data-target="t.name">
            <td>
              <strong>{{ t.name }}</strong> <span class="mono small">{{ t.repository }}</span>
              <div class="faint small mono">{{ t.url }}<template v-if="t.token === true"> · token set</template></div>
              <div class="small">{{ t.environments.join(', ') }}</div>
              <div v-for="(g, i) in t.grants ?? []" :key="i" class="small muted">{{ g.who.join(', ') }}: {{ g.environments.join(', ') }} from {{ g.refs.join(', ') }}</div>
              <div v-if="!(t.grants ?? []).length" class="small muted">no grant: nobody deploys through it</div>
            </td>
            <td class="actions">
              <button type="button" class="btn btn-sm" @click="startEdit(t)">Edit</button>
              <button type="button" class="btn btn-sm btn-ghost" @click="remove(t)">Remove</button>
            </td>
          </tr>
        </tbody>
      </table>
      <p v-else-if="list" class="muted small">The pool has no deploy targets.</p>
    </div>
  </section>
</template>

<style scoped>
.add {
  margin-left: auto;
}
.form {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 0.5rem 0.75rem;
  margin-bottom: 0.75rem;
}
.form label {
  display: flex;
  flex-direction: column;
  gap: 0.2rem;
  font-size: 0.85rem;
}
.form .wide {
  grid-column: 1 / -1;
}
.form textarea.input {
  height: auto;
  min-height: 4.5rem;
  resize: vertical;
}
.form .check {
  flex-direction: row;
  align-items: center;
}
.buttons {
  display: flex;
  gap: 0.5rem;
}
.actions {
  text-align: right;
  white-space: nowrap;
}
.actions .btn + .btn {
  margin-left: 0.4rem;
}
@media (max-width: 640px) {
  .form {
    grid-template-columns: 1fr;
  }
}
</style>
