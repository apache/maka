<!--
  Licensed to the Apache Software Foundation (ASF) under one
  or more contributor license agreements.  See the NOTICE file
  distributed with this work for additional information
  regarding copyright ownership.  The ASF licenses this file
  to you under the Apache License, Version 2.0 (the
  "License"); you may not use this file except in compliance
  with the License.  You may obtain a copy of the License at

      http://www.apache.org/licenses/LICENSE-2.0

  Unless required by applicable law or agreed to in writing,
  software distributed under the License is distributed on an
  "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY
  KIND, either express or implied.  See the License for the
  specific language governing permissions and limitations
  under the License.
-->

# iOS conversations

Follow the iOS section of the repository design specification. Keep the transcript
readable while addressing people, revisiting a turn or changing a Room. Keep the
floating context switcher above the transcript and reserve its measured height for
jumps. Room pins take a separate lane below it, never an overlay. Use the
shell's SF type scale, 16 pt page inset, inset groups, opaque message actions and
44 pt minimum touch targets. Pair sender colors with names and role labels.

The conversation controller owns Host state and the per-conversation draft. The page
owns list navigation and sheet presentation. A held press and a visible menu offer
the same message commands. Keep the system back gesture free; picking a mention
replaces the range at the caret without submitting. Use system keyboard activation
and dismissal, and return to the composer for replies.

Keep the Room’s New messages line with the first incoming row of the visit, not
with the live read cursor. Opening uses native list positioning with context above
the row, without animation. A drag, a specific jump or a return to latest wins.
Read position is shared with other clients of the same Host identity. This visit is
read-only: native visibility alone cannot prove a row behind a system menu was read.
A watch replay, app activation or list layout must not clear desktop unread state.

## Motion inventory

