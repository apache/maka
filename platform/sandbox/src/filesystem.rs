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

use crate::Error;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod intersection;
mod snapshot;

/// Equal-path conflict priority is different from authority breadth: deny wins.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    Read,
    Write,
    Deny,
}
impl Access {
    pub fn can_read(self) -> bool {
        self != Self::Deny
    }
    pub fn can_write(self) -> bool {
        self == Self::Write
    }
    pub fn intersect(self, other: Self) -> Self {
        match (self, other) {
            (Self::Deny, _) | (_, Self::Deny) => Self::Deny,
            (Self::Read, _) | (_, Self::Read) => Self::Read,
            _ => Self::Write,
        }
    }

    pub(crate) fn union(self, other: Self) -> Self {
        match (self, other) {
            (Self::Write, _) | (_, Self::Write) => Self::Write,
            (Self::Read, _) | (_, Self::Read) => Self::Read,
            _ => Self::Deny,
        }
    }
}

#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Subtree,
    Exact,
}

/// Paths have executor-native meaning. Validate and materialize them on the
/// execution host, never on a remote Desktop. This document alone grants nothing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    pub path: PathBuf,
    pub scope: Scope,
    pub access: Access,
}
impl Rule {
    pub fn subtree(path: impl Into<PathBuf>, access: Access) -> Self {
        Self {
            path: path.into(),
            scope: Scope::Subtree,
            access,
        }
    }
    pub fn exact(path: impl Into<PathBuf>, access: Access) -> Self {
        Self {
            path: path.into(),
            scope: Scope::Exact,
            access,
        }
    }
}

/// Longest path wins; at the same path exact wins over subtree, then deny wins
/// over write over read. Deny globs are absolute and cannot be reopened by paths.
/// Matching directories deny their descendants.
/// Host file operations match at access time. Linux and Windows subprocesses
/// snapshot existing glob matches during preparation; macOS enforces them live.
/// Empty restricted policy denies all access, rather than falling back to defaults.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Policy {
    pub default: Access,
    pub rules: Vec<Rule>,
    pub deny_globs: Vec<String>,
}
impl Policy {
    pub fn uniform(access: Access) -> Self {
        Self {
            default: access,
            rules: Vec::new(),
            deny_globs: Vec::new(),
        }
    }

    pub fn compile(&self) -> Result<Compiled, Error> {
        for rule in &self.rules {
            validate_path(&rule.path)?;
        }
        let mut builder = GlobSetBuilder::new();
        for pattern in &self.deny_globs {
            validate_path(Path::new(pattern))?;
            if pattern.contains('\0') || !Path::new(pattern).is_absolute() {
                return Err(Error::Invalid("deny glob must be an absolute path".into()));
            }
            builder.add(compile_glob(pattern)?);
        }
        let mut policy = self.clone();
        policy.rules.sort_by(|a, b| {
            crate::path::compare(&a.path, &b.path)
                .then(a.scope.cmp(&b.scope))
                .then(a.access.cmp(&b.access))
        });
        // Resolve duplicate rules once. Policy evaluation is independent of input order.
        let mut rules: Vec<Rule> = Vec::with_capacity(policy.rules.len());
        for rule in policy.rules {
            if let Some(previous) = rules.last_mut()
                && crate::path::compare(&previous.path, &rule.path).is_eq()
                && previous.scope == rule.scope
            {
                previous.access = previous.access.max(rule.access);
            } else {
                rules.push(rule);
            }
        }
        policy.rules = Vec::with_capacity(rules.len());
        policy.deny_globs.sort();
        policy.deny_globs.dedup();
        let mut compiled = Compiled {
            policy,
            denied: builder
                .build()
                .map_err(|error| Error::Invalid(error.to_string()))?,
        };
        // Parents precede descendants; subtree precedes exact at the same path.
        // Keep only authority transitions, not redundant mount/guard boundaries.
        // In particular a missing read-only path under a read-only parent needs
        // no synthetic mount and must not prevent a Linux command from starting.
        let mut ancestors: Vec<usize> = Vec::new();
        let retained = &mut compiled.policy.rules;
        for rule in rules {
            while let Some(&index) = ancestors.last()
                && !crate::path::within(&rule.path, &retained[index].path)
            {
                ancestors.pop();
            }
            let inherited = ancestors
                .last()
                .map_or(compiled.policy.default, |&index| retained[index].access);
            if rule.access == inherited {
                continue;
            }
            if rule.scope == Scope::Subtree {
                ancestors.push(retained.len());
            }
            retained.push(rule);
        }
        Ok(compiled)
    }
}

