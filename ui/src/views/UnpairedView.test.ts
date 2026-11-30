// The page of a browser that is not paired. `devstack ui` pairs the browser
// it opens, the installed app first: a second browser needs its own way.
import { describe, expect, it } from 'vitest';
import { createApp } from 'vue';
import { createPinia } from 'pinia';
import UnpairedView from './UnpairedView.vue';

describe('UnpairedView', () => {
  it('names how to pair this browser when devstack opens another one', () => {
    const el = document.createElement('div');
    createApp(UnpairedView).use(createPinia()).mount(el);
    const text = el.textContent ?? '';
    expect(text).toContain('devstack ui');
    expect(text).toContain('devstack ui --print');
    expect(text).toContain('--browser');
  });
});
