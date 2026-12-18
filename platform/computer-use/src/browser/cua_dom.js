/*
 * Licensed to the Apache Software Foundation (ASF) under one
 * or more contributor license agreements.  See the NOTICE file
 * distributed with this work for additional information
 * regarding copyright ownership.  The ASF licenses this file
 * to you under the Apache License, Version 2.0 (the
 * "License"); you may not use this file except in compliance
 * with the License.  You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing,
 * software distributed under the License is distributed on an
 * "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
 * KIND, either express or implied.  See the License for the
 * specific language governing permissions and limitations
 * under the License.
 */

function visibleDom(request, protectedInput) {
  const view = window.visualViewport;
  const viewport = view
    ? [view.offsetLeft, view.offsetTop, view.offsetLeft + view.width, view.offsetTop + view.height]
    : [0, 0, window.innerWidth, window.innerHeight];
  const clip = request.clip
    ? [
        Math.max(viewport[0], request.clip[0]),
        Math.max(viewport[1], request.clip[1]),
        Math.min(viewport[2], request.clip[2]),
        Math.min(viewport[3], request.clip[3]),
      ]
    : viewport;
  const items = [];
  const frames = [];
  const tags = new Set([
    'a',
    'button',
    'details',
    'input',
    'option',
    'select',
    'summary',
    'textarea',
  ]);
  const roles = new Set([
    'button',
    'checkbox',
    'combobox',
    'link',
    'menuitem',
    'option',
    'radio',
    'slider',
    'spinbutton',
    'switch',
    'tab',
    'textbox',
  ]);
  const omitted = new Set(['noscript', 'script', 'style', 'template']);
  const name = (element) => (element.localName || element.nodeName || '').toLowerCase();
  const space = (text) => text.replace(/\s+/g, ' ').trim();
  const rectangle = (element) => {
    const style = window.getComputedStyle(element);
    if (
      style.visibility !== 'visible' ||
      style.display === 'none' ||
      style.pointerEvents === 'none' ||
      Number(style.opacity) <= 0.01
    )
      return;
    for (const rect of element.getClientRects())
      if (
        rect.width > 0 &&
        rect.height > 0 &&
        rect.right > clip[0] &&
        rect.left < clip[2] &&
        rect.bottom > clip[1] &&
        rect.top < clip[3]
      )
        return [rect.left, rect.top, rect.right, rect.bottom];
  };
  const text = (root, skip) => {
    const words = [];
    const pending = [root];
    let count = 0;
    while (pending.length && count < 160) {
      const node = pending.pop();
      if (node.nodeType === 3) {
        const word = space(node.nodeValue || '');
        if (word) {
          words.push(word);
          count += word.length + 1;
        }
      } else if (
        node.nodeType !== 1 ||
        (node !== skip && !omitted.has(name(node)) && !protectedInput(node))
      ) {
        const children = [...(node.childNodes || []), ...(node.shadowRoot?.childNodes || [])];
        pending.push(...children.reverse());
      }
    }
    return space(words.join(' ')).slice(0, 160);
  };
  const interactive = (element) => {
    const tag = name(element);
    if (
      element.getAttribute('aria-hidden') === 'true' ||
      element.hasAttribute('hidden') ||
      (tag === 'input' && element.getAttribute('type') === 'hidden')
    )
      return false;
    const editable = element.getAttribute('contenteditable');
    return (
      tags.has(tag) ||
      (editable !== null && editable.toLowerCase() !== 'false') ||
      element.hasAttribute('href') ||
      element.hasAttribute('onclick') ||
      roles.has((element.getAttribute('role') || '').trim().toLowerCase()) ||
      Number(element.getAttribute('tabindex') ?? -1) >= 0
    );
  };
  let characters = 0;
  let order = 0;
  let full = false;
  const pending = document.documentElement ? [document.documentElement] : [];
  while (pending.length && !full && items.length < request.maxElements) {
    const element = pending.pop();
    const ordinal = order++;
    if (element.nodeType !== 1) continue;
    // The provider's UI is outside page content; its exact roots are passed by
    // the admitted host rather than a page-controlled broad selector.
    if (request.overlayRootIds?.includes(element.id)) continue;
    const tag = name(element);
    if (tag === 'iframe' || tag === 'frame') {
      const bounds = rectangle(element);
      if (bounds && frames.length < request.maxElements)
        frames.push({
          order: ordinal,
          element,
          rect: [
            bounds[0] + element.clientLeft,
            bounds[1] + element.clientTop,
            bounds[2] - element.clientLeft,
            bounds[3] - element.clientTop,
          ],
          size: [
            element.clientWidth > 0 ? element.clientWidth : bounds[2] - bounds[0],
            element.clientHeight > 0 ? element.clientHeight : bounds[3] - bounds[1],
          ],
        });
    }
    const rect = interactive(element) && rectangle(element);
    if (rect) {
      const inputType = tag === 'input' ? (element.getAttribute('type') || '').toLowerCase() : '';
      const role =
        element.getAttribute('role') ||
        (tag === 'a' ? 'link' : inputType === 'file' ? 'file' : tag);
      const labelText = () =>
        element.labels?.length
          ? space(Array.from(element.labels, (label) => text(label, element)).join(' ')).slice(
              0,
              160,
            )
          : '';
      const description =
        element.getAttribute('aria-label') ||
        (tag !== 'button' && labelText()) ||
        (!protectedInput(element) && text(element)) ||
        labelText() ||
        element.getAttribute('placeholder') ||
        element.getAttribute('title') ||
        element.getAttribute('alt') ||
        (inputType === 'file' ? space(element.getAttribute('accept') || '') : '') ||
        '';
      const length = role.length + description.length;
      if (characters + length > request.maxChars) full = true;
      else {
        const point = [
          (Math.max(rect[0], clip[0]) + Math.min(rect[2], clip[2])) / 2,
          (Math.max(rect[1], clip[1]) + Math.min(rect[3], clip[3])) / 2,
        ];
        const row = {
          element,
          role,
          name: description,
          point,
          order: ordinal,
          bounds: [
            Math.round(rect[0]),
            Math.round(rect[1]),
            Math.round(rect[2] - rect[0]),
            Math.round(rect[3] - rect[1]),
          ],
        };
        if (document.activeElement === element) row.focused = true;
        if (inputType === 'checkbox' || inputType === 'radio') {
          row.checked = Boolean(element.checked);
        } else if (element.hasAttribute('aria-checked')) {
          const ac = element.getAttribute('aria-checked');
          if (ac === 'true' || ac === 'false') row.checked = ac === 'true';
        } else if (
          !protectedInput(element) &&
          (tag === 'input' || tag === 'textarea' || tag === 'select')
        ) {
          const val = String(element.value ?? '').trim();
          if (val) row.value = val.slice(0, 120);
        }
        items.push(row);
        characters += length;
      }
    }
    // Open shadow content precedes light children, matching the visible walk.
    const children = [...(element.shadowRoot?.children || []), ...(element.children || [])];
    pending.push(...children.reverse());
  }
  return { viewport, clip, items, frames };
}
