//! A QuickJS snapshot of the counters installed by `nsh test --coverage`.

use std::{fmt, sync::Arc};

use rquickjs::{Array, CatchResultExt as _, Ctx};
use serde::{Deserialize, Serialize};

/// The global array of coverage records in an instrumented bundle.
#[doc(hidden)]
pub const COVERAGE_GLOBAL: &str = "__nsh_test_coverage";

/// A counter's original one-based line and, for function entries, its name.
#[doc(hidden)]
pub type CoveragePoint = (u32, Option<String>);

/// One evaluated module's coverage, with one count for each point.
#[doc(hidden)]
#[derive(Debug, PartialEq, Eq, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CoveredModule {
    /// The source path relative to the app directory.
    pub path: String,
    /// Positions in counter order.
    pub points: Vec<CoveragePoint>,
    /// The count at each position.
    pub hits: Vec<u64>,
}

/// Coverage from one QuickJS context, or an error reading its counters.
#[doc(hidden)]
pub type CoverageSnapshot = Result<Vec<CoveredModule>, String>;

/// Receives one snapshot on the engine thread before the context is retired.
#[doc(hidden)]
#[derive(Clone)]
pub struct CoverageSink(Arc<dyn Fn(CoverageSnapshot) + Send + Sync>);

impl CoverageSink {
    /// Calls `receive` when a covered VM stops.
    pub fn new(receive: impl Fn(CoverageSnapshot) + Send + Sync + 'static) -> Self {
        Self(Arc::new(receive))
    }

    pub(crate) fn collect(self, cx: Ctx<'_>) {
        let snapshot = (|| {
            let Some(records) = cx.globals().get::<_, Option<Array>>(COVERAGE_GLOBAL)? else {
                return Ok(Vec::new());
            };
            records
                .iter::<Array>()
                .map(|record| {
                    let record = record?;
                    Ok((
                        record.get::<String>(0)?,
                        record.get::<String>(1)?,
                        record.get::<Vec<u64>>(2)?,
                    ))
                })
                .collect::<rquickjs::Result<Vec<_>>>()
        })()
        .catch(&cx)
        .map_err(|err| err.to_string())
        .and_then(|records| {
            records
                .into_iter()
                .map(|(path, map, hits)| {
                    let points = serde_json::from_str::<Vec<_>>(&map)
                        .map_err(|err| format!("coverage map for {path}: {err}"))?;
                    if points.len() != hits.len() {
                        return Err(format!("coverage counters do not match the map for {path}"));
                    }
                    Ok(CoveredModule { path, points, hits })
                })
                .collect()
        });
        (self.0)(snapshot);
    }
}

impl fmt::Debug for CoverageSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CoverageSink").finish_non_exhaustive()
    }
}
