## Summary

<!-- The problem this solves and the outcome it produces. If the approach
is not the obvious one, say why. -->

Fixes #

<!-- Delete the line above if this PR closes no issue. Use "Refs #N" instead
when an issue is context only. -->

## Verification

<!-- PR CI (`PR Check / test`) runs fast, zero-compile checks only—it does
NOT run formatting, `just typecheck`, or Rust/JS compilation and test suites.
Before marking Ready for Review, run the relevant checks locally for your
changed surface (e.g. `just fmt-check`, `just typecheck`, `just test-js`,
affected `cargo nextest run -p <crate>`) and record the exact commands and
results below. Name relevant checks you did not run. For user-visible
changes, attach the lightest evidence that demonstrates the behavior
(screenshot, recording, or command output). -->

<!--
Add a section only when it changes how this PR should be reviewed,
released, or operated, and name it after the real risk: e.g.
Breaking change, Migration, Rollout, Root cause, Security, Review focus.
If work intentionally remains, open as a draft and track it with a
task list under its own section.
-->

## AI use

Select exactly one:

- [ ] No generative tool made a substantive contribution
- [ ] Generative tooling made a substantive contribution

<!-- If the second option applies, name the tool(s) and briefly describe their
scope. If AI authored material contribution content, add Generated-by trailers
to the affected commits and ensure the final squash commit retains the trailer.
Note: per CONTRIBUTING.md, please do not use Grok to generate contributions to
Maka pending clarification of its terms of use. -->

Tool(s) and scope:

## Checklist

- [ ] Any added or updated tests follow `docs/testing-architecture.md` (pure-core invariants or real-boundary checks only; no white-box mock tests for coverage)
- [ ] Format, typecheck, and affected compile/test suites pass locally (PR CI runs fast checks only)

Does this PR entail a breaking change or persisted-data migration?

- [ ] Yes — describe user/data impact, in-place migration, and `upgrade_compat.rs` coverage under Summary above
- [ ] No

Does this PR entail a change in behavior?

- [ ] Yes — described under Summary above
- [ ] No
