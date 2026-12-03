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
import { Dialog } from '@base-ui/react/dialog';
import { X } from 'lucide-react';
import type { ReactNode } from 'react';

export function ModalDialog(props: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: string;
  closeLabel: string;
  maxWidthClass?: string;
  dismissOnBackdrop?: boolean;
  children: ReactNode;
}) {
  return (
    <Dialog.Root
      open={props.open}
      onOpenChange={props.onOpenChange}
      disablePointerDismissal={props.dismissOnBackdrop === false}
    >
      <Dialog.Portal>
        <Dialog.Backdrop className="fixed inset-0 z-40 bg-scrim transition-opacity" />
        <div className="fixed inset-0 z-50 flex items-center justify-center p-4">
          <Dialog.Popup
            className={`w-full ${props.maxWidthClass ?? 'max-w-md'} rounded-xl border border-line bg-floating p-5 text-ink shadow-dialog outline-none`}
          >
            <div className="mb-4 flex items-center justify-between gap-3">
              <Dialog.Title className="text-[15px] font-semibold tracking-[-0.01em] text-ink">
                {props.title}
              </Dialog.Title>
              <Dialog.Close
                aria-label={props.closeLabel}
                className="inline-flex h-8 w-8 items-center justify-center rounded-lg text-muted transition-colors hover:bg-raised hover:text-ink"
              >
                <X className="h-4 w-4" />
              </Dialog.Close>
            </div>
            {props.children}
          </Dialog.Popup>
        </div>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
