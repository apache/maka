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

//! Invocation-owned copy for CUA documentation and recovery guidance.
use maka_agent_facts::language::Language;

#[allow(unused_imports)]
mod generated_catalog {
    include!(concat!(env!("OUT_DIR"), "/i18n_catalog.rs"));
}
pub use generated_catalog::i18n_catalog;
#[cfg(feature = "native-desktop")]
include!(concat!(env!("OUT_DIR"), "/i18n_docs.rs"));

#[cfg(feature = "native-desktop")]
fn documentation_source(language: Language) -> &'static str {
    i18n_docs::get(language)
}

#[cfg(feature = "native-desktop")]
fn doc_blocks(source: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    source.split("<!-- doc: ").skip(1).filter_map(|block| {
        let (names, rest) = block.split_once(" -->")?;
        let (body, _) = rest.split_once("<!-- /doc -->")?;
        let body = body.strip_prefix('\n').unwrap_or(body);
        Some((names.trim(), body.trim_end()))
    })
}

/// Read an exact named topic from the localized documentation bundle.
/// Name availability is not a capability grant or a claim that its feature is enabled.
#[cfg(feature = "native-desktop")]
pub(crate) fn topic(language: Language, name: &str) -> Option<String> {
    if name.is_empty() || name.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let source = documentation_source(language);
    let body = doc_blocks(source).find_map(|(names, body)| {
        names
            .split_ascii_whitespace()
            .any(|candidate| candidate == name)
            .then_some(body)
    })?;
    if name == "core" {
        let topics: Vec<&str> = doc_blocks(source)
            .filter_map(|(names, _)| names.split_ascii_whitespace().next())
            .filter(|canonical| *canonical != "core")
            .collect();
        let list = topics.join(", ");
        let index = i18n_catalog::repl::more_topics(
            language,
            "`nodeRepl.write(await agent.documentation.get(name))`",
            &list,
        );
        return Some(format!("{body}\n\n{index}"));
    }
    Some(body.to_owned())
}

pub fn reset(language: Language) -> &'static str {
    i18n_catalog::repl::reset(language)
}

pub fn partial_observations(language: Language) -> &'static str {
    i18n_catalog::repl::partial_observations(language)
}

pub fn closed(language: Language) -> &'static str {
    i18n_catalog::repl::closed(language)
}

pub fn javascript_error(language: Language, message: &str) -> String {
    i18n_catalog::repl::javascript_error(language, message)
}

#[cfg(feature = "native-desktop")]
pub(crate) fn uncertain(language: Language) -> &'static str {
    i18n_catalog::driver::uncertain(language)
}

#[cfg(feature = "native-desktop")]
pub(crate) fn inactive(language: Language) -> &'static str {
    i18n_catalog::repl::inactive(language)
}

#[cfg(feature = "native-desktop")]
pub(crate) fn terminal(language: Language) -> &'static str {
    i18n_catalog::driver::terminal(language)
}

#[cfg(feature = "native-desktop")]
pub(crate) fn background_unavailable(language: Language) -> &'static str {
    i18n_catalog::driver::background_unavailable(language)
}

// CDP preserves the original error and uncertainty class; the accepted browser
// dispatch owns this warning for every unknown outcome.
#[cfg(feature = "native-desktop")]
pub(crate) fn browser_unknown(language: Language) -> &'static str {
    i18n_catalog::browser::unknown_outcome_suffix(language)
}