| Change | Motion and Reduce Motion |
| --- | --- |
| Tabs and running chats | Keep all three native tab labels visible while browsing. Omit the single running shortcut when the same chat is already in the displayed Running section. Keep the switcher for multiple chats. UIKit owns selection, push, interactive pop and cancellation, and the transcript’s scroll edge on Liquid Glass. |
| File and diff selection | VoiceOver uses the same checkmarks, range highlight and quote bar as taps and keyboard. Update in place without extra motion, including with Reduce Motion. UIKit owns context menu transitions. |
| Chat drags | UIKit owns lift, cancellation, drop and Reduce Motion. Drag from the reply header, not selectable text. In the file browser, long press opens the file menu without navigating. Keep selections across folders and return to chat only after quoting. Keep menu, tap and share actions available. |
| Running chat actions | A single chat opens directly. For multiple chats, the body opens a native, expandable sheet from the pill; the trailing button opens the first chat. Use native dismissal or Close, with system reduced motion. Press feedback without a glass overlay; update the status, count and rows in place. |
| Baka reconnect and computer switch | Keep the native menu and fixed title slots. Show a selected computer’s known offline/error state and an explicit retry immediately. For transient changes, after 300ms, dim the avatar (200ms), crossfade the subtitle (150ms), breathe the dot (1.4s) and cold avatar (1.6s). Hold feedback for 500ms across page replacement, never gate chat. Confirm once (250ms, settle after 800ms); fade in cold content (200ms). Reduce Motion swaps labels immediately and uses a static dim avatar and ring, no bounce. |
| New Chat mode, menus, details and turn sheets, dismissal and keyboard | Native selection and presentation; respect system settings. No custom drag or hover. |
| Chat, Room and Goal forms | Keep both actions above the keyboard. Reflow the title and workspace help in place as text grows; update busy labels and availability without moving focus. Use the shared button press and release; Reduce Motion skips scale and transitions. UIKit owns swipe dismissal and discard alerts. |
| Row, reaction and banner presses | Immediate pressed fill; selected checkmarks and counts update in place in both modes. |
| Pin collapse, reply preview and mention suggestions | Reflow in place without moving focus; no entrance replay as the query changes. |
| Quote selection | Keep the inline quote action for pointer and keyboard selections, which do not open the touch edit menu. Keep whole-reply commands in the reply menu. Keep the selection in place while the existing quote tray updates immediately, without moving focus. |
| Quote comments | UIKit presents and dismisses the existing sheet; cancellation leaves the draft unchanged. The quote tray updates in place, including under Reduce Motion. |
| Select messages | A two-finger vertical stroke adds crossed, eligible messages to the current selection. Check rows during the first stroke as well as subsequent strokes. Cancelling a new stroke discards the selection it started. Do not start a stroke during search. Keep the Select messages menu and labeled checkboxes as the non-gesture path. |
| Swipe to reply | A left pan moves the message and reveals local time at the touch height, even when quoting is unavailable. For eligible replies, reveal the arrow near 80 pt and tick once at that mark. Scale the arrow with the drag unless Reduce Motion is on. Release past that mark to quote or reply; retreat or cancel to dismiss. Spring home, or reset immediately under Reduce Motion. |
| Pin, reply and turn jumps | Native list scroll; instant under Reduce Motion or on window replacement. |
| Catalog search | UIKit reveals stacked search on pull and owns focus, dismissal and Reduce Motion. Show computer and project scope through the existing controls, leaving the search field available for text. Keep mirror search explicit and separate. |
| Chat search | Replace the context pill in place, focus the field and use native keyboard dismissal. Keep one row visible above the keyboard by hiding the dock in place when needed. Update the count and row outline without animation. Scroll to a selected result natively, instantly under Reduce Motion; keep the reading position as history arrives. |
| Roster activity, errors and arriving history | Keep text and status in place; never animate recycled cells or replay live changes. |
| Queued message editing | A held message’s Edit action and the queue row’s Edit button open the same sheet. Hand keyboard focus from the composer to the multiline editor; Return inserts a line, never sends. Keep Save and Cancel visible, block composer shortcuts and interactive dismissal, and preserve the draft on conflict. Cancel or a successful save ends editing without reopening the keyboard. Use system keyboard motion and the existing sheet presentation; pressed fills, busy states and conflicts update in place, also under Reduce Motion. |
| Outgoing messages | A neutral pending bubble rises into the composer dock using the normal entrance. On a matching confirmed history row, shared bounds move and crossfade to the transcript in 340 ms; if either end is offscreen, reveal the row in place. Failure and uncertain states stay in the dock, with a native menu on the warning. Under Reduce Motion both transitions are immediate. |
| Chat suggestions and history | Fade in once; immediate under Reduce Motion. Keep the selection visible without animated scrolling. |
| Quote return and latest controls | Shift the return button toward the unbadged arrow with the normal ease-out timing; place it immediately under Reduce Motion. Reserve a separate row below the floating computer preview. |
| Feedback symbols | Replace the copy glyph with a check on success (iOS 17+). Rotate chat disclosure chevrons in place. Set the final state immediately on mount and under Reduce Motion. |
| Code blocks | On iOS 18+, zoom the full-screen reader from its code block. Fade without a source and present immediately under Reduce Motion. Use the close button or Escape to dismiss, not a vertical swipe. Keep wrap, line numbers and copy feedback in place; the editor owns scrolling. |
| Hold a chat file, image or link | UIKit owns the lift, cancellation and dismissal, including Reduce Motion. Commit through the same action as a tap after dismissal. |
| Baka requests and subtasks | The composer shows one shortcut: an offscreen request in this chat takes precedence over subtasks. Jump to the first pending card below the context bar with native list scrolling, instantly with Reduce Motion or a screen reader. Move screen-reader focus to the heading on activation only. |
| Baka task sheet | Use row press fills and the icon button’s standard press scale (fill only with Reduce Motion). Counts, statuses and arriving rows update in place. Native sheet slide and swipe dismissal, no slide with Reduce Motion. After dismissal, open the chat or focus the unsent draft for a reference. |
| Computer preview | Tap the live frame to zoom full screen. UIKit owns dismissal back to the floating preview; disable the transition and corner snap spring under Reduce Motion. Resize from the preview menu. |
| Attachment preview and image reply | On iOS 18+, zoom from the tapped thumbnail or file icon even while loading. Fade without a source. Drag down from the preview to dismiss at fit scale; UIKit owns this when a zoom transition is active. Tap a ready image to hide or restore controls in place; a double tap zooms around the tapped point or returns to fit using native scrolling, instantly under Reduce Motion. Horizontal paging, pinching and panning a magnified image stay with the scroll view. Reduce Motion skips both transitions and the drag reset animation. UIKit owns Quick Look and Markup transitions. Update the draft strip in place. Quick Look owns document paging within a message, including swipe settling, keyboard navigation, presentation, dismissal and Reduce Motion. Load the selected document in place without an app transition. |
| Question replies | In chat, Pending and review, use the same pressed fill, selection tick and in-place checkmark for options and Skip. Never advance or submit on selection. Keep Submit Answer fixed while editing, composing or waiting. Use the shared button release and press scale; with Reduce Motion, change state immediately without scaling. |
| Inline requests | Preserve the focused request across reorder. On replacement, keep actions disabled through handoff, including under Reduce Motion. Update the position and result in place; never animate a decision into the next button. |
| Selection and receipts | Tick only a changed user selection or settled page, never frame updates, sheet motion or scroll offsets. Acknowledge a current send once. Feedback is optional and independent of Reduce Motion. |
| Room plugin spaces | Resize the mounted plugin in place for keyboard, rotation and fullscreen changes. Keep offline and retry notices clear of system UI. Do not add transition motion, including under Reduce Motion. |
| Chat selection | Replace the tab bar and running accessory with the selection toolbar above the safe area or keyboard, even before the first check. Fade rows and toolbar together on entry and exit; immediate with Reduce Motion. |
| Two-finger batch selection | While dragging near a viewport edge, scroll in direct, unanimated steps and check newly crossed rows. Stop on leaving the edge, reaching the file quote limit, release or cancellation; no momentum, including with Reduce Motion. |
| Notification categories and authorization | Native switches, system prompt and Settings transition follow iOS motion preferences. Keep rows fixed during saves; show the Settings action in place on denial. |
| Rename, pairing and task editors | UIKit owns sheet presentation, keyboard, cancellation and discard alerts. Omit the slide with Reduce Motion. Push time zone search inside the task sheet and pop to the same draft. Filter rows in place without extra motion. |
| Prompt template list and editor | Push from General, then push New or Edit. UIKit owns Back, interactive pop and cancellation, Save, keyboard, the pin menu, discard and delete alerts, and pull-to-refresh, including Reduce Motion. Use the same named actions for touch, keyboard and VoiceOver; no hover. |
| Template changes | Use the settings row pressed fill (`motion.release`), search clear and error transitions (`motion.indicatorIn`/`indicatorOut`), instant with Reduce Motion. Keep validation, busy state, counts, pin labels, filtered or deleted rows and Baka shortcuts in place on each snapshot in both modes. No continuous motion. |

