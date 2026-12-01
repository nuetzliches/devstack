<script setup lang="ts">
// What a service or container costs now, in its row: memory with its last
// ten minutes as a small graph, and CPU. The usage page has the details.
import { computed } from 'vue';
import { bytes, percent } from '@/lib/format';
import { useStack } from '@/stores/stack';
import type { UsageLimit } from '@/api/types';
import Sparkline from './Sparkline.vue';

const props = defineProps<{ seriesKey: string; load: { cpu: number; memory: number; limit?: UsageLimit } | null }>();
const stack = useStack();
const mem = computed(() => (stack.history.get(props.seriesKey) ?? []).map((p) => p.memory));
/** A container's hard limit from the profile, in the title. */
const capped = computed(() => {
  const l = props.load?.limit;
  if (!l) return '';
  const parts = [l.cpus ? `${l.cpus} cores` : '', l.memory ? bytes(l.memory) : ''].filter(Boolean);
  return ` · limit ${parts.join(', ')} (the profile's)`;
});
</script>

<template>
  <div v-if="load" class="row-usage hide-sm" :title="`CPU ${percent(load.cpu)} of one core · memory ${bytes(load.memory)}${capped} (last 10 min in the graph)`" data-testid="row-usage">
    <Sparkline :values="mem" :width="56" :height="18" :min-max="8 * 1024 * 1024" :zero-based="false" color="var(--ok)" />
    <span class="nums tabular">
      <span>{{ bytes(load.memory) }}<span v-if="load.limit?.memory" class="faint" data-testid="row-usage-limit"> / {{ bytes(load.limit.memory) }}</span></span>
      <span class="faint">{{ percent(load.cpu) }}</span>
    </span>
  </div>
  <!-- Its column all the same: the next columns stay where the other rows have them. -->
  <div v-else class="row-usage hide-sm" aria-hidden="true" />
</template>

<style scoped>
.row-usage {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 6px;
  flex: none;
  width: var(--col-usage);
}
.nums {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  font-size: 11px;
  line-height: 1.2;
  min-width: 52px;
}
/* In a narrow group card the usage gives way, in every row and the head
   alike, so the name keeps its room beside pin, state and actions; the
   usage page has it all the same. */
@container members (max-width: 600px) {
  .row-usage {
    display: none;
  }
}
</style>
