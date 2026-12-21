# Iteration 011 — 彻底版 Scope-local Interceptor 链

日期：2026-12-21

按「更彻底但更大」的方案重做 interceptor 作用域：

- `InterceptorRegistry` 增加 `parent`：`register/unregister` 只写本层；`run` / `len`
  沿祖先链合并（根→叶），按 `(priority, depth, id)` 排序。`Scope::fork` 用
  `interceptors.child()` 创建子 registry，不再共享同一个 map。
- 子 Scope 的 hook 只作用于自身及后代，不再泄漏到父/兄弟作用域；future 被 drop 时
  其本地 registry 随 Scope 释放，不再依赖显式 dispose 才注销（泄漏的结构性根因消除）。
- 跨插件全局 hook（policy 门禁）改走显式 `Scope::intercept_global`：注册到 root 的
  registry（对所有作用域生效），但 cleanup 仍绑定插件自身 scope，插件卸载时注销。
  `harness-policy` 已切到该 API。
- 新增/更新测试：父 hook 被子 scope 继承、兄弟互不影响；dispose 后本地 hook 消失；
  policy hook 通过 global 注册对 agent scope 生效且插件 dispose 后失效。
- `cargo fmt --check` / `clippy --workspace --all-targets -- -D warnings` / `cargo test --workspace`
  全绿；仍 0 个 `#[allow]`（仅剩 context 的 1 个原有 `#[expect]`）。
