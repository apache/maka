import { afterAll, beforeAll, beforeEach, expect, test } from 'bun:test';

// A demo panel's Mobile / Desktop switch is a radio group where only the chosen
// button is a Tab stop, so ArrowLeft and ArrowRight must move the choice and
// focus between the buttons just as the site's other radio groups do.

type Listener = (event: unknown) => void;

class FakeTarget {
  private listeners = new Map<string, Listener[]>();
  addEventListener(type: string, handler: Listener) {
    const list = this.listeners.get(type) ?? [];
    list.push(handler);
    this.listeners.set(type, list);
  }
  dispatchEvent(event: { type: string }) {
    for (const handler of this.listeners.get(event.type) ?? []) handler(event);
    return true;
  }
}

let focused: FakeTarget | null = null;

class FakeButton extends FakeTarget {
  dataset: { demoLayout: 'mobile' | 'desktop' };
  tabIndex: number;
  private attrs = new Map<string, string>();
  constructor(layout: 'mobile' | 'desktop', checked: boolean) {
    super();
    this.dataset = { demoLayout: layout };
    this.tabIndex = checked ? 0 : -1;
    this.attrs.set('aria-checked', String(checked));
  }
  setAttribute(name: string, value: string) {
    this.attrs.set(name, value);
  }
  getAttribute(name: string) {
    return this.attrs.get(name) ?? null;
  }
  focus() {
    focused = this;
  }
}

class FakePhone {
  dataset = { layout: 'mobile' };
  style = {
    props: new Map<string, string>(),
    setProperty(name: string, value: string) {
      this.props.set(name, value);
    },
  };
}

class FakeDemo extends FakeTarget {
  dataset = { layout: 'mobile' };
  phone = new FakePhone();
  stage = { clientWidth: 800 };
  mobile = new FakeButton('mobile', true);
  desktop = new FakeButton('desktop', false);
  querySelector(selector: string) {
    if (selector === '.phone') return this.phone;
    if (selector === '.demo__stage') return this.stage;
    return null;
  }
  querySelectorAll(selector: string) {
    if (selector === '[data-demo-layout]') return [this.mobile, this.desktop];
    return [];
  }
}

class FakeTab extends FakeTarget {
  dataset: { demoView: 'preview' | 'source' };
  tabIndex: number;
  private attrs = new Map<string, string>();
  constructor(view: 'preview' | 'source', selected: boolean) {
    super();
    this.dataset = { demoView: view };
    this.tabIndex = selected ? 0 : -1;
    this.attrs.set('aria-selected', String(selected));
    this.attrs.set('aria-controls', `demo-${view}`);
  }
  setAttribute(name: string, value: string) {
    this.attrs.set(name, value);
  }
  getAttribute(name: string) {
    return this.attrs.get(name) ?? null;
  }
  focus() {
    focused = this;
  }
}

class FakeViewDemo extends FakeTarget {
  dataset: { view: 'preview' | 'source' };
  preview: FakeTab;
  source: FakeTab;
  constructor(view: 'preview' | 'source' = 'preview') {
    super();
    this.dataset = { view };
    this.preview = new FakeTab('preview', view === 'preview');
    this.source = new FakeTab('source', view === 'source');
  }
  querySelectorAll(selector: string) {
    if (selector === '[data-demo-view]') return [this.preview, this.source];
    return [];
  }
}

class FakePanel {
  active = true;
  toggleAttribute(name: string, force?: boolean) {
    if (name === 'data-active' && force !== undefined) this.active = force;
  }
}

function makeRoot(demos: FakeDemo[], views: FakeViewDemo[] = []) {
  return {
    querySelectorAll(selector: string) {
      if (selector === '.demo[data-layout]') return demos;
      if (selector === '.demo[data-view]') return views;
      return [];
    },
  } as unknown as ParentNode;
}

function keydown(button: FakeTarget, key: string, modifiers = {}) {
  let defaultPrevented = false;
  button.dispatchEvent({
    type: 'keydown',
    key,
    ...modifiers,
    preventDefault() {
      defaultPrevented = true;
    },
  });
  return defaultPrevented;
}

function click(button: FakeButton) {
  button.dispatchEvent({ type: 'click' });
}

class FakeObserver {
  observe() {}
}

const storage = new Map<string, string>();
const fakeStorage = {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => void storage.set(key, value),
  removeItem: (key: string) => void storage.delete(key),
  clear: () => storage.clear(),
};

const panels = new Map<string, FakePanel>();

