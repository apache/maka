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

function isProtectedInput(element) {
  const tag = element.nodeName;
  if (typeof tag !== 'string' || tag.toLowerCase() !== 'input') return false;
  if ((element.getAttribute('type') ?? '').toLowerCase() === 'hidden') return true;
  const attributes = ['type', 'autocomplete', 'id', 'name', 'placeholder', 'aria-label', 'title'];
  const text = attributes
    .map((name) => element.getAttribute(name) ?? '')
    .join(' ')
    .toLowerCase();
  const separators = ['', '-', '_', ' '];
  const terms = ['password', 'passcode', 'passwd', 'phone', 'mobile'];
  for (const separator of separators) {
    terms.push('user' + separator + 'name', 'e' + separator + 'mail');
    for (const next of separators) terms.push('one' + separator + 'time' + next + 'code');
  }
  return (
    terms.some((term) => text.includes(term)) ||
    text.split(/\W+/).some((word) => ['otp', '2fa', 'mfa', 'tel'].includes(word))
  );
}
