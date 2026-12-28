# AGENTS.md

## 文件编辑规则

- 修改文件前先用 `read` 阅读；只通过 `write` / `edit` / `apply_patch` 修改文件。
- Bash 只用于构建、测试、运行只读搜索/检查与查询状态。
- 不用 `cat` / `sed` / `python - <<EOF` / `tee` 等方式写文件。
- 优先用一次 `apply_patch` 处理跨文件或多处修改。

## 代码风格

- 格式以 `rustfmt.toml` 为准；提交前运行 `cargo fmt --all -- --check`。
- 通过 clippy 的全部 lint（含 pedantic），不使用 `#[allow(...)]`。
  确有必要时仅用 `#[expect(..., reason = "...")]`，并写清原因。
- 非测试代码不使用 `unwrap` / `expect` / `panic!` 处理可预期错误；
  错误应带足够上下文，并在边界处转换为适合调用方的错误类型。
- 使用 idiomatic Rust：清晰的类型与命名、借用优先、避免无谓 clone；
  不写重复的样板式抽象和过早的通用化。
- 公共项写清契约（`# Errors`、边界条件）；注释解释“为什么/约束”，不复述代码。
- 日志和错误信息不得包含凭据、密钥、token；调试输出遵守同样规则。
- 新增行为或修复缺陷时同步补测试；测试名说明场景与预期。

## 验证

提交前至少运行 `scripts/check.sh`（Rust fmt / clippy / test 与前端
typecheck / test / build），并修复由改动引入的问题。
