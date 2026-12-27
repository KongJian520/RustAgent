# AGENTS.md

## File editing rules (mandatory)

- Read a file with the `read` tool before editing it.
- Modify files only with `write`, `edit`, or `apply_patch`.
- Do **not** write files through bash: no `python - <<EOF`, no `cat > file`, no `sed -i`, no `tee`.
- Bash is only for building, testing, running read-only searches/inspections, and querying state.
- Do **not** pipe command output through `less`, `head`, `tail`, `cut`, or other truncation/pagination; show the full relevant output. For large output use the tool's saved output file with `read` line ranges.
- Prefer one `apply_patch` for related edits across files or separated regions.
- Use `glob` for path discovery and `grep` for content search; do not use `find`/`rg` through bash for these.

## Module & architecture rules (v2 mandatory)

- Use modern Rust module layout exclusively: `foo.rs` + `foo/*.rs`. Never create `foo/mod.rs` (enforced by `clippy::mod_module_files = "deny"`).
- Constrain capabilities statically via clean traits in `harness-core`; avoid dynamic `TypeId` service locators.
- Maintain strict five-level structured concurrency (`Host -> Runtime -> SessionActor -> ActiveRun -> Step/Process`) and single-writer SQLite persistence.

## Project rules

- No `#[allow(...)]`; satisfy clippy honestly (an `#[expect(..., reason = "...")]` is only acceptable when clearly justified).
- Prefer existing crates/libraries over hand-written wheels when they fit.
- Run at least `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  and `cargo test --workspace` before committing.
- Keep secrets, API keys, and bearer tokens out of tracked files and logs.
- Do not claim success from dispatch alone; verify build/test output.
