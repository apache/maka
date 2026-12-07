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

//! Linux native coordinates retain the original integer parsing and window bounds.

use cua_driver_contract::WindowBounds;
use maka_agent_facts::capability::json;
use serde::Deserialize;
use serde_json::Value;
use std::fmt::{self, Display};

/// A native X11 point parsed from the public JavaScript number representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Point([i16; 2]);

/// A native click target after coordinate and element-field deserialization.
#[derive(Debug)]
pub(crate) enum ClickTarget {
    Coordinates(Point),
    Element(Option<String>),
}

/// A click after the original native integer and mouse-option boundaries.
#[derive(Debug)]
pub(crate) struct Click {
    pub target: ClickTarget,
    pub button: crate::protocol::MouseButton,
    pub count: u32,
}

#[derive(Deserialize)]
struct ClickInput {
    click_count: Option<u32>,
    element_id: Option<String>,
    mouse_button: Option<crate::protocol::MouseButton>,
    x: Option<i16>,
    y: Option<i16>,
}

/// A native scroll with coordinate completeness deferred to its input target.
#[derive(Debug)]
pub(crate) struct Scroll {
    pub x: Option<i16>,
    pub y: Option<i16>,
    pub direction: crate::protocol::Direction,
    pub pixels: u16,
    pub element_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NativeScrollDirection {
    Up,
    Down,
    Left,
    Right,
    U,
    D,
    L,
    R,
}

impl From<NativeScrollDirection> for crate::protocol::Direction {
    fn from(direction: NativeScrollDirection) -> Self {
        match direction {
            NativeScrollDirection::Up | NativeScrollDirection::U => Self::Up,
            NativeScrollDirection::Down | NativeScrollDirection::D => Self::Down,
            NativeScrollDirection::Left | NativeScrollDirection::L => Self::Left,
            NativeScrollDirection::Right | NativeScrollDirection::R => Self::Right,
        }
    }
}

/// Recognized Linux spellings can also retain the existing generic route.
/// Unknown values stay with that route's original error boundary.
pub(crate) fn canonical_scroll_direction(value: &Value) -> Option<&'static str> {
    NativeScrollDirection::deserialize(value)
        .ok()
        .map(|direction| crate::protocol::Direction::from(direction).name())
}

#[derive(Deserialize)]
struct ScrollInput {
    direction: NativeScrollDirection,
    element_id: Option<String>,
    pixels: Option<u16>,
    x: Option<i16>,
    y: Option<i16>,
}

/// A drag path after strict native point-record deserialization.
#[derive(Debug)]
pub(crate) struct Drag {
    pub path: Vec<Point>,
}

#[derive(Deserialize)]
struct DragInput {
    path: Vec<DragPoint>,
}

#[derive(Deserialize)]
struct DragPoint {
    x: i16,
    y: i16,
}

/// Native input could not be parsed or accepted by its live window.
#[derive(Debug)]
pub(crate) enum Error {
    Parse(serde_json::Error),
    IncompletePoint,
    IncompleteScrollPoint,
    ConflictingScrollTarget,
    OutsideWindow,
    UnsupportedElementClickOptions,
    UnknownElementId(String),
    ElementNotInWindow,
}

pub(crate) fn parse_command<T: serde::de::DeserializeOwned>(mut input: Value) -> Result<T, Error> {
    fn sort_fields(value: &mut Value) {
        match value {
            Value::Object(fields) => {
                fields.sort_keys();
                for value in fields.values_mut() {
                    sort_fields(value);
                }
            }
            Value::Array(values) => {
                for value in values {
                    sort_fields(value);
                }
            }
            _ => {}
        }
    }

    // Preserve the native JSON object's field visitation, including points
    // nested in a drag path, when another crate enables insertion-ordered maps.
    sort_fields(&mut input);
    let serialized = json::stringify(&input).map_err(Error::Parse)?;
    serde_json::from_str(&serialized).map_err(Error::Parse)
}

