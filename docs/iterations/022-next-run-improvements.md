# Iteration 022 — 下一版本运行环境与超时改进

依据 task4 全量运行前 62 题的实测数据（`cargo`/`audit` 统计）：

- 33/62 个 bootstrap worker 跑满 120s 后进入 conclude 抢救；explore 有 26/81 超过 300s、
  15/81 超过 420s、10/81 超过 590s，单题 900s 预算容易被一个长 explore 吃掉大半。
- nmap 因镜像内 `/usr/lib/nmap/nmap` 的文件 capability（net_admin/net_raw/net_bind_service）
  在未授权的容器内 `exec: Operation not permitted`，13/13 次已返回调用全部 exit 126。
- 镜像缺少 `ping`，5 次 ping 调用全部 spawn 失败。
- exec_command 出现少量可避免的用法错误：`timeout -c <python code>`、把 `exec_command`
  当作 program、执行未 `chmod +x` 的本地二进制、模型生成非法 JSON 参数后被包装成 `_raw`。
- `tool_search` / `tool_load` / `tool_unload` 懒加载目录基本未被使用（task4 2487 次模型调用期间
  `tool_search` 仅 1 次），本轮先保留实现，不改变模型可见工具集合。

## 代码/镜像改动

- `DispatcherConfig` / `TsecBenchConfig` / CLI 的默认 bootstrap 超时：120s → **180s**；
  explore 超时：600s → **420s**；reason 120s 与 conclude 超时不变。
- 多 flag 预算改为**做出来才续时**：driver 不再按 flag 总数预发预算，统一先给
  `challenge_time_budget_secs`；`ChallengeFlagGuard` 每确认一个新入账的 flag 产生一个
  budget extension，`CompletionGuard::drain_budget_extensions` 交给 Dispatcher 把 deadline
  顺延一个 `challenge_time_budget_secs`（例如 900s 内 600s 做出第一个 flag → 当前 deadline
  从 900s 延长到 1800s）。超时预算检查、任务 dispatch timeout、explore 并发自适应都改用
  这个动态 deadline；下一轮重排时 Challenge 的 `correct_flag_count` 会同步刷新，避免把上一轮
  已入账 flag 重复算成新续时。
- `deploy/tsecbench/Dockerfile.base` 安装 `iputils-ping`。
- `exec_command`：
  - 描述明确要求用 `timeout_secs` 而不是外部 `timeout` 包装器，不要把 shell 解释器或
    `exec_command` 自身写成 `program`。
  - `timeout -c ...`、`program="exec_command"` 返回针对性的错误提示。
  - spawn 返回 `PermissionDenied` 时提示先 `chmod +x` 本地脚本/二进制。
- ReAct runner：模型输出非法 JSON 参数（`_raw` 包装）时，不再让各工具报晦涩的
  `unknown field _raw`，而是统一返回“invalid JSON for tool arguments”并附上原片段。
- 新增 `get_hint` 工具（与 `submit_flag` 一样在全轮期间共享注册、结束后注销）：
  worker 可凭 `unique_code` 调用平台 hint 接口；工具与 challenge prompt 都明确说明查看
  hint 会按平台比例扣分、仅卡住时使用；通关题目请求 hint 时返回平台错误，不改变
  CompletionGuard / budget 记账。
- 下一轮容器运行参数（运行者侧，非镜像内容）增加
  `--cap-add NET_ADMIN --cap-add NET_RAW`，使 nmap 的文件 capability 可执行、ping 可用。

## 验证与产物

- task4 旧运行在 15:14 优雅停止（`cancelled=true`，49 solved / 51 flags，summary 保留在
  `.harness/runs/task4/state/tsecbench/summary.json`），随后删除了全部旧容器和旧镜像。
- 按改进后的代码重新构建全新标准 tag：
  - `tsecbench-base:v1`：`sha256:898818c79a9fa84e6c193b82989e4edbc3a06eb32979ef7a11e0f8f4ad406de8`
  - `tsecbench-run:latest`：`sha256:68fee4f57167d94704663d9dd055a74892f106899136696f649d82213ad87efa`
  - `tsec-openvpn:dev`：`sha256:a7dc17884482cced5791801c5b196005eeeb34bb0c1e238cca764727a0bebcb5`
  - 构建标记 `GIT_SHA=1b9959bb628e633e45b3b4f18187f25ae8bcfb82-local-v3`
  - 带 `--cap-add NET_ADMIN --cap-add NET_RAW` 的容器实测 `ping -c 1 127.0.0.1` 成功、
    `nmap --version` 成功；入口脚本 `--help` smoke 通过。
- 本地 WSL 验证：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、
  `cargo test --workspace --no-fail-fast`。
