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

use crate::{
    Error, Network,
    filesystem::{Access, Compiled, Rule, Scope},
    launch::Launch,
};
use std::{collections::BTreeSet, ffi::OsString, path::Path};

mod glob;

pub(crate) fn prepare(
    filesystem: &Compiled,
    network: &Network,
    proxy: Option<std::net::SocketAddr>,
) -> Result<Launch, Error> {
    let policy = filesystem.policy();
    // These paths are already materialized on the execution host. Do not resolve
    // a changed symlink here and silently authorize a different target.
    for rule in &policy.rules {
        validate_anchor(&rule.path)?;
    }
    for pattern in &policy.deny_globs {
        let literal_end = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
        let root = if literal_end == pattern.len() {
            pattern.as_str()
        } else {
            let separator = pattern[..literal_end].rfind('/').unwrap_or(0);
            &pattern[..separator.max(1)]
        };
        validate_anchor(Path::new(root))?;
    }
    render(filesystem, network, proxy)
}

fn render(
    filesystem: &Compiled,
    network: &Network,
    proxy: Option<std::net::SocketAddr>,
) -> Result<Launch, Error> {
    let policy = filesystem.policy();
    let mut profile = include_str!("seatbelt/base.sbpl").to_owned();
    let mut args = Vec::<OsString>::new();
    let root = Rule::subtree("/", policy.default);
    let rules = || std::iter::once(&root).chain(&policy.rules).enumerate();
    for (index, rule) in rules() {
        args.push(format!("-DP{index}={}", rule.path.display()).into());
    }
    for (operation, permits) in [
        (
            "file-read* file-map-executable",
            Access::can_read as fn(Access) -> bool,
        ),
        ("file-write*", Access::can_write as fn(Access) -> bool),
    ] {
        let exclusions: Vec<_> = rules()
            .skip(1)
            .filter(|(_, rule)| !permits(rule.access))
            .collect();
        let mut remaining = exclusions.as_slice();
        for (index, rule) in rules().filter(|(_, rule)| permits(rule.access)) {
            profile.push_str(&format!("\n(allow {operation} (require-all "));
            profile.push_str(&filter(index, rule.scope));
            if rule.scope == Scope::Subtree {
                while remaining.first().is_some_and(|(i, _)| *i < index) {
                    remaining = &remaining[1..];
                }
                for &(excluded, child) in remaining {
                    if index != 0 && !crate::path::within(&child.path, &rule.path) {
                        break;
                    }
                    profile.push_str(" (require-not ");
                    profile.push_str(&filter(excluded, child.scope));
                    profile.push(')');
                }
            }
            profile.push_str("))");
        }
    }
    // A rename of an allowed ancestor could move protected descendants outside
    // their pathname rules. Anchor every rule and its parents against replacement.
    let anchors: BTreeSet<_> = policy
        .rules
        .iter()
        .flat_map(|rule| rule.path.ancestors())
        .collect();
    for (index, path) in anchors.iter().enumerate() {
        args.push(format!("-DA{index}={}", path.display()).into());
        profile.push_str(&format!("\n(deny file-write-unlink (require-all (vnode-type DIRECTORY) (literal (param \"A{index}\"))))"));
    }
    profile.push_str("\n(deny system-fcntl (fcntl-command 80 110))");
    profile.push_str("\n(deny mach-lookup (xpc-service-name-prefix \"\"))");
    if network == &Network::Allowed {
        profile.push_str(include_str!("seatbelt/network.sbpl"));
        // The system resolver uses this Unix socket even for ordinary DNS.
        profile.push_str("\n(allow network-outbound (remote unix-socket (path-literal \"/private/var/run/mDNSResponder\")))");
        // Other Host Unix sockets remain outside the IP network grant.
        profile.push_str("\n(allow network-outbound (remote ip \"*:*\"))\n(allow network-inbound (local ip \"*:*\"))\n(allow network-bind (local ip \"*:*\"))");
    } else if matches!(network, Network::Restricted { .. }) {
        let proxy = proxy
            .ok_or_else(|| Error::Unsupported("restricted network requires its gateway".into()))?;
        // Seatbelt's `tcp` localhost matcher includes both address families.
        // Grant only the family actually owned by this gateway, not an unrelated
        // listener on the same port in the other family.
        let protocol = if proxy.is_ipv4() { "tcp4" } else { "tcp6" };
        profile.push_str(include_str!("seatbelt/network.sbpl"));
        profile.push_str(&format!(
            "\n(allow network-outbound (remote {protocol} \"localhost:{}\"))",
            proxy.port()
        ));
    }
    for (index, pattern) in policy.deny_globs.iter().enumerate() {
        let (denied, parents) = glob::compile(pattern)?;
        args.push(format!("-DG{index}={denied}").into());
        profile.push_str(&format!(
            "\n(deny file-read* file-write* file-map-executable (regex (param \"G{index}\")))"
        ));
        if let Some(parents) = parents {
            args.push(format!("-DGP{index}={parents}").into());
            profile.push_str(&format!("\n(deny file-write-unlink (require-all (vnode-type DIRECTORY) (regex (param \"GP{index}\"))))"));
        }
    }
    args.splice(0..0, [OsString::from("-p"), profile.into()]);
    args.push("--".into());
    Ok(Launch::Wrapped {
        program: "/usr/bin/sandbox-exec".into(),
        args,
    })
}

fn filter(index: usize, scope: Scope) -> String {
    match scope {
        Scope::Exact => format!("(literal (param \"P{index}\"))"),
        Scope::Subtree => {
            format!("(require-any (literal (param \"P{index}\")) (subpath (param \"P{index}\")))")
        }
    }
}