impl Click {
    pub(crate) fn parse(input: Value) -> Result<Self, Error> {
        let input: ClickInput = parse_command(input)?;
        let target = match (input.x, input.y) {
            (Some(x), Some(y)) => ClickTarget::Coordinates(Point([x, y])),
            (None, None) => ClickTarget::Element(input.element_id),
            _ => return Err(Error::IncompletePoint),
        };
        let button = input
            .mouse_button
            .unwrap_or(crate::protocol::MouseButton::Left);
        let count = input.click_count.unwrap_or(1);
        if matches!(target, ClickTarget::Element(_))
            && (count != 1 || matches!(button, crate::protocol::MouseButton::Middle))
        {
            return Err(Error::UnsupportedElementClickOptions);
        }
        Ok(Self {
            target,
            button,
            count,
        })
    }
}

impl Scroll {
    pub(crate) fn parse(input: Value) -> Result<Self, Error> {
        let input: ScrollInput = parse_command(input)?;
        if input.element_id.is_some() && (input.x.is_some() || input.y.is_some()) {
            return Err(Error::ConflictingScrollTarget);
        }
        Ok(Self {
            x: input.x,
            y: input.y,
            direction: input.direction.into(),
            pixels: input.pixels.unwrap_or(800),
            element_id: input.element_id,
        })
    }
}

impl Drag {
    pub(crate) fn parse(input: Value) -> Result<Self, Error> {
        let input: DragInput = parse_command(input)?;
        Ok(Self {
            path: input
                .path
                .into_iter()
                .map(|point| Point([point.x, point.y]))
                .collect(),
        })
    }
}

/// Recognize public-ID syntax without normalizing the ASCII digit string.
pub(crate) fn public_element_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit())
}

impl TryFrom<[f64; 2]> for Point {
    type Error = Error;

    fn try_from(point: [f64; 2]) -> Result<Self, Self::Error> {
        // Reproduce JSON.stringify before native integer deserialization. In
        // particular, 37.0 is an integer and large numbers keep JS spellings.
        let serialized = json::stringify(&point).map_err(Error::Parse)?;
        let coordinates = serde_json::from_str(&serialized).map_err(Error::Parse)?;
        Ok(Self(coordinates))
    }
}

impl Point {
    pub(crate) const fn from_coordinates(point: [i16; 2]) -> Self {
        Self(point)
    }

    pub(crate) fn coordinates(self) -> [i16; 2] {
        self.0
    }

    /// Check client-local coordinates against the window's current pixel extent.
    ///
    /// # Errors
    /// Returns the native refusal when either coordinate is outside that extent.
    pub(crate) fn check_window(&self, bounds: &WindowBounds) -> Result<(), Error> {
        let [x, y] = self.0.map(f64::from);
        if x >= 0.0 && y >= 0.0 && x < bounds.width && y < bounds.height {
            Ok(())
        } else {
            Err(Error::OutsideWindow)
        }
    }
}

impl Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(error) => write!(formatter, "failed to parse command input: {error}"),
            Self::IncompletePoint => formatter.write_str("coordinate click requires both x and y"),
            Self::IncompleteScrollPoint => formatter.write_str("x and y must be provided together"),
            Self::ConflictingScrollTarget => {
                formatter.write_str("provide element_id or x/y, not both")
            }
            Self::OutsideWindow => {
                formatter.write_str("background pointer position is outside the target window")
            }
            Self::UnsupportedElementClickOptions => formatter.write_str(
                "element click supports one left or right click without key or duration; use coordinates for other mouse options",
            ),
            Self::UnknownElementId(id) => write!(
                formatter,
                "Unknown element ID {id} for this window; refresh get_window_state()"
            ),
            Self::ElementNotInWindow => formatter.write_str(
                "element is not in this window's AT-SPI tree; refresh get_window_state()",
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Parse(error) => Some(error),
            Self::IncompletePoint
            | Self::IncompleteScrollPoint
            | Self::ConflictingScrollTarget
            | Self::OutsideWindow
            | Self::UnsupportedElementClickOptions
            | Self::UnknownElementId(_)
            | Self::ElementNotInWindow => None,
        }
    }
}