Room invitation entry uses the existing native menu, alert and Room info sheet. The
system owns presentation, dismissal, keyboard focus and reduced-motion behavior;
preview and confirmation update in place.

## Diagnostics

The phone owns a bounded, in-memory timeline. Settings and unpaired onboarding
push the same page. A row opens its timing and result inline. Keep filters, share,
copy and clear in the native navigation bar. Separate the latest failure from recent events.
Follow chat scroll-edge transparency on the navigation bar only. Use opaque grouped surfaces for records.
Use named menu and row actions for touch and keyboard, with native back.

| Change | Motion and Reduce Motion |
| --- | --- |
| Entry, back, share sheet and menus | Native navigation and menu transitions follow system motion settings. |
| Filter, copy and clear | Existing row press feedback, menu checkmark, copy toast and destructive confirmation. No custom motion. |
| Event arrival, expiry, details and filtering | Keep dense timestamped rows stable by event sequence. Update text and detail rows without a per-event animation in either mode. |

### Loaded question index

ChatScreen owns the reading anchor. The trailing index scrubs loaded human prompts
only; a tap, VoiceOver activation or the Turns menu opens the same keyboard-operable
sheet for exact selection and explicit paging. Keep the 14 pt track in the existing safe gutter. If it won't fit,
leave navigation to Turns and VoiceOver. The 44 pt touch target exists only
while revealed; do not attach a recognizer to the transcript. VoiceOver steps
from the selected question until reading moves, independent of the highlight.

| Change | Motion |
| --- | --- |
| Direct drag toward older messages | After 44 pt of travel fade the ticks in with indicatorIn outside the latest 64 pt. Keep them through momentum and scrubbing, then allow 1.8 seconds to reach them. Disable hit testing as overlayExit starts and unmount after the fade. Reduce Motion skips both fades. |
| Press and scrub | Tick length and preview follow the finger immediately, without tweening live text |
| Release / cancel | Remove preview immediately; scroll on commit only, highlight the target and reuse Back to reading position |
| Directory / earlier page | Native page sheet, standard row press wash, loading label; prepend without moving the current row |
| Reduce Motion | Instant positioning and sheet, no press transition; tracking and the highlight remain |
