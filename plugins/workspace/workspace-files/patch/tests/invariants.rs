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

//! Protected Layer-1 patch parser & applier invariants for `apply-patch`.

use apply_patch::{PatchOperation, apply_update, parse_patch};
use proptest::prelude::*;

fn line_strategy() -> impl Strategy<Value = String> {
    "[a-zA-Z0-9 _.,:;!?()=+-]{1,32}"
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn parse_patch_never_panics_on_arbitrary_input(raw in ".*") {
        let _ = parse_patch(&raw);
    }

    #[test]
    fn update_patch_roundtrips_and_preserves_line_endings(
        prefix in prop::collection::vec(line_strategy(), 1..6),
        old_mid in prop::collection::vec(line_strategy(), 1..4),
        new_mid in prop::collection::vec(line_strategy(), 0..4),
        suffix in prop::collection::vec(line_strategy(), 1..6),
        use_crlf in any::<bool>(),
        trailing_newline in any::<bool>(),
    ) {
        let eol = if use_crlf { "\r\n" } else { "\n" };

        // Make lines unique by tagging each line index so seek_sequence anchors unambiguously.
        let tagged_prefix: Vec<String> = prefix
            .iter()
            .enumerate()
            .map(|(i, s)| format!("P{i}:{s}"))
            .collect();
        let tagged_old: Vec<String> = old_mid
            .iter()
            .enumerate()
            .map(|(i, s)| format!("O{i}:{s}"))
            .collect();
        let tagged_new: Vec<String> = new_mid
            .iter()
            .enumerate()
            .map(|(i, s)| format!("N{i}:{s}"))
            .collect();
        let tagged_suffix: Vec<String> = suffix
            .iter()
            .enumerate()
            .map(|(i, s)| format!("S{i}:{s}"))
            .collect();

        let mut source_lines = Vec::new();
        source_lines.extend(tagged_prefix.iter().cloned());
        source_lines.extend(tagged_old.iter().cloned());
        source_lines.extend(tagged_suffix.iter().cloned());
        let mut source = source_lines.join(eol);
        if trailing_newline {
            source.push_str(eol);
        }

        let mut expected_lines = Vec::new();
        expected_lines.extend(tagged_prefix.iter().cloned());
        expected_lines.extend(tagged_new.iter().cloned());
        expected_lines.extend(tagged_suffix.iter().cloned());
        let mut expected = expected_lines.join(eol);
        // apply_update normalizes output to end with the source file's line ending.
        expected.push_str(eol);

        let mut patch = String::from("*** Begin Patch\n*** Update File: demo.txt\n@@\n");
        patch.push_str(&format!(" {}\n", tagged_prefix.last().unwrap()));
        for line in &tagged_old {
            patch.push_str(&format!("-{line}\n"));
        }
        for line in &tagged_new {
            patch.push_str(&format!("+{line}\n"));
        }
        patch.push_str(&format!(" {}\n*** End Patch\n", tagged_suffix[0]));

        let ops = parse_patch(&patch).expect("valid generated patch must parse");
        prop_assert_eq!(ops.len(), 1);
        let PatchOperation::Update { chunks, .. } = &ops[0] else {
            prop_assert!(false, "expected PatchOperation::Update");
            unreachable!();
        };

        let applied = apply_update(&source, chunks).expect("apply_update must succeed");
        prop_assert_eq!(applied, expected);
    }
}
