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

//! Protected Layer-1 security lattice & confinement invariants for `maka-sandbox`.

use maka_sandbox::{
    Approval, ApprovalKind,
    filesystem::{Access, Policy, Rule, Scope},
};
use proptest::prelude::*;
use std::path::PathBuf;

#[cfg(windows)]
fn root_prefix() -> PathBuf {
    PathBuf::from(r"C:\")
}

#[cfg(not(windows))]
fn root_prefix() -> PathBuf {
    PathBuf::from("/")
}

fn abs_path(parts: &[&str]) -> PathBuf {
    let mut p = root_prefix();
    for seg in parts {
        p.push(seg);
    }
    p
}

#[cfg(windows)]
fn secret_deny_globs() -> Vec<String> {
    vec![r"C:\**\.env".into(), r"C:\**\secret\**".into()]
}

#[cfg(not(windows))]
fn secret_deny_globs() -> Vec<String> {
    vec!["/**/.env".into(), "/**/secret/**".into()]
}

fn approval_strategy() -> impl Strategy<Value = Approval> {
    prop_oneof![
        Just(Approval::OnRequest),
        Just(Approval::Never),
        (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
            |(sandbox, rules, permissions, client)| Approval::Granular {
                sandbox,
                rules,
                permissions,
                client,
            },
        ),
    ]
}

fn access_strategy() -> impl Strategy<Value = Access> {
    prop_oneof![Just(Access::Deny), Just(Access::Read), Just(Access::Write)]
}

fn scope_strategy() -> impl Strategy<Value = Scope> {
    prop_oneof![Just(Scope::Subtree), Just(Scope::Exact)]
}

fn abs_path_strategy() -> impl Strategy<Value = PathBuf> {
    prop::collection::vec(
        prop_oneof![
            Just("work"),
            Just("work2"),
            Just("src"),
            Just("secret"),
            Just("nested"),
            Just("file.rs"),
            Just(".env"),
        ],
        1..5,
    )
    .prop_map(|segments| abs_path(&segments))
}

fn rule_strategy() -> impl Strategy<Value = Rule> {
    (abs_path_strategy(), scope_strategy(), access_strategy()).prop_map(|(path, scope, access)| {
        Rule {
            path,
            scope,
            access,
        }
    })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn approval_intersection_forms_a_bounded_meet_semilattice(
        a in approval_strategy(),
        b in approval_strategy(),
        c in approval_strategy(),
    ) {
        let ab = a.intersect(b);
        let ba = b.intersect(a);
        let ab_c = ab.intersect(c);
        let a_bc = a.intersect(b.intersect(c));

        prop_assert!(ab.is_subset_of(a));
        prop_assert!(ab.is_subset_of(b));
        prop_assert!(ab.is_subset_of(ba) && ba.is_subset_of(ab));
        prop_assert!(ab_c.is_subset_of(a_bc) && a_bc.is_subset_of(ab_c));
        let aa = a.intersect(a);
        prop_assert!(aa.is_subset_of(a) && a.is_subset_of(aa));

        for kind in [
            ApprovalKind::Sandbox,
            ApprovalKind::Rules,
            ApprovalKind::Permissions,
            ApprovalKind::Client,
        ] {
            prop_assert_eq!(ab.allows(kind), a.allows(kind) && b.allows(kind));
            prop_assert!(!a.intersect(Approval::Never).allows(kind));
            prop_assert_eq!(a.intersect(Approval::OnRequest).allows(kind), a.allows(kind));
        }
    }

    #[test]
    fn access_intersection_absorbs_deny_and_is_commutative_associative(
        a in access_strategy(),
        b in access_strategy(),
        c in access_strategy(),
    ) {
        prop_assert_eq!(a.intersect(b), b.intersect(a));
        prop_assert_eq!(a.intersect(a), a);
        prop_assert_eq!(a.intersect(b).intersect(c), a.intersect(b.intersect(c)));
        prop_assert_eq!(a.intersect(Access::Deny), Access::Deny);
        prop_assert_eq!(a.intersect(Access::Write), a);
        prop_assert_eq!(a.intersect(b).can_write(), a.can_write() && b.can_write());
        prop_assert_eq!(a.intersect(b).can_read(), a.can_read() && b.can_read());
    }

    #[test]
    fn filesystem_policy_is_order_independent_and_deny_rules_and_globs_cannot_be_reopened(
        default_access in access_strategy(),
        rules in prop::collection::vec(rule_strategy(), 0..12),
        probe in abs_path_strategy(),
        secret_parts in prop_oneof![
            Just(vec!["work", ".env"]),
            Just(vec!["work", "secret", "key.pem"]),
            Just(vec!["secret", ".env"]),
        ],
    ) {
        let globs = secret_deny_globs();
        let secret_file = abs_path(&secret_parts);

        let p1 = Policy {
            default: default_access,
            rules: rules.clone(),
            deny_globs: globs.clone(),
        };
        let mut reversed = rules.clone();
        reversed.reverse();
        let p2 = Policy {
            default: default_access,
            rules: reversed,
            deny_globs: globs,
        };
        let c1 = p1.compile().expect("compile p1");
        let c2 = p2.compile().expect("compile p2");
        prop_assert_eq!(c1.access(&probe), c2.access(&probe));

        // Explicit write rule cannot reopen a matching deny glob.
        let mut attempt_reopen = p1.clone();
        attempt_reopen.rules.push(Rule::exact(&secret_file, Access::Write));
        attempt_reopen.rules.push(Rule::subtree(&secret_file, Access::Write));
        let compiled_reopen = attempt_reopen.compile().expect("compile reopen");
        prop_assert_eq!(compiled_reopen.access(&secret_file), Access::Deny);

        // Exact Deny at a path beats any Read/Write rule at that same path.
        let mut with_deny = p1;
        with_deny.rules.push(Rule::exact(&probe, Access::Write));
        with_deny.rules.push(Rule::exact(&probe, Access::Deny));
        let compiled_deny = with_deny.compile().expect("compile deny");
        prop_assert_eq!(compiled_deny.access(&probe), Access::Deny);
    }

    #[test]
    fn subtree_write_never_leaks_into_sibling_prefix_or_denied_descendant(
        leaf in prop_oneof![Just("a.rs"), Just("nested/b.rs"), Just(".env")],
    ) {
        let work = abs_path(&["work"]);
        let sibling = abs_path(&["work2", leaf]);
        let denied_dir = abs_path(&["work", "private"]);
        let denied_child = abs_path(&["work", "private", leaf]);

        let policy = Policy {
            default: Access::Deny,
            rules: vec![
                Rule::subtree(&work, Access::Write),
                Rule::subtree(&denied_dir, Access::Deny),
            ],
            deny_globs: Vec::new(),
        }
        .compile()
        .expect("compile confinement policy");

        prop_assert_eq!(policy.access(&sibling), Access::Deny);
        prop_assert_eq!(policy.access(&denied_child), Access::Deny);
    }
}