/// Validated, deterministic matcher. Filesystem access still requires an OS
/// sandbox or a Host directory capability; string matching is not race protection.
pub struct Compiled {
    policy: Policy,
    denied: GlobSet,
}
impl Compiled {
    pub fn policy(&self) -> &Policy {
        &self.policy
    }
    pub fn access(&self, path: &Path) -> Access {
        if validate_path(path).is_err() {
            return Access::Deny;
        }
        if self.denied.is_empty() {
            return self.path_access(path, true);
        }
        // A denied directory also denies its descendants, including spellings
        // with repeated separators. Mapping errors must not erase a denial.
        for ancestor in path.ancestors() {
            let Some(text) = ancestor.to_str() else {
                return Access::Deny;
            };
            let Ok(text) = crate::path::glob_text(text) else {
                return Access::Deny;
            };
            if self.denied.is_match(text.as_str()) {
                return Access::Deny;
            }
        }
        self.path_access(path, true)
    }
    /// Authority inherited before this rule applies. An exact rule can override
    /// a subtree grant at the same path; a subtree rule inherits only its parents.
    pub fn inherited_access(&self, rule: &Rule) -> Access {
        if self.policy.rules.is_empty() {
            return self.policy.default;
        }
        match rule.scope {
            Scope::Exact => self.path_access(&rule.path, false),
            Scope::Subtree => rule.path.parent().map_or(self.policy.default, |parent| {
                self.path_access(parent, false)
            }),
        }
    }
    /// Directory mutations affect descendants too. Unknown future glob matches
    /// cannot authorize moving a subtree; callers must keep those names in place.
    pub fn permits_subtree(&self, path: &Path, access: Access) -> bool {
        self.policy.deny_globs.is_empty()
            && self.access(path).intersect(access) == access
            && self.path_access(path, false).intersect(access) == access
            && self
                .descendants(path)
                .all(|rule| rule.access.intersect(access) == access)
    }

    fn descendants(&self, path: &Path) -> impl Iterator<Item = &Rule> {
        let rules = &self.policy.rules;
        let start = rules.partition_point(|rule| crate::path::compare(&rule.path, path).is_lt());
        rules[start..]
            .iter()
            .take_while(move |rule| crate::path::within(&rule.path, path))
    }

    fn path_access(&self, path: &Path, exact: bool) -> Access {
        let mut rules = self.policy.rules.as_slice();
        const LINEAR_LIMIT: usize = 8;
        if rules.len() <= LINEAR_LIMIT {
            return rules
                .iter()
                .rfind(|rule| match rule.scope {
                    Scope::Subtree => crate::path::within(path, &rule.path),
                    Scope::Exact => exact && crate::path::compare(path, &rule.path).is_eq(),
                })
                .map_or(self.policy.default, |rule| rule.access);
        }
        for ancestor in path.ancestors() {
            let end =
                rules.partition_point(|rule| !crate::path::compare(&rule.path, ancestor).is_gt());
            rules = &rules[..end];
            let Some((rule, rest)) = rules.split_last() else {
                break;
            };
            if rule.scope == Scope::Exact {
                if exact && crate::path::compare(&rule.path, path).is_eq() {
                    return rule.access;
                }
                rules = rest;
            }
            if let Some(rule) = rules.last()
                && rule.scope == Scope::Subtree
                && crate::path::within(path, &rule.path)
            {
                return rule.access;
            }
        }
        self.policy.default
    }
}

pub(crate) fn validate_path(path: &Path) -> Result<(), Error> {
    crate::path::validate(path)
}

pub(crate) fn compile_glob(pattern: &str) -> Result<globset::Glob, Error> {
    GlobBuilder::new(&crate::path::glob_text(pattern)?)
        .literal_separator(true)
        .backslash_escape(false)
        .build()
        .map_err(|error| Error::Invalid(error.to_string()))
}

#[cfg(test)]
mod lookup_tests {
    use super::*;
    use proptest::prelude::*;

    fn root() -> PathBuf {
        PathBuf::from(if cfg!(windows) { "C:/" } else { "/" })
    }