fn validate_anchor(path: &Path) -> Result<(), Error> {
    for ancestor in path.ancestors() {
        match ancestor.canonicalize() {
            Ok(canonical) if crate::path::compare(&canonical, ancestor).is_eq() => return Ok(()),
            Ok(_) => {
                return Err(Error::Invalid(format!(
                    "sandbox path must be materialized: {}",
                    path.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(Error::Invalid(
        "sandbox path has no existing ancestor".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filesystem::Policy;
    use proptest::prelude::*;

    fn check_permissions(policy: &Policy) {
        let filesystem = policy.compile().unwrap();
        let Launch::Wrapped { args, .. } = render(&filesystem, &Network::Denied, None).unwrap()
        else {
            panic!("expected Seatbelt profile");
        };
        let profile = args[1]
            .to_str()
            .unwrap()
            .strip_prefix(include_str!("seatbelt/base.sbpl"))
            .unwrap();
        let (permissions, _) = profile.split_once("\n(deny ").unwrap();
        let policy = filesystem.policy();
        let root = Rule::subtree("/", policy.default);
        let rules: Vec<_> = std::iter::once(&root).chain(&policy.rules).collect();
        for (index, rule) in rules.iter().enumerate() {
            assert_eq!(
                args[index + 2],
                OsString::from(format!("-DP{index}={}", rule.path.display()))
            );
        }
        let mut expected = String::new();
        for (operation, access) in [
            ("file-read* file-map-executable", Access::Read),
            ("file-write*", Access::Write),
        ] {
            let permits = |mode: Access| mode.intersect(access) == access;
            for (index, rule) in rules.iter().enumerate() {
                if !permits(rule.access) {
                    continue;
                }
                expected.push_str(&format!(
                    "\n(allow {operation} (require-all {}",
                    filter(index, rule.scope)
                ));
                for (other, child) in rules.iter().enumerate().skip(1) {
                    let same = crate::path::compare(&rule.path, &child.path).is_eq();
                    let overrides = if same {
                        child.scope > rule.scope
                    } else {
                        rule.scope == Scope::Subtree && crate::path::within(&child.path, &rule.path)
                    };
                    if !permits(child.access) && (index == 0 || overrides) {
                        expected
                            .push_str(&format!(" (require-not {})", filter(other, child.scope)));
                    }
                }
                expected.push_str("))");
            }
        }
        assert_eq!(permissions, expected);
    }

    #[test]
    fn root_overrides_reopened_descendants_and_normalized_paths() {
        use Access::*;
        let mut policy = Policy::uniform(Write);
        policy.rules = vec![
            Rule::subtree("/", Read),
            Rule::exact("/", Deny),
            Rule::subtree("/é", Write),
            Rule::exact("/e\u{301}", Read),
            Rule::subtree("/e\u{301}/private", Deny),
            Rule::subtree("/é/private/out", Write),
            Rule::exact("/é/private/out/key", Deny),
            Rule::subtree("/é2", Deny),
        ];
        check_permissions(&policy);
    }

    proptest! {
        #[test]
        fn permissions_match_exhaustive_exclusions(
            default in 0..3usize,
            entries in prop::collection::vec((0..9usize, any::<bool>(), 0..3usize), 0..48),
        ) {
            let paths = ["/", "/a", "/a/b", "/a/b/c", "/a/d", "/a2", "/b", "/é", "/e\u{301}/a"];
            let modes = [Access::Read, Access::Write, Access::Deny];
            let mut policy = Policy::uniform(modes[default]);
            for (path, exact, mode) in entries {
                policy.rules.push(if exact {
                    Rule::exact(paths[path], modes[mode])
                } else {
                    Rule::subtree(paths[path], modes[mode])
                });
            }
            check_permissions(&policy);
        }
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_profile_generation() {
        use std::{hint::black_box, time::Instant};

        for size in [0usize, 8, 32, 256, 1024] {
            for nested in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().canonicalize().unwrap();
                let mut policy = Policy::uniform(Access::Read);
                let mut path = root.clone();
                for i in 0..size {
                    if nested && i % 8 != 0 {
                        path.push("src");
                    } else {
                        path = root.join(format!("module-{i:04}"));
                    }
                    std::fs::create_dir(&path).unwrap();
                    let mode = if i % 2 == 0 {
                        Access::Write
                    } else {
                        Access::Deny
                    };
                    policy.rules.push(Rule::subtree(&path, mode));
                }
                let compiled = policy.compile().unwrap();
                assert_eq!(compiled.policy().rules.len(), size);
                for (stage, run) in [
                    (
                        "render",
                        render
                            as fn(
                                &Compiled,
                                &Network,
                                Option<std::net::SocketAddr>,
                            ) -> Result<Launch, Error>,
                    ),
                    ("prepare", prepare),
                ] {
                    let iterations = (256 / size.max(1)).max(1);
                    let mut samples = [0; 7];
                    black_box(run(&compiled, &Network::Denied, None).unwrap());
                    for sample in &mut samples {
                        let start = Instant::now();
                        for _ in 0..iterations {
                            black_box(run(black_box(&compiled), &Network::Denied, None).unwrap());
                        }
                        *sample = start.elapsed().as_nanos() / iterations as u128;
                    }
                    samples.sort_unstable();
                    println!(
                        "rules={size} nested={nested} stage={stage} median_ns={}",
                        samples[3]
                    );
                }
            }
        }
    }
}
