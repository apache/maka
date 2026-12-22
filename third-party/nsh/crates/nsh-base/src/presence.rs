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

use nsh_core::{element::Style, prelude::*};

use crate::popup::{PopupPresence, StateLooks, flips};

/// A view whose children stay mounted through their exit.
#[derive(Debug, Clone, PartialEq, Props)]
pub struct PresenceProps {
    /// Show the children. Reopening during exit keeps the same children.
    #[prop(rename = "when")]
    pub present: Prop<bool>,
    /// Classes for the first frame.
    pub starting_class: Prop<Option<SharedString>>,
    /// Inline style for the first frame.
    #[prop(default)]
    pub starting_style: Prop<Style>,
    /// Classes applied while exiting. Without an ending look removal is immediate.
    pub ending_class: Prop<Option<SharedString>>,
    /// Inline style applied while exiting.
    #[prop(default)]
    pub ending_style: Prop<Style>,
    /// Created on entry and released after exit.
    #[prop(lazy)]
    pub children: Prop<Children>,
}

/// Lifecycle of a [`Presence`] view.
#[derive(Debug, Clone, PartialEq, Event)]
pub enum PresenceEvent {
    /// The children have been removed.
    Close,
}

/// Mount children while `when` is true. Put the transition on this view.
/// The starting and ending looks override its regular classes and style.
/// Reduced motion skips both looks.
#[component]
pub fn Presence(props: PresenceProps, cx: Scope<PresenceEvent>) -> impl IntoElement {
    let presence = PopupPresence::new(
        move || props.present.get(),
        StateLooks {
            class: None,
            style: None,
            starting_class: props.starting_class,
            starting_style: props.starting_style,
            ending_class: props.ending_class,
            ending_style: props.ending_style,
            platform: None,
        },
    );
    flips(
        move || presence.mounted(),
        || {},
        move || cx.emit(PresenceEvent::Close),
    );
    view()
        .element_ref(&presence.popup())
        .app_class(move || {
            if !presence.mounted() {
                Some("hidden! transition-none!".into())
            } else if presence.starting() {
                Some(format!("{} transition-none!", presence.class().unwrap_or_default()).into())
            } else {
                presence.class()
            }
        })
        .state_inline_style(move || presence.style())
        .child(when(move || presence.mounted(), move || props.children))
}
