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

//! Finds apps by the names people use for them, and launches them.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use crate::desktop::Permit;
use crate::guard;

use block2::RcBlock;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration,
};
use objc2_foundation::{NSBundle, NSError, NSFileManager, NSString, NSURL};

#[derive(Clone, Debug)]
pub struct App {
    pub pid: i32,
    /// The bundle's file name, which is the English name for Apple's apps.
    pub name: String,
    pub localized: String,
    pub bundle_id: String,
    pub path: PathBuf,
    /// It has no Dock icon: it is an icon in the menu bar, or works unseen.
    pub no_dock_icon: bool,
}

impl App {
    fn answers_to(&self, name: &str) -> bool {
        let name = plain(name);
        [&self.name, &self.localized, &self.bundle_id]
            .into_iter()
            .any(|own| plain(own) == name)
    }
}

fn plain(name: &str) -> String {
    let name = name.trim();
    name.strip_suffix(".app").unwrap_or(name).to_lowercase()
}

static ONLY: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// From this call on, no app but the ones in `names`, which are separated by commas, exists for
/// this process: no other is listed, read, opened or started. The names are the bundles' file
/// names. The first call holds for the life of the process.
pub fn only(names: &str) {
    drop(
        ONLY.set(
            names
                .split(',')
                .map(plain)
                .filter(|name| !name.is_empty())
                .collect(),
        ),
    );
}

fn permitted(path: &Path) -> bool {
    ONLY.get()
        .is_none_or(|names| names.contains(&plain(&file_name(path))))
}

fn file_name(path: &Path) -> String {
    path.file_stem()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The apps that are running now: those with a Dock icon, and those of the person that live in
/// the menu bar. The system's own, such as the Dock and Spotlight, are no apps to a person. Asks the kernel for the processes, because
/// NSWorkspace's own list is refreshed only by a main run loop, which a command line does not have.
pub fn running() -> Vec<App> {
    let mut pids = vec![0i32; 4096];
    // SAFETY: the buffer is as long as stated; the call returns how many entries it filled.
    let count = unsafe {
        libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * size_of::<i32>()) as i32,
        )
    };
    pids.truncate(count.max(0) as usize);
    autoreleasepool(|_| pids.into_iter().filter_map(app_with_pid).collect())
}

fn app_with_pid(pid: i32) -> Option<App> {
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as stated; the call returns the length of the path.
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    let executable = std::str::from_utf8(buffer.get(..usize::try_from(length).ok()?)?).ok()?;
    let helper = [
        "/Frameworks/",
        "/Helpers/",
        ".xpc/",
        ".appex/",
        ".framework/",
    ]
    .iter()
    .any(|part| executable.contains(part));
    if helper || !executable.contains(".app/Contents/MacOS/") {
        return None;
    }
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
    let no_dock_icon = match app.activationPolicy() {
        NSApplicationActivationPolicy::Regular => false,
        NSApplicationActivationPolicy::Accessory if !executable.starts_with("/System/") => true,
        _ => return None,
    };
    if app.isTerminated() {
        return None;
    }
    let path = PathBuf::from(app.bundleURL()?.path()?.to_string());
    if !permitted(&path) {
        return None;
    }
    Some(App {
        pid,
        name: file_name(&path),
        localized: app
            .localizedName()
            .map(|name| name.to_string())
            .unwrap_or_default(),
        bundle_id: app
            .bundleIdentifier()
            .map(|id| id.to_string())
            .unwrap_or_default(),
        path,
        no_dock_icon,
    })
}

pub fn is_running(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

pub fn find_running(name: &str) -> Option<App> {
    running()
        .into_iter()
        .filter(|app| app.answers_to(name))
        .min_by_key(|app| app.no_dock_icon)
}

fn installed() -> Vec<PathBuf> {
    apps_in(&app_folders(true))
}

/// The folders of apps. The system's helper apps, such as About This Mac, are apps that a
/// script may open, but not apps to start because a goal has their name in it.
fn app_folders(helpers: bool) -> Vec<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let mut folders = vec![
        "/Applications".to_owned(),
        "/Applications/Utilities".into(),
        "/System/Applications".into(),
        "/System/Applications/Utilities".into(),
        format!("{home}/Applications"),
    ];
    if helpers {
        folders.push("/System/Library/CoreServices/Applications".into());
    }
    folders
}

fn apps_in(folders: &[String]) -> Vec<PathBuf> {
    folders
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension().is_some_and(|extension| extension == "app") && permitted(path)
        })
        .collect()
}

