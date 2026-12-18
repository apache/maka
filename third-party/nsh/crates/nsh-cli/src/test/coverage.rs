//! Merge VM snapshots by source counter and write an LCOV report.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    fmt::Write as _,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Context as _, bail};
use nsh_js::{CoverageSink, CoverageSnapshot, CoveredModule};

use crate::ui;

type Modules = BTreeMap<String, Option<CoveredModule>>;

#[derive(Clone)]
pub(super) struct Coverage {
    pub(super) root: PathBuf,
    modules: Arc<Mutex<Result<Modules, String>>>,
}

impl Coverage {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            modules: Arc::new(Mutex::new(Ok(Modules::new()))),
        }
    }

    pub(super) fn sink(&self) -> CoverageSink {
        let coverage = self.clone();
        CoverageSink::new(move |snapshot| coverage.merge(snapshot))
    }

    pub(super) fn merge(&self, snapshot: CoverageSnapshot) {
        let mut state = self.modules.lock().unwrap();
        let snapshot = match snapshot {
            Ok(snapshot) => snapshot,
            Err(err) => {
                if state.is_ok() {
                    *state = Err(err);
                }
                return;
            }
        };
        let Ok(modules) = &mut *state else { return };
        for module in snapshot {
            // A runner's snapshot comes over JSON: a count per point is not guaranteed.
            let malformed = module.points.len() != module.hits.len();
            match modules.entry(module.path.clone()) {
                Entry::Vacant(entry) => {
                    if malformed {
                        ui::warn(format!(
                            "coverage map changed during the run for {}",
                            module.path
                        ));
                    }
                    entry.insert((!malformed).then_some(module));
                }
                Entry::Occupied(mut entry) => {
                    let slot = entry.get_mut();
                    let Some(total) = slot else { continue };
                    if malformed || total.points != module.points {
                        ui::warn(format!(
                            "coverage map changed during the run for {}",
                            module.path
                        ));
                        *slot = None;
                        continue;
                    }
                    for (total, hits) in total.hits.iter_mut().zip(module.hits) {
                        *total += hits;
                    }
                }
            }
        }
    }

    pub(super) fn write(&self) -> anyhow::Result<()> {
        let state = self.modules.lock().unwrap();
        let modules = match &*state {
            Ok(modules) => modules,
            Err(err) => bail!("collect coverage: {err}"),
        };
        let mut report = String::new();
        let (mut lines_found, mut lines_hit) = (0, 0);
        let mut gaps = Vec::new();
        for (path, module) in modules {
            let Some(module) = module else { continue };
            let mut lines = BTreeMap::<u32, u64>::new();
            let mut functions = Vec::new();
            for ((line, name), hits) in module.points.iter().zip(module.hits.iter().copied()) {
                if let Some(name) = name {
                    functions.push((*line, name, hits));
                } else {
                    let line_hits = lines.entry(*line).or_default();
                    *line_hits = (*line_hits).max(hits);
                }
            }
            functions.sort_unstable();
            writeln!(report, "SF:{path}").unwrap();
            for (line, name, _) in &functions {
                writeln!(report, "FN:{line},{name}").unwrap();
            }
            for (_, name, hits) in &functions {
                writeln!(report, "FNDA:{hits},{name}").unwrap();
            }
            writeln!(report, "FNF:{}", functions.len()).unwrap();
            writeln!(
                report,
                "FNH:{}",
                functions.iter().filter(|(_, _, hits)| *hits > 0).count()
            )
            .unwrap();
            for (line, hits) in &lines {
                writeln!(report, "DA:{line},{hits}").unwrap();
            }
            let hit = lines.values().filter(|&&hits| hits > 0).count();
            writeln!(report, "LF:{}\nLH:{hit}\nend_of_record", lines.len()).unwrap();
            lines_found += lines.len();
            lines_hit += hit;
            let missed: Vec<u32> = lines
                .iter()
                .filter(|(_, hits)| **hits == 0)
                .map(|(line, _)| *line)
                .collect();
            let uncalled: Vec<&str> = functions
                .iter()
                .filter(|(_, _, hits)| *hits == 0)
                .map(|(_, name, _)| name.as_str())
                .collect();
            if !missed.is_empty() || !uncalled.is_empty() {
                gaps.push(gap_line(path, hit, lines.len(), &missed, &uncalled));
            }
        }
        let dir = self.root.join(".nsh/coverage");
        std::fs::create_dir_all(&dir).with_context(|| format!("create {}", ui::path(&dir)))?;
        let path = dir.join("lcov.info");
        std::fs::write(&path, &report).with_context(|| format!("write {}", ui::path(&path)))?;
        let summary = if report.is_empty() {
            "coverage: no source files counted".to_owned()
        } else if lines_found == 0 {
            "coverage: no lines counted".to_owned()
        } else {
            let percent = 100.0 * lines_hit as f64 / lines_found as f64;
            format!("line coverage {percent:.1}%")
        };
        ui::done(format!("{summary} ({})", ui::path(&path)));
        let shown = gaps.len().min(MAX_GAPS);
        for gap in &gaps[..shown] {
            ui::plain(gap);
        }
        if gaps.len() > shown {
            ui::plain(format!(
                "  … {} more files, see the report",
                gaps.len() - shown
            ));
        }
        Ok(())
    }
}

