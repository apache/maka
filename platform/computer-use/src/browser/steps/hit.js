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

function hit(point) {
  let el = point ? document.elementFromPoint(...point) : document.activeElement;
  while (el?.shadowRoot) {
    const child = point ? el.shadowRoot.elementFromPoint(...point) : el.shadowRoot.activeElement;
    if (!child || child === el) break;
    el = child;
  }
  const node = el?.closest('button,input,textarea,select,a,[role],[contenteditable]') || el;
  if (!node) return null;
  const role = node.getAttribute('role') || node.localName;
  const secure = node.matches(
    'input[type=password],[autocomplete=current-password],[autocomplete=new-password],[autocomplete=one-time-code]',
  );
  const label =
    node.getAttribute('aria-label') ||
    node.title ||
    (node.matches('button,[role=button],[role=menuitem]')
      ? node.textContent
      : node.matches('input[type=submit],input[type=button]')
        ? node.value
        : '');
  return {
    role,
    name: secure ? '' : label.trim(),
    secure,
    anchor: [window.screenX + window.outerWidth / 2, window.screenY + window.outerHeight / 2],
  };
}
