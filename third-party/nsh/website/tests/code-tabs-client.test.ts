import { afterAll, beforeAll, beforeEach, expect, test } from 'bun:test';

type Modifiers = Pick<FakeKeyEvent, 'altKey' | 'ctrlKey' | 'metaKey'>;

class FakeKeyEvent {
  defaultPrevented = false;
  altKey: boolean;
  ctrlKey: boolean;
  metaKey: boolean;

  constructor(
    public key: string,
    modifiers: Partial<Modifiers> = {},
  ) {
    this.altKey = modifiers.altKey ?? false;
    this.ctrlKey = modifiers.ctrlKey ?? false;
    this.metaKey = modifiers.metaKey ?? false;
  }

  preventDefault() {
    this.defaultPrevented = true;
  }
}

class FakeElement {
  tabIndex = -1;
  hidden = false;
  tabs: FakeElement[] = [];
  private attributes = new Map<string, string>();
  private listeners = new Map<string, (event: FakeKeyEvent) => void>();

  constructor(public dataset: Record<string, string> = {}) {}

  addEventListener(type: string, listener: (event: FakeKeyEvent) => void) {
    this.listeners.set(type, listener);
  }

  setAttribute(name: string, value: string) {
    this.attributes.set(name, value);
  }

  getAttribute(name: string) {
    return this.attributes.get(name) ?? null;
  }

  querySelectorAll() {
    return this.tabs;
  }

  getBoundingClientRect() {
    return { top: 0 };
  }

  click() {
    this.listeners.get('click')?.(new FakeKeyEvent(''));
  }

  keydown(event: FakeKeyEvent) {
    this.listeners.get('keydown')?.(event);
  }

  focus() {}
}

class FakeAudioContext {
  state = 'running';
  destination = {};
  createBufferSource() {
    return {
      onended: undefined as (() => void) | undefined,
      connect(node: unknown) {
        return node;
      },
      start() {},
    };
  }
  createGain() {
    return {
      gain: { value: 0 },
      connect(node: unknown) {
        return node;
      },
    };
  }
  close() {
    return Promise.resolve();
  }
}

class FakeOfflineAudioContext {
  constructor() {
    throw new Error('Audio decoding is unavailable in this test');
  }
}

const globals = globalThis as unknown as Record<string, unknown>;
let original: Record<string, unknown>;
let initCodeTabs: () => void;
let group: FakeElement;
let tabs: FakeElement[];
let panels: Map<string, FakeElement>;

beforeAll(async () => {
  original = {
    document: globals.document,
    window: globals.window,
    localStorage: globals.localStorage,
    AudioContext: globals.AudioContext,
    OfflineAudioContext: globals.OfflineAudioContext,
  };
  globals.document = { addEventListener: () => {} };
  globals.AudioContext = FakeAudioContext;
  globals.OfflineAudioContext = FakeOfflineAudioContext;
  (import.meta as unknown as { env: Record<string, string | undefined> }).env.BASE_URL ??= '/';
  ({ initCodeTabs } = await import('../src/lib/code-tabs-client'));
});

beforeEach(() => {
  group = new FakeElement();
  tabs = ['one', 'two', 'three'].map((key) => {
    const tab = new FakeElement({ tab: key });
    tab.setAttribute('aria-controls', `panel-${key}`);
    return tab;
  });
  group.tabs = tabs;
  panels = new Map(tabs.map((tab) => [tab.getAttribute('aria-controls')!, new FakeElement()]));
  selectOnly(0);

  globals.document = {
    addEventListener: () => {},
    querySelectorAll: () => [group],
    getElementById: (id: string) => panels.get(id) ?? null,
  };
  globals.window = { scrollBy: () => {} };
  globals.localStorage = { getItem: () => null, setItem: () => {} };
  initCodeTabs();
});

afterAll(() => {
  globals.document = original.document;
  globals.window = original.window;
  globals.localStorage = original.localStorage;
  globals.AudioContext = original.AudioContext;
  globals.OfflineAudioContext = original.OfflineAudioContext;
});

function selectOnly(selected: number) {
  for (const [index, tab] of tabs.entries()) {
    tab.setAttribute('aria-selected', String(index === selected));
    panels.get(tab.getAttribute('aria-controls')!)!.hidden = index !== selected;
  }
}

function press(tab: FakeElement, key: string, modifiers: Partial<Modifiers> = {}) {
  const event = new FakeKeyEvent(key, modifiers);
  tab.keydown(event);
  return event;
}

function expectSelected(selected: number) {
  expect(tabs.map((tab) => tab.getAttribute('aria-selected'))).toEqual(tabs.map((_, index) => String(index === selected)));
}

test('ArrowLeft with Alt leaves the selected tab unchanged and does not prevent the browser shortcut', () => {
  selectOnly(1);
  const event = press(tabs[1], 'ArrowLeft', { altKey: true });
  expectSelected(1);
  expect(event.defaultPrevented).toBe(false);
});

test('ArrowLeft with Cmd leaves the selected tab unchanged and does not prevent the browser shortcut', () => {
  selectOnly(1);
  const event = press(tabs[1], 'ArrowLeft', { metaKey: true });
  expectSelected(1);
  expect(event.defaultPrevented).toBe(false);
});

test('ArrowLeft with Ctrl leaves the selected tab unchanged and does not prevent the browser shortcut', () => {
  selectOnly(1);
  const event = press(tabs[1], 'ArrowLeft', { ctrlKey: true });
  expectSelected(1);
  expect(event.defaultPrevented).toBe(false);
});

test('ArrowRight alone selects the next tab and wraps around to the first tab', () => {
  press(tabs[0], 'ArrowRight');
  expectSelected(1);
  press(tabs[1], 'ArrowRight');
  expectSelected(2);
  const event = press(tabs[2], 'ArrowRight');
  expectSelected(0);
  expect(event.defaultPrevented).toBe(true);
});

test('ArrowLeft alone selects the previous tab and wraps around to the last tab', () => {
  const event = press(tabs[0], 'ArrowLeft');
  expectSelected(2);
  expect(event.defaultPrevented).toBe(true);
  press(tabs[2], 'ArrowLeft');
  expectSelected(1);
});

test('Home alone selects the first tab', () => {
  selectOnly(2);
  const event = press(tabs[2], 'Home');
  expectSelected(0);
  expect(event.defaultPrevented).toBe(true);
});

test('End alone selects the last tab', () => {
  const event = press(tabs[0], 'End');
  expectSelected(2);
  expect(event.defaultPrevented).toBe(true);
});