/// Files listed under the summary; the report holds the rest.
const MAX_GAPS: usize = 20;

/// One line per file that is not fully covered, for a person or an agent to act on without
/// reading the LCOV file: `path  hit/found lines  missed <ranges>  uncalled <names>`.
fn gap_line(path: &str, hit: usize, found: usize, missed: &[u32], uncalled: &[&str]) -> String {
    let mut line = format!("  {path}  {hit}/{found} lines");
    if !missed.is_empty() {
        line.push_str("  missed ");
        let mut first = true;
        let mut i = 0;
        while i < missed.len() {
            let start = missed[i];
            let mut end = start;
            while i + 1 < missed.len() && missed[i + 1] == end + 1 {
                i += 1;
                end = missed[i];
            }
            if !first {
                line.push(',');
            }
            first = false;
            if start == end {
                write!(line, "{start}").unwrap();
            } else {
                write!(line, "{start}-{end}").unwrap();
            }
            i += 1;
        }
    }
    if !uncalled.is_empty() {
        write!(line, "  uncalled {}", uncalled.join(",")).unwrap();
    }
    line
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use nsh_js::CoveredModule;

    use super::Coverage;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("nsh-cov-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    type Points<'a> = &'a [(u32, Option<&'a str>)];

    fn module(path: &str, points: Points<'_>, hits: &[u64]) -> CoveredModule {
        let points: Vec<(u32, Option<&str>)> = points.to_vec();
        serde_json::from_value(serde_json::json!({
            "path": path,
            "points": points,
            "hits": hits,
        }))
        .unwrap()
    }

    fn merge_and_read_lcov(root: &Path, snapshots: &[Vec<CoveredModule>]) -> String {
        let cov = Coverage::new(root.to_path_buf());
        for snapshot in snapshots {
            cov.merge(Ok(snapshot.clone()));
        }
        cov.write().unwrap();
        std::fs::read_to_string(root.join(".nsh/coverage/lcov.info")).unwrap()
    }

    #[test]
    fn gap_line_folds_consecutive_lines_into_ranges() {
        assert_eq!(
            super::gap_line("src/a.tsx", 3, 9, &[2, 3, 4, 7, 9, 10], &["load", "save"]),
            "  src/a.tsx  3/9 lines  missed 2-4,7,9-10  uncalled load,save"
        );
        assert_eq!(
            super::gap_line("b.ts", 1, 1, &[], &["f"]),
            "  b.ts  1/1 lines  uncalled f"
        );
    }

    #[test]
    fn a_module_without_a_count_per_point_is_dropped() {
        let dir = TempDir::new("malformed");
        let lcov = merge_and_read_lcov(
            dir.path(),
            &[vec![
                module("bad.ts", &[(1, None), (2, None)], &[1]),
                module("good.ts", &[(3, None)], &[2]),
            ]],
        );
        assert_eq!(
            lcov,
            "SF:good.ts\nFNF:0\nFNH:0\nDA:3,2\nLF:1\nLH:1\nend_of_record\n"
        );
    }

    fn permutations(len: usize) -> Vec<Vec<usize>> {
        match len {
            0 => vec![vec![]],
            1 => vec![vec![0]],
            2 => vec![vec![0, 1], vec![1, 0]],
            3 => vec![
                vec![0, 1, 2],
                vec![0, 2, 1],
                vec![1, 0, 2],
                vec![1, 2, 0],
                vec![2, 0, 1],
                vec![2, 1, 0],
            ],
            _ => unreachable!("bounded to <= 3"),
        }
    }

    fn assert_order_and_grouping_invariant(
        root: &Path,
        snapshots: &[Vec<CoveredModule>],
    ) -> String {
        let flat = vec![snapshots.iter().flatten().cloned().collect::<Vec<_>>()];
        let baseline = merge_and_read_lcov(root, &flat);

        for perm in permutations(snapshots.len()) {
            let reordered: Vec<Vec<CoveredModule>> =
                perm.iter().map(|&idx| snapshots[idx].clone()).collect();
            let actual = merge_and_read_lcov(root, &reordered);
            assert_eq!(
                actual, baseline,
                "snapshot order {perm:?} changed lcov output"
            );
        }

        if snapshots.len() == 3 {
            let left_grouped = vec![
                snapshots[0]
                    .iter()
                    .chain(snapshots[1].iter())
                    .cloned()
                    .collect(),
                snapshots[2].clone(),
            ];
            let right_grouped = vec![
                snapshots[0].clone(),
                snapshots[1]
                    .iter()
                    .chain(snapshots[2].iter())
                    .cloned()
                    .collect(),
            ];
            assert_eq!(merge_and_read_lcov(root, &left_grouped), baseline);
            assert_eq!(merge_and_read_lcov(root, &right_grouped), baseline);
        }

        baseline
    }

    #[test]
    fn p1_bounded_single_file_hit_vectors_are_order_and_grouping_invariant() {
        let dir = TempDir::new("p1-single");
        let two_point_shapes: [&[(u32, Option<&str>)]; 2] =
            [&[(5, None), (5, None)], &[(5, None), (5, Some("fn_a"))]];
        for points in two_point_shapes {
            // Exhaustive 2 points x 3 snapshots x {0, 1, 2} = 3^6 = 729 cases x 6 permutations.
            for code in 0..729usize {
                let mut n = code;
                let mut snapshots = Vec::with_capacity(3);
                for _ in 0..3 {
                    let h0 = (n % 3) as u64;
                    n /= 3;
                    let h1 = (n % 3) as u64;
                    n /= 3;
                    snapshots.push(vec![module("a.ts", points, &[h0, h1])]);
                }
                assert_order_and_grouping_invariant(dir.path(), &snapshots);
            }
        }

        let three_point_shapes: [&[(u32, Option<&str>)]; 2] = [
            &[(2, None), (5, None), (5, None)],
            &[(2, Some("f")), (5, None), (5, Some("g"))],
        ];
        for points in three_point_shapes {
            // Exhaustive 3 points x 2 snapshots x {0, 1, 2} = 3^6 = 729 cases.
            for code in 0..729usize {
                let mut n = code;
                let mut snapshots = Vec::with_capacity(2);
                for _ in 0..2 {
                    let h0 = (n % 3) as u64;
                    n /= 3;
                    let h1 = (n % 3) as u64;
                    n /= 3;
                    let h2 = (n % 3) as u64;
                    n /= 3;
                    snapshots.push(vec![module("a.ts", points, &[h0, h1, h2])]);
                }
                assert_order_and_grouping_invariant(dir.path(), &snapshots);
            }
        }
    }

    #[test]
    fn p1_bounded_multi_file_subsets_orders_and_groupings_are_invariant() {
        let dir = TempDir::new("p1-multi");
        let file_specs: [(&str, Points<'_>); 3] = [
            ("z.ts", &[(1, None)]),
            ("a.tsx", &[(3, Some("App")), (4, None)]),
            ("m/util.ts", &[(7, None), (7, None), (9, Some("helper"))]),
        ];

        // Fixed-seed deterministic enumeration across <=3 files x <=3 points x {0,1,2} x <=3 snapshots,
        // varying which files appear in each snapshot, intra-snapshot file ordering, and snapshot order.
        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next_u64 = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed
        };

        for snapshot_count in 1..=3usize {
            for case_idx in 0..48usize {
                let mut snapshots = Vec::with_capacity(snapshot_count);
                for snap_idx in 0..snapshot_count {
                    let mut present = Vec::new();
                    for (file_idx, (path, points)) in file_specs.iter().enumerate() {
                        // Cover full-presence corners first, then deterministic subset masks.
                        let include = match case_idx {
                            0 => true,
                            1 => snap_idx == file_idx % snapshot_count,
                            _ => ((next_u64() >> 32) % 4) != 0,
                        };
                        if !include {
                            continue;
                        }
                        let hits: Vec<u64> = (0..points.len())
                            .map(|pt_idx| match case_idx {
                                0 => ((snap_idx + file_idx + pt_idx) % 3) as u64,
                                1 => 2,
                                _ => (next_u64() >> 30) % 3,
                            })
                            .collect();
                        present.push(module(path, points, &hits));
                    }
                    // Permute module order inside the snapshot as well.
                    let module_perms = permutations(present.len());
                    let chosen = &module_perms[(case_idx + snap_idx) % module_perms.len()];
                    let permuted = chosen.iter().map(|&i| present[i].clone()).collect();
                    snapshots.push(permuted);
                }
                assert_order_and_grouping_invariant(dir.path(), &snapshots);
            }
        }
    }

    #[test]
    fn p2_line_aggregation_format_sf_order_and_mismatch_isolation() {
        let dir = TempDir::new("p2-format");
        let snap1 = vec![
            module(
                "z.ts",
                &[
                    (8, Some("later")),
                    (3, Some("unused")),
                    (3, Some("alpha")),
                    (10, None),
                    (10, None),
                    (10, Some("fnOnTen")),
                    (12, None),
                ],
                &[1, 0, 0, 1, 0, 0, 0],
            ),
            module("drop_points.ts", &[(1, None)], &[1]),
            module("drop_hits.ts", &[(1, None)], &[1]),
            module("a.ts", &[(2, None)], &[0]),
        ];
        let snap2 = vec![
            module("a.ts", &[(2, None)], &[2]),
            module("drop_points.ts", &[(2, None)], &[1]),
            module("drop_hits.ts", &[(1, None)], &[1, 2]),
            module(
                "z.ts",
                &[
                    (8, Some("later")),
                    (3, Some("unused")),
                    (3, Some("alpha")),
                    (10, None),
                    (10, None),
                    (10, Some("fnOnTen")),
                    (12, None),
                ],
                &[0, 0, 0, 0, 2, 1, 0],
            ),
        ];
        let snap3 = vec![
            module("drop_points.ts", &[(1, None)], &[1]),
            module("a.ts", &[(2, None)], &[1]),
        ];

        let expected = "\
SF:a.ts
FNF:0
FNH:0
DA:2,3
LF:1
LH:1
end_of_record
SF:z.ts
FN:3,alpha
FN:3,unused
FN:8,later
FN:10,fnOnTen
FNDA:0,alpha
FNDA:0,unused
FNDA:1,later
FNDA:1,fnOnTen
FNF:4
FNH:2
DA:10,2
DA:12,0
LF:2
LH:1
end_of_record
";

        let snapshots = [snap1, snap2, snap3];
        for perm in permutations(snapshots.len()) {
            let reordered: Vec<Vec<CoveredModule>> =
                perm.iter().map(|&idx| snapshots[idx].clone()).collect();
            let actual = merge_and_read_lcov(dir.path(), &reordered);
            assert_eq!(
                actual, expected,
                "mismatch/format failed for order {perm:?}"
            );
        }
    }
}
