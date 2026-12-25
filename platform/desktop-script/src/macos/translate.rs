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

//! Finds the localized text behind an English one, in the string tables of AppKit and of the app.
//! It lets a script say `menu "File > New"` on a Mac that shows 文件 and 新建.

use std::path::{Path, PathBuf};

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSString, NSURL};

use super::apps;

const APPKIT: &str = "/System/Library/Frameworks/AppKit.framework/Resources";

type Table = NSDictionary<AnyObject, AnyObject>;

fn load(path: &Path) -> Option<Retained<Table>> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: a property list whose root is not a dictionary loads as nil. Values are only read
    // after a checked cast.
    #[allow(deprecated)]
    unsafe {
        Table::dictionaryWithContentsOfURL(&url)
    }
}

fn lookup(english: &Table, others: &[Retained<Table>], text: &str, out: &mut Vec<String>) {
    let text = NSString::from_str(text);
    let mut keys: Vec<Retained<AnyObject>> = english.allKeysForObject(&text).to_vec();
    // Many tables use the English text itself as the key and leave it out of the English table.
    keys.push(Retained::into_super(Retained::into_super(text)));
    for table in others {
        for key in &keys {
            let value = table
                .objectForKey(key)
                .and_then(|value| value.downcast::<NSString>().ok());
            if let Some(value) = value
                .map(|value| value.to_string())
                .filter(|value| !out.contains(value))
            {
                out.push(value);
            }
        }
    }
}

/// A `.loctable` holds every language in one file: language, then key, then text.
fn language(languages: &Table, name: &str) -> Option<Retained<Table>> {
    let value = languages.objectForKey(NSString::from_str(name).as_ref())?;
    value.downcast::<NSDictionary>().ok().map(|table| {
        // SAFETY: only widens the element types to "any object".
        unsafe { Retained::cast_unchecked::<Table>(table) }
    })
}

fn from_loctable(path: &Path, texts: &[String], out: &mut Vec<String>) {
    let Some(languages) = load(path) else { return };
    let table = |name: &str| language(&languages, name);
    let Some(current) = current_language_names().iter().find_map(|name| table(name)) else {
        return;
    };
    let english = table("en").unwrap_or_else(|| Table::new());
    for text in texts {
        lookup(&english, std::slice::from_ref(&current), text, out);
    }
}

/// `zh-Hans-CN` is filed as `zh_CN`, `zh-Hans` or `zh_Hans`, depending on the app.
fn current_language_names() -> Vec<String> {
    let Some(tag) = preferred_language() else {
        return Vec::new();
    };
    let parts: Vec<&str> = tag.split('-').collect();
    let language = parts[0];
    let mut names = Vec::new();
    if let [_, script, region] = parts[..] {
        names.extend([
            format!("{language}_{region}"),
            format!("{language}-{script}-{region}"),
        ]);
        names.extend([
            format!("{language}-{script}"),
            format!("{language}_{script}"),
        ]);
    } else if let [_, part] = parts[..] {
        names.extend([format!("{language}_{part}"), format!("{language}-{part}")]);
    }
    if language == "zh" {
        names.push(
            if tag.contains("Hant") {
                "zh_TW"
            } else {
                "zh_CN"
            }
            .into(),
        );
    }
    names.push(language.into());
    names
}

fn preferred_language() -> Option<String> {
    objc2_foundation::NSLocale::preferredLanguages()
        .firstObject()
        .map(|language| language.to_string())
}

/// The name an app gives itself in this Mac's language. AppKit says it only in a process whose
/// own bundle allows mixed localizations; a host that links this library can be without one,
/// and then gets every name in English.
pub fn app_name(app: &Path) -> Option<String> {
    autoreleasepool(|_| {
        let resources = apps::resources(app)?;
        let names = current_language_names();
        let table = load(&resources.join("InfoPlist.loctable"))
            .and_then(|languages| names.iter().find_map(|name| language(&languages, name)))
            .or_else(|| {
                names.iter().find_map(|name| {
                    load(&resources.join(format!("{name}.lproj/InfoPlist.strings")))
                })
            })?;
        ["CFBundleDisplayName", "CFBundleName"]
            .into_iter()
            .find_map(|key| {
                let value = table.objectForKey(NSString::from_str(key).as_ref())?;
                value
                    .downcast::<NSString>()
                    .ok()
                    .map(|name| name.to_string())
            })
    })
}

/// The texts that this Mac's language uses for an English one; empty when it is unknown or the
/// language is English.
pub fn translations(app: &Path, english: &str) -> Vec<String> {
    autoreleasepool(|_| {
        let language = preferred_language().unwrap_or_default();
        if !english.is_ascii() || language.is_empty() || language.starts_with("en") {
            return Vec::new();
        }
        let texts = [english.to_owned(), format!("{english}…")];
        let mut out = Vec::new();
        for table in [
            "MenuCommands",
            "Document",
            "Common",
            "Undo",
            "FindPanel",
            "InputManager",
        ] {
            from_loctable(
                &Path::new(APPKIT).join(format!("{table}.loctable")),
                &texts,
                &mut out,
            );
        }
        let Some(resources) = apps::resources(app) else {
            return out;
        };
        let files = |folder: &Path, extension: &str| -> Vec<PathBuf> {
            std::fs::read_dir(folder)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|other| other == extension))
                .collect()
        };
        for path in files(&resources, "loctable") {
            from_loctable(&path, &texts, &mut out);
        }
        // The older layout: one folder for each language, one file for each table.
        let current = current_language_names()
            .into_iter()
            .map(|name| resources.join(format!("{name}.lproj")))
            .find(|path| path.is_dir());
        if let Some(current) = current {
            for path in files(&current, "strings") {
                let Some(translated) = load(&path) else {
                    continue;
                };
                let name = path.file_name().unwrap_or_default();
                let english = ["en.lproj", "English.lproj", "Base.lproj"]
                    .iter()
                    .find_map(|folder| load(&resources.join(folder).join(name)));
                let english = english.unwrap_or_else(|| Table::new());
                for text in &texts {
                    lookup(&english, std::slice::from_ref(&translated), text, &mut out);
                }
            }
        }
        out
    })
}
