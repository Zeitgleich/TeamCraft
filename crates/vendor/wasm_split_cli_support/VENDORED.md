# Vendored: wasm_split_cli_support

| Item         | Value                                                                                  |
|--------------|----------------------------------------------------------------------------------------|
| Upstream     | https://github.com/WorldSEnder/wasm-split-prototype, `crates/wasm_split_cli` (crates.io) |
| Version      | 0.2.5, upstream commit `9c05e983e903ce16650ec3180d1d6c77c4c94666`                      |
| License      | MIT OR Apache-2.0 (the package ships no license files; `Cargo.toml` names them)        |
| Used by      | `teamcraft-web-bundle` (splits the web app's wasm), via `[patch.crates-io]`            |
| Why vendored | Splits whose downloads chunk merging never grows (the web budgets' modules); exports    |
|              | that root nothing (SQLite's libc hooks, `web-sqlite`)                                   |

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
   `engine`, `guest`, `session` and `sql_store` (what the web budgets count).
2. `compute_split_modules` and `merge_chunks` take the isolated splits (by name, then by index).
3. `Options::internal_exports` (and `--internal-export` in the CLI): exported functions that
   nothing outside the module calls. rustc exports every `#[no_mangle] extern "C"` function of a
   binary; sqlite-wasm-rs has those for SQLite's libc and OS hooks, and `sqlite3_os_init` reaches
   `sqlite3_initialize`, so as a root of the main module it kept all of SQLite there (373 kB gzip)
   although only the `sql_store` split calls it. These functions are no roots
   (`get_main_module_roots`, `get_internal_export_funcs`; a function also exported under another
   name stays one) and keep their export only in the main module (`emit.rs`). Empty, nothing
   changes. `teamcraft-web-bundle` names sqlite-wasm-rs's shims. Test:
   `tests/internal_exports_end_to_end.rs`.
4. `Cargo.toml`: an empty `[workspace]` table, so the copy builds and tests on its own (our
   workspace excludes `crates/vendor`).
5. Added this file.

## Upstream

Change 3: an issue with a minimal repro is drafted for upstream (the PR that added it says where); link it here once filed. Upstream
could also tell such exports apart itself (no wasm-bindgen export, not a split export), but only the
caller knows that no host code calls them, hence an option.

Change 1: not proposed yet. Upstream would rather take a load chance per split (1 for one that always
loads) in `BernoulliCost`; that alone would still merge two always-loaded splits' chunks (a guest's
core and a member's app), which this rule doesn't.

## Updating

Re-apply changes 1 and 3 to a new version (`merge_groups`' target filter; the main roots and the
export filter), or drop this directory and the `[patch.crates-io]` entry once upstream can keep a
split's downloads and leave internal exports unrooted.