fn display_name(path: &Path) -> String {
    let name = NSFileManager::defaultManager()
        .displayNameAtPath(&NSString::from_str(&path.to_string_lossy()))
        .to_string();
    if plain(&name) == plain(&file_name(path)) {
        return super::translate::app_name(path).unwrap_or(name);
    }
    name
}

/// The app that `open` may start for a name: its file name, its name as the Finder shows it, or
/// its bundle identifier. Only an app in the folders of apps counts, so that the name the host
/// is asked about is the name of an installed app and of no bundle that lies somewhere else.
pub fn find_installed(name: &str) -> Option<PathBuf> {
    let wanted = plain(name);
    autoreleasepool(|_| {
        let apps = installed();
        let by_file = apps.iter().find(|path| plain(&file_name(path)) == wanted);
        if let Some(path) = by_file.or_else(|| {
            apps.iter()
                .find(|path| plain(&display_name(path)) == wanted)
        }) {
            return Some(path.clone());
        }
        let url = NSWorkspace::sharedWorkspace()
            .URLForApplicationWithBundleIdentifier(&NSString::from_str(name.trim()))?;
        Some(PathBuf::from(url.path()?.to_string())).filter(|path| {
            permitted(path)
                && app_folders(true)
                    .iter()
                    .any(|folder| path.starts_with(folder))
        })
    })
}

/// Opens an app without bringing it to the front.
pub fn launch(path: &Path, _: &Permit) -> Result<i32, String> {
    open(path, false)
}

/// Brings an app that runs in front of the person with a window, as a click on its Dock icon does.
/// The system lets a process in the background do this through the launch service only.
pub fn present(app: &App, _: &Permit) -> Result<(), String> {
    open(&app.path, true).map(drop)
}

/// Asks an app that runs to show a window, as a click on its Dock icon does.
pub fn reopen(app: &App) {
    if is_running(app.pid) {
        drop(open(&app.path, false));
    }
}

fn open(path: &Path, activates: bool) -> Result<i32, String> {
    let (send, receive) = mpsc::channel();
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let configuration = NSWorkspaceOpenConfiguration::configuration();
        configuration.setActivates(activates);
        configuration.setAddsToRecentItems(false);
        let done = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
            // SAFETY: AppKit passes a valid object or null in each place.
            let result = match unsafe { (app.as_ref(), error.as_ref()) } {
                (Some(app), _) => Ok(app.processIdentifier()),
                (None, Some(error)) => Err(error.localizedDescription().to_string()),
                (None, None) => Err("no reason given".to_owned()),
            };
            drop(send.send(result));
        });
        NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
            &url,
            &configuration,
            Some(&done),
        );
    });
    receive
        .recv_timeout(Duration::from_secs(20))
        .unwrap_or_else(|_| Err("it did not start in 20 seconds".into()))
}

/// Brings an app to the front. This takes the keyboard from the person.
pub fn activate(pid: i32) {
    if let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) {
        app.activateWithOptions(objc2_app_kit::NSApplicationActivationOptions::empty());
    }
}

/// The apps a goal talks about, in the order it mentions them. A name counts when it occurs as a
/// word of its own, and not inside a longer name that also occurs there: "System Settings" does
/// not also mention an app called "Settings".
pub fn named_in<'a, T>(goal: &str, apps: &'a [T], names: impl Fn(&T) -> Vec<String>) -> Vec<&'a T> {
    let goal = goal.to_lowercase();
    // (start, end, app) of each mention.
    let mut mentions: Vec<(usize, usize, usize)> = Vec::new();
    for (index, app) in apps.iter().enumerate() {
        for name in names(app) {
            let name = plain(&name);
            if let Some(at) = mention(&goal, &name) {
                mentions.push((at, at + name.len(), index));
            }
        }
    }
    let inside_longer = |&(start, end, _): &(usize, usize, usize)| {
        mentions.iter().any(|&(other_start, other_end, _)| {
            other_start <= start && end <= other_end && other_end - other_start > end - start
        })
    };
    let mut kept: Vec<(usize, usize)> = mentions
        .iter()
        .filter(|mention| !inside_longer(mention))
        .map(|&(start, _, app)| (start, app))
        .collect();
    kept.sort();
    let mut order: Vec<usize> = Vec::new();
    for (_, app) in kept {
        if !order.contains(&app) {
            order.push(app);
        }
    }
    order.into_iter().map(|index| &apps[index]).collect()
}

