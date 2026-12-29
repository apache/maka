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

//! A model that streams its reply.

use std::time::Instant;

use serde::Serialize;

/// The most tokens of one reply. A script is far shorter; a reply that reaches this is cut off.
pub const MAX_TOKENS: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// JPEG files that belong to the text. A model that takes no pictures gets none.
    #[serde(skip)]
    pub pictures: Vec<Vec<u8>>,
}

/// Some text of the reply and the moment it arrived, which can be earlier than the moment the
/// caller takes it.
#[derive(Clone, Debug)]
pub struct Piece {
    pub text: String,
    pub at: Instant,
}

/// Ends after the last piece of a complete reply. An incomplete reply ends with an error. Dropping
/// it cancels the request.
pub type Pieces = Box<dyn Iterator<Item = Result<Piece, ModelError>>>;

pub trait Model {
    fn stream(&self, messages: &[Message]) -> Pieces;

    /// Says that `stream` comes soon, for a model that has something to get ready meanwhile.
    fn warm(&self) {}

    /// Whether messages may hold pictures.
    fn takes_pictures(&self) -> bool {
        false
    }
}

#[derive(Debug)]
pub enum ModelError {
    Settings(String),
    Request(Box<dyn std::error::Error + Send + Sync>),
    Status {
        code: u16,
        body: String,
    },
    Read(std::io::Error),
    /// The server reported an error inside the stream, or sent something that is no completion.
    Reply(String),
    /// The reply reached the token limit.
    TooLong,
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Settings(text) => f.write_str(text),
            Self::Request(error) => write!(f, "the model request failed: {error}"),
            Self::Status { code, body } => write!(f, "the model server answered {code}: {body}"),
            Self::Read(error) => write!(f, "the model reply broke off: {error}"),
            Self::Reply(text) => write!(f, "the model reply is not usable: {text}"),
            Self::TooLong => write!(f, "the model reply was longer than {MAX_TOKENS} tokens"),
        }
    }
}

impl ModelError {
    /// Whether the same request may well succeed a moment later: the connection or the server
    /// failed, not the request.
    pub fn may_pass(&self) -> bool {
        match self {
            Self::Request(_) | Self::Read(_) | Self::Reply(_) => true,
            Self::Status { code, .. } => *code == 429 || *code >= 500,
            Self::Settings(_) | Self::TooLong => false,
        }
    }

    /// Whether the server had no room for the request: the same one succeeds when some time has
    /// passed, and not at once.
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Status { code, .. } if *code == 429 || *code >= 500)
    }
}

impl std::error::Error for ModelError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Request(error) => Some(error.as_ref()),
            Self::Read(error) => Some(error),
            _ => None,
        }
    }
}
