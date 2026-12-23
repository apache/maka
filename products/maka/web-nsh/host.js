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

function bytesToBase64(bytes) {
  let binary = '';
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

export async function createHost(player) {
  const onHashChange = () => {
    player.hostEvent('hashChanged', { hash: location.hash || '' });
  };
  let menuOpen = false;
  let backPending = false;
  let pendingUrl = null;
  if (history.state?.sidebarMenu) {
    const { sidebarMenu, ...state } = history.state;
    history.replaceState(state, '');
  }
  const pushMenu = () => history.pushState({ ...history.state, sidebarMenu: true }, '');
  const cycleMenu = (event) => {
    if (event.key !== 'Tab' || !menuOpen) return;
    const trigger = document.querySelector('header [aria-expanded="true"]');
    const menu =
      event.target.closest('nav') ?? document.querySelector('nav:not([aria-hidden="true"])');
    if (!trigger || !menu || (event.target !== trigger && !menu.contains(event.target))) return;
    const last = Array.from(menu.querySelectorAll('[tabindex="0"], input, textarea')).findLast(
      (node) =>
        node.tabIndex >= 0 &&
        !node.disabled &&
        node.getClientRects().length > 0 &&
        getComputedStyle(node).visibility === 'visible',
    );
    if (!last || (event.shiftKey ? event.target !== trigger : event.target !== last)) return;
    event.preventDefault();
    (event.shiftKey ? last : trigger).focus();
  };
  window.addEventListener('keydown', cycleMenu);
  const onPopState = () => {
    if (pendingUrl !== null) {
      history.replaceState(history.state, '', pendingUrl);
      pendingUrl = null;
    }
    if (backPending) {
      backPending = false;
      if (menuOpen) pushMenu();
    } else if (menuOpen && !history.state?.sidebarMenu) {
      menuOpen = false;
      player.hostEvent('sidebarBack', {});
    }
  };
  window.addEventListener('popstate', onPopState);
  const onOnline = () => {
    player.hostEvent('networkOnline', { at: Date.now() });
  };
  const onVisibility = () => {
    if (document.visibilityState === 'visible') {
      player.hostEvent('foreground', { visible: true });
    }
  };
  window.addEventListener('hashchange', onHashChange);
  window.addEventListener('online', onOnline);
  document.addEventListener('visibilitychange', onVisibility);

  return {
    async call(name, args) {
      switch (name) {
        case 'pickFiles': {
          return await new Promise((resolve) => {
            const input = document.createElement('input');
            input.type = 'file';
            input.multiple = args?.multiple !== false;
            input.accept = typeof args?.accept === 'string' ? args.accept : 'image/*,*/*';
            input.style.position = 'fixed';
            input.style.left = '-9999px';
            document.body.appendChild(input);
            const done = async () => {
              const files = [];
              for (const file of Array.from(input.files || [])) {
                const buf = new Uint8Array(await file.arrayBuffer());
                files.push({
                  name: file.name,
                  mimeType: file.type || 'application/octet-stream',
                  bytes: buf.byteLength,
                  dataBase64: bytesToBase64(buf),
                });
              }
              input.remove();
              resolve(files);
            };
            input.addEventListener('change', () => void done(), { once: true });
            input.addEventListener(
              'cancel',
              () => {
                input.remove();
                resolve([]);
              },
              { once: true },
            );
            input.click();
          });
        }
        case 'openBrowser': {
          const url = String(args?.url || '');
          if (/^https?:\/\//i.test(url)) {
            window.open(url, '_blank', 'noopener,noreferrer');
          }
          return true;
        }
        case 'storageGet': {
          const store = args?.session ? sessionStorage : localStorage;
          return store.getItem(String(args?.key || ''));
        }
        case 'storageSet': {
          const store = args?.session ? sessionStorage : localStorage;
          store.setItem(String(args?.key || ''), String(args?.value ?? ''));
          return true;
        }
        case 'storageRemove': {
          const store = args?.session ? sessionStorage : localStorage;
          store.removeItem(String(args?.key || ''));
          return true;
        }
        case 'copyText': {
          const text = String(args?.text ?? '');
          try {
            if (navigator.clipboard?.writeText) {
              await navigator.clipboard.writeText(text);
              return true;
            }
          } catch {
            return false;
          }
          return false;
        }
        case 'serverOrigin':
          return location.origin;
        case 'systemLocale':
          return navigator.language || 'en';
        case 'sidebarMenu':
          if (menuOpen === args.open) return true;
          menuOpen = args.open;
          if (backPending) return true;
          if (menuOpen) pushMenu();
          else if (history.state?.sidebarMenu) {
            backPending = true;
            history.back();
          }
          return true;
        case 'hashGet':
          return location.hash || '';
        case 'hashSet': {
          const next = String(args?.hash ?? '');
          if (location.hash !== next) location.hash = next;
          return true;
        }
        case 'hashReplace': {
          const next = String(args?.hash ?? '');
          const cleanUrl = location.pathname + location.search + next;
          if (typeof history?.replaceState === 'function') {
            if (backPending || menuOpen) pendingUrl = cleanUrl;
            history.replaceState(history.state, '', cleanUrl);
          } else if (location.hash !== next) {
            location.hash = next;
          }
          return true;
        }
        default:
          throw new Error(`unknown web host method: ${name}`);
      }
    },
    post() {},
    dispose() {
      window.removeEventListener('hashchange', onHashChange);
      window.removeEventListener('online', onOnline);
      window.removeEventListener('popstate', onPopState);
      window.removeEventListener('keydown', cycleMenu);
      document.removeEventListener('visibilitychange', onVisibility);
    },
  };
}
