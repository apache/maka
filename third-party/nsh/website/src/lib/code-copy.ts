// The copy button on a code block (`.doc-code-copy`).
import { playSound } from './sound';

const copyIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/></svg>';
const checkIcon = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m5 12 4 4L19 6"/></svg>';

/** Adds the button to `pre`; it copies `text()`, by default what the block shows. */
export function addCopyButton(pre: HTMLPreElement, text?: () => Promise<string>) {
  const code = pre.querySelector('code');
  if (!code) return;
  const isZh = document.documentElement.lang === 'zh-CN';
  const copyLabel = isZh ? '复制代码' : 'Copy code';
  const copiedLabel = isZh ? '已复制' : 'Copied';
  const failedLabel = isZh ? '复制失败' : 'Copy failed';
  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'doc-code-copy';
  button.setAttribute('aria-label', copyLabel);
  button.innerHTML = copyIcon;
  let timer: ReturnType<typeof setTimeout> | undefined;
  /** Says for a moment how it went. */
  const show = (state: 'copied' | 'failed', label: string, content: string) => {
    clearTimeout(timer);
    delete button.dataset.copied;
    delete button.dataset.failed;
    button.dataset[state] = '';
    button.setAttribute('aria-label', label);
    button.innerHTML = content;
    timer = setTimeout(() => {
      delete button.dataset[state];
      button.setAttribute('aria-label', copyLabel);
      button.innerHTML = copyIcon;
    }, 1600);
  };
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(text ? await text() : (code.textContent ?? ''));
      playSound('success', 0.3);
      show('copied', copiedLabel, checkIcon);
    } catch {
      // No permission, or `text()` did not come.
      show('failed', failedLabel, failedLabel);
    }
  });
  // A demo's code fades at its edges, and that mask would hide a button in the bar above it.
  (pre.closest('.demo--source-only') ?? pre).append(button);
}