    #[test]
    fn exact_rules_do_not_extend_to_children_or_other_prefixes() {
        use Access::*;
        let work = root().join("work");
        let mut policy = Policy::uniform(Deny);
        policy.rules = vec![
            Rule::subtree(&work, Read),
            Rule::exact(&work, Write),
            Rule::subtree(work.join("a"), Deny),
            Rule::exact(work.join("b"), Write),
            Rule::subtree(root().join("work2"), Write),
        ];
        let compiled = policy.compile().unwrap();
        assert_eq!(compiled.access(&work), Write);
        assert_eq!(compiled.access(&work.join("b/child")), Read);
        assert_eq!(compiled.access(&work.join("z")), Read);
        assert_eq!(compiled.access(&root().join("work3")), Deny);
        assert!(!compiled.permits_subtree(&work, Read));
        assert!(compiled.permits_subtree(&work.join("z"), Read));
        assert!(!compiled.permits_subtree(&work.join("b"), Write));
    }

    proptest! {
        #[test]
        fn lookup_matches_longest_matching_rule(
            default in 0..3usize,
            wide in any::<bool>(),
            rules in prop::collection::vec((0..10usize, any::<bool>(), 0..3usize), 0..40),
        ) {
            let paths = ["", "a", "a/b", "a//b/", "a/b/c", "a/d", "ab", "A", "é", "e\u{301}"];
            let modes = [Access::Read, Access::Write, Access::Deny];
            let mut policy = Policy::uniform(modes[default]);
            if wide {
                for i in 0..16 {
                    let branch = root().join(format!("a/c{i}"));
                    policy.rules.push(Rule::subtree(&branch, Access::Read));
                    policy.rules.push(Rule::exact(branch, Access::Write));
                }
            }
            for (i, exact, mode) in rules {
                let path = root().join(paths[i]);
                policy.rules.push(if exact {
                    Rule::exact(path, modes[mode])
                } else {
                    Rule::subtree(path, modes[mode])
                });
            }
            let compiled = policy.compile().unwrap();
            for name in paths {
                let path = root().join(name);
                for probe in [&path, &path.join("child")] {
                    let expected = |scope: Option<Scope>| {
                        policy.rules.iter().filter(|rule| {
                            let same = crate::path::compare(probe, &rule.path).is_eq();
                            match rule.scope {
                                Scope::Exact => scope.is_none() && same,
                                Scope::Subtree => crate::path::within(probe, &rule.path)
                                    && (scope != Some(Scope::Subtree) || !same),
                            }
                        }).max_by_key(|r| (r.path.components().count(), r.scope, r.access))
                            .map_or(policy.default, |r| r.access)
                    };
                    prop_assert_eq!(compiled.access(probe), expected(None));
                    for mode in [Access::Read, Access::Write] {
                        let allowed = [expected(None), expected(Some(Scope::Exact))]
                            .into_iter()
                            .chain(compiled.policy().rules.iter()
                                .filter(|r| crate::path::within(&r.path, probe))
                                .map(|r| r.access))
                            .all(|access| access.intersect(mode) == mode);
                        prop_assert_eq!(compiled.permits_subtree(probe, mode), allowed);
                    }
                    for scope in [Scope::Exact, Scope::Subtree] {
                        let rule = Rule { path: probe.clone(), scope, access: Access::Read };
                        prop_assert_eq!(compiled.inherited_access(&rule), expected(Some(scope)));
                    }
                }
            }
        }
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_lookup() {
        use std::{hint::black_box, time::Instant};

        for size in [0usize, 2, 8, 32, 256, 1024] {
            let mut policy = Policy::uniform(Access::Deny);
            for i in 0..size / 2 {
                let path = root().join(format!("work/{i:04}"));
                policy.rules.push(Rule::subtree(&path, Access::Read));
                policy.rules.push(Rule::exact(path, Access::Write));
            }
            let compiled = policy.compile().unwrap();
            assert_eq!(compiled.policy().rules.len(), size);
            let path = root().join(format!("work/{:04}", size / 4));
            let child = path.join("src/file");
            let miss = root().join("work/other/file");
            let rule = Rule::subtree(&child, Access::Write);
            let iterations = (32768 / size.max(1)).max(128);
            for case in ["exact", "child", "miss", "inherited", "subtree"] {
                let mut samples = [0; 7];
                for sample in &mut samples {
                    let start = Instant::now();
                    for _ in 0..iterations {
                        let result = match case {
                            "exact" => compiled.access(black_box(&path)) == Access::Write,
                            "child" => compiled.access(black_box(&child)) == Access::Read,
                            "miss" => compiled.access(black_box(&miss)) == Access::Deny,
                            "inherited" => {
                                compiled.inherited_access(black_box(&rule)) == Access::Read
                            }
                            _ => compiled.permits_subtree(black_box(&path), Access::Read),
                        };
                        black_box(result);
                    }
                    *sample = start.elapsed().as_nanos() / iterations as u128;
                }
                samples.sort_unstable();
                println!("rules={size} case={case} median_ns={}", samples[3]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn root() -> PathBuf {
        PathBuf::from(if cfg!(windows) { "C:/" } else { "/" })
    }

    #[test]
    fn compilation_keeps_only_changes_to_inherited_access() {
        use Access::*;
        let work = root().join("work");
        let private = work.join("private");
        let mut policy = Policy::uniform(Deny);
        policy.rules = vec![
            Rule::subtree(root().join("work2"), Deny),
            Rule::subtree(work.join("src"), Write),
            Rule::subtree(private.join("cache"), Read),
            Rule::exact(&private, Read),
            Rule::subtree(&private, Deny),
            Rule::subtree(&private, Write),
            Rule::exact(&work, Deny),
            Rule::subtree(&work, Write),
        ];
        assert_eq!(
            policy.compile().unwrap().policy().rules,
            vec![
                Rule::subtree(&work, Write),
                Rule::exact(&work, Deny),
                Rule::subtree(&private, Deny),
                Rule::exact(&private, Read),
                Rule::subtree(private.join("cache"), Read),
            ]
        );
    }

    proptest! {
        #[test]
        fn compilation_preserves_unpruned_access(
            default in 0..3usize,
            entries in prop::collection::vec((0..8usize, any::<bool>(), 0..3usize), 0..48),
        ) {
            let paths = ["", "a", "a/b", "a//b/", "a/b/c", "a/d", "ab", "A"];
            let access = [Access::Read, Access::Write, Access::Deny];
            let mut policy = Policy::uniform(access[default]);
            for (path, exact, mode) in entries {
                let path = root().join(paths[path]);
                policy.rules.push(if exact {
                    Rule::exact(path, access[mode])
                } else {
                    Rule::subtree(path, access[mode])
                });
            }
            let compiled = policy.compile().unwrap();
            for name in paths {
                let path = root().join(name);
                for probe in [&path, &path.join("child")] {
                    let expected = policy.rules.iter().filter(|rule| match rule.scope {
                        Scope::Subtree => crate::path::within(probe, &rule.path),
                        Scope::Exact => crate::path::compare(probe, &rule.path).is_eq(),
                    }).max_by_key(|rule| (rule.path.components().count(), rule.scope, rule.access))
                        .map_or(policy.default, |rule| rule.access);
                    prop_assert_eq!(compiled.access(probe), expected, "{:?}", probe);
                }
            }
        }
    }

    #[test]
    #[ignore = "manual release benchmark"]
    fn benchmark_policy_compile() {
        use std::{hint::black_box, time::Instant};

        for size in [0, 8, 32, 256, 1024] {
            for nested in [false, true] {
                let mut policy = Policy::uniform(Access::Deny);
                for i in 0..size {
                    let n = (i * 37) % size;
                    let mut path =
                        root().join(format!("work/{:04}", if nested { n / 8 } else { n }));
                    let depth = if nested { n % 8 } else { 0 };
                    for _ in 0..depth {
                        path.push("src");
                    }
                    let mode = if depth % 2 == 0 {
                        Access::Read
                    } else {
                        Access::Write
                    };
                    policy.rules.push(Rule::subtree(path, mode));
                }
                assert_eq!(policy.compile().unwrap().policy().rules.len(), size);
                let iterations = (8192 / size.max(1).pow(2)).max(1);
                let mut samples = [0; 7];
                for sample in &mut samples {
                    let start = Instant::now();
                    for _ in 0..iterations {
                        black_box(black_box(&policy).compile().unwrap());
                    }
                    *sample = start.elapsed().as_nanos() / iterations as u128;
                }
                samples.sort_unstable();
                println!("rules={size} nested={nested} median_ns={}", samples[3]);
            }
        }
    }
}
