# Vendored: wasm_split_cli_support

| Item         | Value                                                                                  |
|--------------|----------------------------------------------------------------------------------------|
| Upstream     | https://github.com/WorldSEnder/wasm-split-prototype, `crates/wasm_split_cli` (crates.io) |
| Version      | 0.2.5, upstream commit `9c05e983e903ce16650ec3180d1d6c77c4c94666`                      |
| License      | MIT OR Apache-2.0 (the package ships no license files; `Cargo.toml` names them)        |
| Used by      | `teamcraft-web-bundle` (splits the web app's wasm), via `[patch.crates-io]`            |
| Why vendored | Splits whose downloads chunk merging never grows (the web budgets' modules)            |

## Why

wasm-split gives every set of split modules that share code a chunk of its own, then merges small
chunks to save requests (`src/merge.rs`). Its cost model gives every split the same load chance, so
it can't tell a module every guest's meeting loads (the browser's core, `engine`) from one a member
opens now and then. It merged chunks that only the calendar's engine and a member's dialogs share
into chunks the core imports: a guest's meeting downloaded the calendar's code (#2543), and any
area shared with the core could do the same.

## Changes against upstream 0.2.5

The first commit adding this directory is the crates.io package; `git log -p --
crates/vendor/wasm_split_cli_support` shows every change since.

1. `Options::isolated_splits`: split modules whose downloads merging never grows. A chunk merges
   only with one that the same isolated splits need, and into the main module only when all of them
   need it (`merge::may_merge`). Empty, nothing changes. `teamcraft-web-bundle` names `calls`,
   `engine`, `guest` and `session` (what the web budgets count).
2. `compute_split_modules` and `merge_chunks` take the isolated splits (by name, then by index).
3. `Cargo.toml`: an empty `[workspace]` table, so the copy builds and tests on its own (our
   workspace excludes `crates/vendor`).
4. Added this file.

## Upstream

Not proposed yet. Upstream would rather take a load chance per split (1 for one that always
loads) in `BernoulliCost`; that alone would still merge two always-loaded splits' chunks (a guest's
core and a member's app), which this rule doesn't.

## Updating

Re-apply change 1 to a new version (`merge_groups`' target filter), or drop this directory and the
`[patch.crates-io]` entry once upstream can keep a split's downloads.
