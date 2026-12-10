import { afterAll, beforeAll, expect, test } from 'bun:test';
import { mountSelect } from '../src/lib/ui/select';

type Listener = (event: unknown) => void;

class FakeElement {
  id = '';
  hidden = false;
  offsetHeight = 120;
  textContent = '';
  dataset: Record<string, string | undefined> = {};
  private readonly attributes = new Map<string, string>();
  private readonly listeners = new Map<string, Listener[]>();
  private readonly selectors = new Map<string, FakeElement>();
  private readonly lists = new Map<string, FakeElement[]>();

  addEventListener(type: string, listener: Listener) {
    const handlers = this.listeners.get(type) ?? [];
    handlers.push(listener);
    this.listeners.set(type, handlers);
  }

  dispatch(type: string, event: unknown = {}) {
    for (const handler of this.listeners.get(type) ?? []) handler(event);
  }

  setAttribute(name: string, value: string) {
    this.attributes.set(name, value);
  }

  hasAttribute(name: string) {
    return this.attributes.has(name);
  }

  toggleAttribute(name: string, force?: boolean) {
    const on = force ?? !this.attributes.has(name);
    if (on) this.attributes.set(name, '');
    else this.attributes.delete(name);
    return on;
  }

  setQuery(selector: string, element: FakeElement) {
    this.selectors.set(selector, element);
  }

  setQueryAll(selector: string, elements: FakeElement[]) {
    this.lists.set(selector, elements);
  }

  querySelector(selector: string) {
    return this.selectors.get(selector) ?? null;
  }

  querySelectorAll(selector: string) {
    return this.lists.get(selector) ?? [];
  }

  getBoundingClientRect() {
    return { top: 0, bottom: 32 };
  }

  focus() {}
  scrollIntoView() {}
  contains(node: unknown) {
    return node != null;
  }
}

const globals = globalThis as unknown as Record<string, unknown>;
let original: { document: unknown; window: unknown; now: () => number };
let now = 1000;

beforeAll(() => {
  original = { document: globals.document, window: globals.window, now: performance.now };
  globals.document = { addEventListener: () => {} };
  globals.window = { innerHeight: 800 };
  performance.now = () => now;
});

afterAll(() => {
  globals.document = original.document;
  globals.window = original.window;
  performance.now = original.now;
});

const OPTIONS = ['counter.tsx', 'guide-canvas.tsx', 'guide-forms.tsx', 'guide-lists.tsx'];

function openSelect(options = OPTIONS) {
  now = 1000;
  const root = new FakeElement();
  root.dataset.value = options[0];

  const trigger = new FakeElement();
  const value = new FakeElement();
  value.textContent = options[0];
  const content = new FakeElement();
  content.hidden = true;

  const items = options.map((label, i) => {
    const item = new FakeElement();
    item.id = `select-option-${i}`;
    item.dataset.value = label;
    const text = new FakeElement();
    text.textContent = label;
    item.setQuery('[data-slot="select-item-text"]', text);
    return item;
  });

  content.setQueryAll('[data-slot="select-item"]', items);
  root.setQuery('[data-slot="select-trigger"]', trigger);
  root.setQuery('[data-slot="select-content"]', content);
  root.setQuery('[data-slot="select-value"]', value);

  mountSelect(root as unknown as HTMLElement);
  trigger.dispatch('click');

  const press = (key: string, advanceMs = 100) => {
    now += advanceMs;
    content.dispatch('keydown', { key, ctrlKey: false, metaKey: false, altKey: false, preventDefault() {} });
  };

  const highlighted = () => {
    const matches = items.filter((item) => item.hasAttribute('data-highlighted'));
    expect(matches).toHaveLength(1);
    return matches[0].dataset.value;
  };

  return { press, highlighted, trigger, content };
}

function pressTriggerAsSafari(trigger: FakeElement, content: FakeElement) {
  let prevented = false;
  trigger.dispatch('mousedown', {
    preventDefault() {
      prevented = true;
    },
  });
  if (!prevented) content.dispatch('focusout', { relatedTarget: null });
  trigger.dispatch('click');
  return prevented;
}

test('pressing the same letter repeatedly steps through matching options and wraps around', () => {
  const { press, highlighted } = openSelect();
  expect(highlighted()).toBe('counter.tsx');

  press('g');
  expect(highlighted()).toBe('guide-canvas.tsx');

  press('g');
  expect(highlighted()).toBe('guide-forms.tsx');

  press('g');
  expect(highlighted()).toBe('guide-lists.tsx');

  press('g');
  expect(highlighted()).toBe('guide-canvas.tsx');
});

test('pressing the same letter with mixed case steps through matching options and wraps around', () => {
  const { press, highlighted } = openSelect();

  press('G');
  expect(highlighted()).toBe('guide-canvas.tsx');

  press('g');
  expect(highlighted()).toBe('guide-forms.tsx');

  press('g');
  expect(highlighted()).toBe('guide-lists.tsx');

  press('g');
  expect(highlighted()).toBe('guide-canvas.tsx');
});

test('typing different letters quickly searches for the whole prefix', () => {
  const { press, highlighted } = openSelect();

  for (const key of 'guide-l') press(key);
  expect(highlighted()).toBe('guide-lists.tsx');
});

test('pressing the same letter again after more than 600 ms moves to the next match', () => {
  const { press, highlighted } = openSelect();

  press('g');
  expect(highlighted()).toBe('guide-canvas.tsx');

  press('g', 601);
  expect(highlighted()).toBe('guide-forms.tsx');
});

test('pressing a letter that no option starts with leaves the highlight unchanged', () => {
  const { press, highlighted } = openSelect();

  press('g');
  expect(highlighted()).toBe('guide-canvas.tsx');

  press('z', 601);
  expect(highlighted()).toBe('guide-canvas.tsx');
});

test('a press on the trigger of an open Select, as Safari reports it, leaves the list closed', () => {
  const { trigger, content } = openSelect();

  pressTriggerAsSafari(trigger, content);

  expect(content.hidden).toBe(true);
});

test('focusout with no related target closes an open list even without a press on the trigger', () => {
  const { content } = openSelect();

  content.dispatch('focusout', { relatedTarget: null });

  expect(content.hidden).toBe(true);
});

test('a mousedown on the trigger of a closed Select is not prevented', () => {
  const { trigger, content } = openSelect();
  trigger.dispatch('click');
  expect(content.hidden).toBe(true);

  const prevented = pressTriggerAsSafari(trigger, content);

  expect(prevented).toBe(false);
});