const globals = globalThis as unknown as Record<string, unknown>;
let original: Record<string, unknown>;
let initDemos: (root?: ParentNode) => void;

beforeAll(async () => {
  original = {
    document: globals.document,
    MutationObserver: globals.MutationObserver,
    ResizeObserver: globals.ResizeObserver,
    getComputedStyle: globals.getComputedStyle,
    localStorage: globals.localStorage,
  };
  globals.document = {
    documentElement: { classList: { contains: () => false } },
    addEventListener() {},
    getElementById: (id: string) => panels.get(id) ?? null,
  };
  globals.MutationObserver = FakeObserver;
  globals.ResizeObserver = FakeObserver;
  globals.getComputedStyle = () => ({ paddingLeft: '0px' });
  globals.localStorage = fakeStorage;
  // `site.ts` reads Astro's base from `import.meta.env`; bun test has none.
  (import.meta as unknown as { env: Record<string, string | undefined> }).env.BASE_URL ??= '/';
  ({ initDemos } = await import('../src/lib/demo-client'));
});

afterAll(() => {
  for (const [key, value] of Object.entries(original)) {
    if (value === undefined) delete globals[key];
    else globals[key] = value;
  }
});

beforeEach(() => {
  storage.clear();
  focused = null;
  panels.clear();
  panels.set('demo-preview', new FakePanel());
  panels.set('demo-source', new FakePanel());
});

test('ArrowRight on Mobile chooses Desktop, moves aria-checked and tabIndex, focuses it, and prevents default', () => {
  const demo = new FakeDemo();
  initDemos(makeRoot([demo]));

  const prevented = keydown(demo.mobile, 'ArrowRight');

  expect(prevented).toBe(true);
  expect(demo.dataset.layout).toBe('desktop');
  expect(demo.phone.dataset.layout).toBe('desktop');
  expect(demo.mobile.getAttribute('aria-checked')).toBe('false');
  expect(demo.mobile.tabIndex).toBe(-1);
  expect(demo.desktop.getAttribute('aria-checked')).toBe('true');
  expect(demo.desktop.tabIndex).toBe(0);
  expect(focused).toBe(demo.desktop);
});

test('ArrowRight on the last button wraps to the first, and ArrowLeft on the first wraps to the last', () => {
  const demo = new FakeDemo();
  initDemos(makeRoot([demo]));

  expect(keydown(demo.mobile, 'ArrowLeft')).toBe(true);
  expect(demo.dataset.layout).toBe('desktop');
  expect(demo.desktop.getAttribute('aria-checked')).toBe('true');
  expect(demo.desktop.tabIndex).toBe(0);
  expect(demo.mobile.getAttribute('aria-checked')).toBe('false');
  expect(demo.mobile.tabIndex).toBe(-1);
  expect(focused).toBe(demo.desktop);

  expect(keydown(demo.desktop, 'ArrowRight')).toBe(true);
  expect(demo.dataset.layout).toBe('mobile');
  expect(demo.mobile.getAttribute('aria-checked')).toBe('true');
  expect(demo.mobile.tabIndex).toBe(0);
  expect(demo.desktop.getAttribute('aria-checked')).toBe('false');
  expect(demo.desktop.tabIndex).toBe(-1);
  expect(focused).toBe(demo.mobile);
});

test('an arrow choice is remembered in localStorage and the other demos on the page follow', () => {
  const first = new FakeDemo();
  const second = new FakeDemo();
  initDemos(makeRoot([first, second]));

  keydown(first.mobile, 'ArrowRight');

  expect(storage.get('nsh-demo-layout')).toBe('desktop');
  expect(second.dataset.layout).toBe('desktop');
  expect(second.phone.dataset.layout).toBe('desktop');
  expect(second.desktop.getAttribute('aria-checked')).toBe('true');
  expect(second.desktop.tabIndex).toBe(0);
  expect(second.mobile.getAttribute('aria-checked')).toBe('false');
  expect(second.mobile.tabIndex).toBe(-1);

  const later = new FakeDemo();
  initDemos(makeRoot([later]));
  expect(later.dataset.layout).toBe('desktop');
  expect(later.desktop.getAttribute('aria-checked')).toBe('true');
  expect(later.desktop.tabIndex).toBe(0);
});

