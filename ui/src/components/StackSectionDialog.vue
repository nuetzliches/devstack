<script setup lang="ts">
// Makes a section of the sidebar's stack list, or renames one (ADR-0135):
// filled by hand, or by a rule (each rule once). Opened from a stack's menu
// it makes one filled by hand and moves the stack into it. A section with no
// stack has no heading in the sidebar, so those are listed here to be
// renamed or removed.
import { computed, nextTick, ref, watch } from 'vue';
import { RECENT, useSections, type SectionRule, type StackSection } from '@/lib/stackSections';
import Modal from './Modal.vue';
import Icon from './icons/Icon.vue';

const props = defineProps<{
  open: boolean;
  /** The section to rename; null makes a new one. */
  section: StackSection | null;
  /** The stack to move into the new section. */
  stack: { id: string; name: string } | null;
  /** The sections the sidebar shows no heading of now. */
  unseen: StackSection[];
}>();
const emit = defineEmits<{ close: []; rename: [section: StackSection]; remove: [section: StackSection]; made: [section: StackSection] }>();

const sections = useSections();
type Fill = 'hand' | SectionRule;
const fills: { value: Fill; label: string; text: string; name: string }[] = [
  { value: 'hand', label: 'By hand', text: 'The stacks you move into it, from their menu', name: '' },
  { value: 'running', label: 'Running', text: 'Every stack that runs; one that starts or stops moves at once', name: 'Running' },
  { value: 'opened', label: 'Recently opened', text: `The ${RECENT} you opened last in this browser`, name: 'Recently opened' },
  { value: 'edited', label: 'Recently edited', text: `The ${RECENT} with the newest commits`, name: 'Recently edited' },
];
const taken = (f: Fill) => f !== 'hand' && sections.list.value.some((s) => s.rule === f);
const fill = ref<Fill>('hand');
const name = ref('');
const problem = ref<string | null>(null);
const nameEl = ref<HTMLInputElement | null>(null);
const title = computed(() => (props.section ? 'Rename section' : 'New section'));

watch(
  () => [props.open, props.section] as const,
  ([open]) => {
    if (!open) return;
    fill.value = 'hand';
    name.value = props.section?.name ?? '';
    problem.value = null;
    // After the dialog opened: showModal focuses its first button.
    void nextTick(() => nextTick(() => nameEl.value?.select()));
  },
  { immediate: true },
);
/** A rule brings its name, unless the user typed one of their own. */
function choose(f: Fill) {
  const own = name.value.trim() && !fills.some((x) => x.name === name.value.trim());
  fill.value = f;
  if (!own) name.value = fills.find((x) => x.value === f)!.name;
  problem.value = null;
}
function save() {
  problem.value = sections.nameProblem(name.value, props.section?.id);
  if (problem.value) return nameEl.value?.focus();
  if (props.section) sections.rename(props.section.id, name.value);
  else {
    const made = sections.add(name.value, fill.value === 'hand' ? undefined : fill.value);
    if (props.stack) sections.assign(props.stack.id, made.id);
    emit('made', made);
  }
  emit('close');
}
</script>

<template>
  <Modal :open="open" :title="title" size="sm" testid="section-dialog" @close="emit('close')">
    <form id="section-form" @submit.prevent="save">
      <p v-if="stack && !section" class="muted into"><strong>{{ stack.name }}</strong> moves into it.</p>
      <fieldset v-else-if="!section" class="fills">
        <legend>Filled</legend>
        <label v-for="f in fills" :key="f.value" class="fill" :class="{ on: fill === f.value, off: taken(f.value) }">
          <input type="radio" name="section-fill" :value="f.value" :checked="fill === f.value" :disabled="taken(f.value)" :data-testid="`section-fill-${f.value}`" @change="choose(f.value)" />
          <span>
            {{ f.label }}
            <small>{{ taken(f.value) ? 'There is one already' : f.text }}</small>
          </span>
        </label>
      </fieldset>
      <label class="name" for="section-name">Name</label>
      <input
        id="section-name"
        ref="nameEl"
        v-model="name"
        class="input"
        maxlength="60"
        autocomplete="off"
        aria-describedby="section-problem"
        :aria-invalid="!!problem"
        data-testid="section-name"
        @input="problem = null"
      />
      <p id="section-problem" class="problem" aria-live="polite" data-testid="section-problem">{{ problem }}</p>
    </form>
    <div v-if="!section && !stack && unseen.length" class="unseen" data-testid="section-unseen">
      <h3>Empty now, so not listed</h3>
      <div v-for="s in unseen" :key="s.id" class="unseen-row" :data-section="s.id">
        <Icon v-if="s.rule" name="zap" :size="13" class="muted" title="Filled automatically" />
        <span class="grow truncate">{{ s.name }}</span>
        <button type="button" class="btn btn-ghost btn-sm" @click="emit('rename', s)">Rename</button>
        <button type="button" class="btn btn-ghost btn-sm" @click="emit('remove', s)">Remove</button>
      </div>
    </div>
    <template #footer>
      <button type="button" class="btn" @click="emit('close')">Cancel</button>
      <button type="submit" form="section-form" class="btn btn-primary" data-testid="section-save">{{ section ? 'Rename' : 'Add section' }}</button>
    </template>
  </Modal>
</template>

<style scoped>
.into {
  margin-bottom: 12px;
}
.fills {
  margin: 0 0 12px;
  padding: 0;
  border: 0;
  display: flex;
  flex-direction: column;
  gap: 2px;
}
.fills legend,
.name,
.unseen h3 {
  display: block;
  padding: 0;
  margin-bottom: 4px;
  font-size: 12px;
  font-weight: 600;
  color: var(--text-muted);
}
.fill {
  display: flex;
  align-items: flex-start;
  gap: 10px;
  padding: 8px;
  border-radius: 8px;
  cursor: pointer;
}
.fill:hover {
  background: var(--surface-hover);
}
.fill.on {
  background: var(--accent-soft);
}
.fill.off {
  color: var(--text-muted);
  cursor: default;
}
.fill input {
  margin: 4px 0 0;
}
.fill small {
  display: block;
  font-size: 12px;
  color: var(--text-muted);
}
.input {
  width: 100%;
}
.problem {
  min-height: 20px;
  margin-top: 4px;
  font-size: 12px;
  color: var(--danger-text);
}
.unseen {
  margin-top: 8px;
  padding-top: 12px;
  border-top: 1px solid var(--border);
}
.unseen-row {
  display: flex;
  align-items: center;
  gap: 6px;
}
</style>
