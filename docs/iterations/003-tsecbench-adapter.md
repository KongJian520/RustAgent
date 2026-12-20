# Iteration 003 — TSecBench 适配器（本地模式）+ CLI 入口

日期：2026-12-20

## 背景

用户在 TSecBench 创建了 **Tsecbench v1 · 本地 Agent 评测** 任务（63 题 / 74 flag /
总分 23,000）。我们只读取了题单，没有 start 容器；实际运行前需要模型 API key 和靶场 VPN。
本轮把「评测适配」做成不依赖具体题目内容的通用代码：核心 harness 内没有 TSecBench 字面量。

## 变更

- 新增 `crates/bench/tsecbench`（`harness-bench-tsecbench`）
  - `client.rs`：`TSecBenchClient` —— `list_challenges` / `start_challenge` / `get_hint` /
    `submit_flag` / `close_challenge`；`BENCHMARK_TOKEN` header 认证；业务错误
    `{code,message}` 映射为 `TSecError::Api`，提供 `is_duplicate()` / `is_transient()`。
  - `tool.rs`：`SubmitFlagTool`（tool 名 `submit_flag`，mutability network）临时注册进
    `ToolRegistry`，把平台返回的 correct / awarded / progress 作为 tool message 回给模型；
    `duplicate` 视为已得分，不报错。
  - `driver.rs`：`TsecBenchDriver` 顺序驱动题单：
    - `list_challenges` → 跳过 is_completed → 可按 `--challenge` 过滤 / `--limit` 截断；
    - start 对 `resource_unavailable`/5xx/网络错误做 3 次指数退避重试；
    - 每题建一个 `Board`：origin 注入题号、难度、分值、flag 数、题目描述、本次 start
      返回的 `container_addr`、submit_flag 说明；goal = 提交全部 flags；
    - 通过 `RunnerTaskExecutor`（真实 ReAct + tools）跑 `Dispatcher`；
    - 保存 `<code>.board.json` / `<code>.report.json` 到 `.harness/tsecbench/`；
    - **finally 式** 无论成功/失败都 close 容器并 unregister submit_flag；
    - solve 后再次 list 对账 correct_flag_count / is_completed，汇总为 `TsecBenchSummary`
      并写 `summary.json`。
- `crates/app` CLI 增加子命令：
  ```
  ai-harness tsecbench [--profile <p>]... [--state-dir <dir>]
      [--challenge <code>]... [--limit N]
      [--challenge-time-budget SEC] [--overall-time-budget SEC]
      [--max-iterations N] [--no-bootstrap]
  ```
  默认 profile 层叠：`base.toml` → `local-coding.toml` → `tsecbench.toml`；从环境读
  `BENCHMARK_BASE_URL` / `BENCHMARK_TOKEN`。
- 新增 `profiles/tsecbench.toml`（放宽 max_steps=80、timeout=1800s、context=128k）与
  `policy.tsecbench.toml`（`default_action=allow`，仅拦截灾难性磁盘操作）。
  **仅限一次性容器/VM 内使用**，不要在宿主机直接跑。
- 测试 `crates/bench/tsecbench/tests/mock_tsecbench.rs`：axum mock TSecBench server。
  - 客户端全端点 roundtrip、错误码与 duplicate 映射、错误 token；
  - `submit_flag` 工具回显 correct/awarded/progress/duplicate、空 flag 报错；
  - driver 全流程：临时 start 503 自动重试成功、4 个任务闭环、close 调用一次、
    容器回到 stopped、Board/Report/Summary 落盘且 origin 注入题号与容器地址。

## 验证

- `cargo test --workspace` 全绿（新增 bench 3 个集成测试）。

## 下一步（按优先级）

1. **真实模型联调**：需要用户提供模型 base_url / model / API key（本地开发推荐
   `DEEPSEEK_API_KEY`；托管评测需按 `.tsecbench.gw` 规则改地址）。
2. **联网跑真实题**：需要靶场 VPN（用户下载的 `.ovpn` 未落到 ~/Downloads，需要路径/配置）。
   在 Docker 内跑（需 `--cap-add NET_ADMIN` + `/dev/net/tun` 或宿主机 VPN）。
3. **Dockerfile**：一次性评测镜像（hosted 版 <3GB tar.gz），entrypoint 自动 `ai-harness tsecbench`。
4. 并发 explore / 两阶段 conclude / Web 黑板面板 / reason 去重与成本预算。

## 备注

- 之前创建的 live task（Tsecbench v1，task_202612mqulsxhr17）只调用了一次
  `GET /openapi/v1/challenges` 用于读题；未启动任何容器、未提交 flag。