test('another key changes nothing and keeps its default action', () => {
  const demo = new FakeDemo();
  initDemos(makeRoot([demo]));
  focused = demo.mobile;

  for (const key of ['a', 'Tab']) {
    expect(keydown(demo.mobile, key)).toBe(false);
    expect(demo.dataset.layout).toBe('mobile');
    expect(demo.mobile.getAttribute('aria-checked')).toBe('true');
    expect(demo.mobile.tabIndex).toBe(0);
    expect(demo.desktop.getAttribute('aria-checked')).toBe('false');
    expect(demo.desktop.tabIndex).toBe(-1);
    expect(focused).toBe(demo.mobile);
    expect(storage.get('nsh-demo-layout')).toBeUndefined();
  }
});

test('an arrow with Alt, Ctrl or Cmd is left to the browser', () => {
  const demo = new FakeDemo();
  initDemos(makeRoot([demo]));

  for (const modifier of ['altKey', 'ctrlKey', 'metaKey']) {
    expect(keydown(demo.mobile, 'ArrowRight', { [modifier]: true })).toBe(false);
    expect(demo.dataset.layout).toBe('mobile');
  }
});

test('a click still chooses a layout', () => {
  const first = new FakeDemo();
  const second = new FakeDemo();
  initDemos(makeRoot([first, second]));

  click(first.desktop);

  expect(first.dataset.layout).toBe('desktop');
  expect(first.phone.dataset.layout).toBe('desktop');
  expect(first.desktop.getAttribute('aria-checked')).toBe('true');
  expect(first.desktop.tabIndex).toBe(0);
  expect(first.mobile.getAttribute('aria-checked')).toBe('false');
  expect(first.mobile.tabIndex).toBe(-1);
  expect(storage.get('nsh-demo-layout')).toBe('desktop');
  expect(second.dataset.layout).toBe('desktop');
});

test('an arrow with Alt, Ctrl or Cmd leaves the selected tab as it is and keeps its default action', () => {
  const demo = new FakeViewDemo();
  initDemos(makeRoot([], [demo]));

  for (const key of ['ArrowLeft', 'ArrowRight']) {
    for (const modifier of ['altKey', 'ctrlKey', 'metaKey']) {
      expect(keydown(demo.preview, key, { [modifier]: true })).toBe(false);
      expect(demo.dataset.view).toBe('preview');
      expect(demo.preview.getAttribute('aria-selected')).toBe('true');
      expect(demo.preview.tabIndex).toBe(0);
      expect(demo.source.getAttribute('aria-selected')).toBe('false');
      expect(demo.source.tabIndex).toBe(-1);
      expect(focused).toBeNull();
    }
  }
});

test('ArrowRight alone selects and focuses the next tab, wrapping from the last to the first', () => {
  const demo = new FakeViewDemo();
  initDemos(makeRoot([], [demo]));

  expect(keydown(demo.preview, 'ArrowRight')).toBe(true);
  expect(demo.dataset.view).toBe('source');
  expect(demo.source.getAttribute('aria-selected')).toBe('true');
  expect(demo.source.tabIndex).toBe(0);
  expect(demo.preview.getAttribute('aria-selected')).toBe('false');
  expect(demo.preview.tabIndex).toBe(-1);
  expect(focused).toBe(demo.source);
  expect(panels.get('demo-source')!.active).toBe(true);
  expect(panels.get('demo-preview')!.active).toBe(false);

  expect(keydown(demo.source, 'ArrowRight')).toBe(true);
  expect(demo.dataset.view).toBe('preview');
  expect(demo.preview.getAttribute('aria-selected')).toBe('true');
  expect(demo.preview.tabIndex).toBe(0);
  expect(demo.source.getAttribute('aria-selected')).toBe('false');
  expect(demo.source.tabIndex).toBe(-1);
  expect(focused).toBe(demo.preview);
});

test('ArrowLeft alone selects and focuses the previous tab, wrapping from the first to the last', () => {
  const demo = new FakeViewDemo();
  initDemos(makeRoot([], [demo]));

  expect(keydown(demo.preview, 'ArrowLeft')).toBe(true);
  expect(demo.dataset.view).toBe('source');
  expect(demo.source.getAttribute('aria-selected')).toBe('true');
  expect(demo.source.tabIndex).toBe(0);
  expect(demo.preview.getAttribute('aria-selected')).toBe('false');
  expect(demo.preview.tabIndex).toBe(-1);
  expect(focused).toBe(demo.source);

  expect(keydown(demo.source, 'ArrowLeft')).toBe(true);
  expect(demo.dataset.view).toBe('preview');
  expect(demo.preview.getAttribute('aria-selected')).toBe('true');
  expect(demo.preview.tabIndex).toBe(0);
  expect(demo.source.getAttribute('aria-selected')).toBe('false');
  expect(demo.source.tabIndex).toBe(-1);
  expect(focused).toBe(demo.preview);
});
