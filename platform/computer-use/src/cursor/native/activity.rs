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

//! What a goal does to the desktop, as the display helper shows it to the person.
use serde::{Deserialize, Serialize};

/// The texts are ready to show: the host knows the language of the Session, the helper does not.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Activity {
    Begin {
        title: String,
        goal: String,
        /// How the person stops the goal.
        hint: String,
    },
    /// The goal works in this window now.
    Focus { title: String, window: Option<u32> },
    /// The model writes the next lines. This is shown until one of them starts.
    Think { text: String },
    /// A line starts. `verb` is what it does and `object` what it does that to.
    Start { verb: String, object: String },
    /// The line is about to act here, in the points of the screen.
    Point {
        #[serde(deserialize_with = "crate::protocol::deserialize_numbers")]
        at: [f64; 2],
        action: cursor_overlay::CursorAction,
    },
    /// The line that started last is over.
    Settle { done: bool },
    End {
        ending: Ending,
        title: String,
        text: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Ending {
    Done,
    Failed,
}
