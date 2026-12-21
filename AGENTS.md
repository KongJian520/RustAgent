# AGENTS.md

## File editing rules (mandatory)

- Read a file with the `read` tool before editing it.
- Modify files only with `write`, `edit`, or `apply_patch`.
- Do **not** write files through bash: no `python - <<EOF`, no `cat > file`, no `sed -i`, no `tee`.
- Bash is only for building, testing, running read-only searches/inspections, and querying state.
- Prefer one `apply_patch` for related edits across files or separated regions.
- Use `glob` for path discovery and `grep` for content search; do not use `find`/`rg` through bash for these.

## Project rules

- No `#[allow(...)]`; satisfy clippy honestly (an `#[expect(..., reason = "...")]` is only acceptable when clearly justified).
- Prefer existing crates/libraries over hand-written wheels when they fit.
- Run at least `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  and `cargo test --workspace` before committing.
- Keep secrets, API keys, and bearer tokens out of tracked files and logs.
- Do not claim success from dispatch alone; verify build/test output.