fn mention(goal: &str, name: &str) -> Option<usize> {
    if name.chars().count() < 2 {
        return None;
    }
    let part_of_word = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    goal.match_indices(name).map(|(at, _)| at).find(|&at| {
        let ascii = name.is_ascii();
        !(ascii
            && (part_of_word(goal[..at].chars().next_back())
                || part_of_word(goal[at + name.len()..].chars().next())))
    })
}

/// The most apps of one goal that are started or shown to the model ahead of its reply.
pub const MOST_NAMED: usize = 3;

/// The installed apps a goal names that are not running.
pub fn closed_named_in(goal: &str) -> Vec<PathBuf> {
    let running = running();
    let installed: Vec<PathBuf> = apps_in(&app_folders(false))
        .into_iter()
        .filter(|path| !running.iter().any(|app| app.path == *path))
        .collect();
    let names = |path: &PathBuf| vec![file_name(path), autoreleasepool(|_| display_name(path))];
    named_in(goal, &installed, names)
        .into_iter()
        .take(MOST_NAMED)
        .cloned()
        .collect()
}

/// The app that a goal asks to be opened when it asks for nothing more, by the name that the goal
/// calls it.
pub fn only_opened(goal: &str) -> Option<String> {
    let said = goal.to_lowercase();
    let called = |names: Vec<String>| {
        let own: Vec<&str> = names.iter().map(String::as_str).collect();
        if !guard::only_opens(goal, &own) {
            return None;
        }
        names
            .into_iter()
            .find(|name| !name.trim().is_empty() && said.contains(&plain(name)))
    };
    let running = running()
        .into_iter()
        .find_map(|app| called(vec![app.localized, app.name, app.bundle_id]));
    running.or_else(|| {
        apps_in(&app_folders(false)).iter().find_map(|path| {
            called(vec![
                autoreleasepool(|_| display_name(path)),
                file_name(path),
            ])
        })
    })
}

pub fn name_of(path: &Path) -> String {
    file_name(path)
}

/// Chromium-based apps build their Accessibility tree only for clients that ask.
pub fn hides_its_tree(path: &Path) -> bool {
    let Ok(frameworks) = fs::read_dir(path.join("Contents/Frameworks")) else {
        return false;
    };
    // Every Chromium build, whatever its name, carries its renderer helpers inside its framework.
    frameworks.flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        name.ends_with(" Framework.framework") && entry.path().join("Helpers").exists()
    })
}

/// The folder of an app's localized texts.
pub fn resources(path: &Path) -> Option<PathBuf> {
    autoreleasepool(|_| {
        let bundle = NSBundle::bundleWithPath(&NSString::from_str(&path.to_string_lossy()))?;
        Some(PathBuf::from(bundle.resourcePath()?.to_string()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_apps_a_goal_names() {
        let apps = [
            "Mail",
            "Notes",
            "计算器",
            "Calculator",
            "Settings",
            "System Settings",
            "文本编辑",
        ];
        let pick = |goal: &str| {
            named_in(goal, &apps, |name| vec![(*name).to_owned()])
                .into_iter()
                .copied()
                .collect::<Vec<_>>()
        };
        assert_eq!(pick("compute 1+1 in Calculator."), ["Calculator"]);
        assert_eq!(pick("用计算器算一下"), ["计算器"]);
        assert_eq!(pick("open system settings"), ["System Settings"]);
        assert_eq!(pick("write footnotes and an email"), [] as [&str; 0]);
        assert_eq!(
            pick("把结果写进文本编辑，结果用计算器算"),
            ["文本编辑", "计算器"]
        );
    }

    #[test]
    fn open_starts_an_installed_app_by_its_name_and_nothing_by_its_path() {
        let calculator = Path::new("/System/Applications/Calculator.app");
        assert_eq!(find_installed("Calculator").as_deref(), Some(calculator));
        assert_eq!(
            find_installed("com.apple.calculator").as_deref(),
            Some(calculator)
        );
        assert_eq!(find_installed("/System/Applications/Calculator.app"), None);
        // A bundle outside the folders of apps is found by no name, whatever it calls itself.
        let elsewhere = std::env::temp_dir().join(format!("bakadive-apps-{}", std::process::id()));
        fs::create_dir_all(elsewhere.join("Safari.app/Contents")).unwrap();
        let found = find_installed(&elsewhere.join("Safari.app").to_string_lossy());
        fs::remove_dir_all(&elsewhere).unwrap();
        assert_eq!(found, None);
    }
}
