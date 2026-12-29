<script setup lang="ts">
// Where this machine reaches the pool's coordinator (ADR-0134): its
// addresses, the one in use marked, and a form that changes them. It works
// while the coordinator does not answer: that is when it is needed.
import { nextTick, ref } from 'vue';
import { usePool } from '@/stores/pool';
import Icon from '@/components/icons/Icon.vue';

const MOST = 8;
const pool = usePool();
const editing = ref(false);
const saving = ref(false);
const list = ref<string[]>([]);
const form = ref<HTMLFormElement | null>(null);

function edit() {
  list.value = [...pool.addresses];
  editing.value = true;
}
async function add() {
  list.value.push('');
  await nextTick();
  form.value?.querySelector<HTMLInputElement>('li:last-child input')?.focus();
}
function up(i: number) {
  const [a] = list.value.splice(i, 1);
  list.value.splice(i - 1, 0, a);
}
async function save() {
  const wanted = list.value.map((a) => a.trim()).filter(Boolean);
  if (!wanted.length) return;
  saving.value = true;
  if (await pool.setAddresses(wanted)) editing.value = false;
  saving.value = false;
}
</script>

<template>
  <div class="addresses" data-testid="pool-addresses">
    <div v-if="!editing" class="shown">
      <ul>
        <li v-for="a in pool.addresses" :key="a" data-testid="pool-address">
          <code>{{ a }}</code>
          <span v-if="pool.addresses.length > 1 && a === pool.addressInUse" class="pill sm ok" data-testid="pool-address-in-use">in use</span>
        </li>
      </ul>
      <button type="button" class="btn btn-xs" data-testid="pool-addresses-edit" @click="edit">Change</button>
    </div>
    <form v-else ref="form" data-testid="pool-addresses-form" @submit.prevent="save">
      <ol>
        <li v-for="(_, i) in list" :key="i">
          <input v-model="list[i]" class="input" :aria-label="`Address ${i + 1}`" placeholder="https://10.0.0.5:4260" data-testid="pool-address-input" />
          <button v-if="i > 0" type="button" class="btn btn-xs btn-ghost" title="Prefer it to the one above" :aria-label="`Move address ${i + 1} up`" data-testid="pool-address-up" @click="up(i)">
            <Icon name="arrowUp" :size="13" />
          </button>
          <button v-if="list.length > 1" type="button" class="btn btn-xs btn-ghost" title="Remove it" :aria-label="`Remove address ${i + 1}`" data-testid="pool-address-remove" @click="list.splice(i, 1)">
            <Icon name="x" :size="13" />
          </button>
        </li>
      </ol>
      <p class="muted small">
        The same coordinator, by another address: a second one for when you are not in its network, over a VPN say. The first that answers is
        used. This machine stays a member as it is.
      </p>
      <div class="buttons">
        <button type="submit" class="btn btn-primary btn-sm" :disabled="saving || !list.some((a) => a.trim())" data-testid="pool-addresses-save">
          <span v-if="saving" class="spinner" /> Save
        </button>
        <button v-if="list.length < MOST" type="button" class="btn btn-sm" data-testid="pool-address-add" @click="add"><Icon name="plus" :size="13" /> Add an address</button>
        <button type="button" class="btn btn-sm btn-ghost" @click="editing = false">Cancel</button>
      </div>
    </form>
  </div>
</template>

<style scoped>
.shown {
  display: flex;
  align-items: flex-start;
  gap: 10px;
}
ul,
ol {
  list-style: none;
  margin: 0;
  padding: 0;
  display: flex;
  flex-direction: column;
  gap: 6px;
}
li {
  display: flex;
  align-items: center;
  gap: 6px;
}
.input {
  flex: 1 1 auto;
  min-width: 0;
  max-width: 420px;
}
.small {
  font-size: 12px;
}
.buttons {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}
</style>
