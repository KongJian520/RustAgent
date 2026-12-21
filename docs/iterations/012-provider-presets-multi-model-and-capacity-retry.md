# Iteration 012 — Provider 层多实例化 + 并发容量竞态修复

日期：2026-12-21

## harness-model-openai → harness-provider

- crate/package 改名 `harness-provider`；插件 id `model.openai` → `provider.openai`，
  `model.demo` → `provider.demo`（profiles / entrypoint / web inspector / tests 同步）。
- `provider.openai` 同一个插件内支持多个命名 OpenAI 兼容实例：

  ```toml
  [plugins."provider.openai"]
  enabled = true
  default = "flash"

  [[plugins."provider.openai".providers]]
  name = "flash"
  base_url = "http://10.126.126.2:7863/v1"
  default_model = "cn:deepseek-v4.1-flash"
  api_key_env = "AI_HARNESS_API_KEY"
  max_concurrency = 4
  ```

  每个实例独立 `api_key/api_key_env`、`timeout_secs`、`max_concurrency`（独立信号量）、
  `max_retries/retry_base_ms`；`default` 指向默认实例（缺省第一个）。
- 预设：`preset = "deepseek"` 内置官方 `base_url=https://api.deepseek.com/v1`、
  `default_model=deepseek-reasoner`、`api_key_env=DEEPSEEK_API_KEY`，只需（可）给 key。
- `provider.openai` manifest/mount 会把每个实例注册成 `capability::named(MODEL_PROVIDER, name)`，
  默认实例同时注册默认 `MODEL_PROVIDER`；提供 `resolve_named` 路由基础。

## 按任务选择 provider

- `TaskRequest.provider: Option<String>`；`DispatcherConfig` 增加
  `bootstrap_provider / reason_provider / explore_provider`；`TsecBenchConfig` 与 CLI
  `--bootstrap-provider/--reason-provider/--explore-provider` 透传。
- `RunnerTaskExecutor` 在 worker scope / conclude scope 解析指定 named `ModelProvider` 并
  `provide_local`，缺槽时给出明确错误；`runner.react` 仍只认 `dyn ModelProvider`。

## 修复真实并发运行暴露的容器槽竞态

第二轮真实并发运行（旧镜像）在收尾阶段出现：
- `close_challenge` 一次网络失败留下一个活跃容器（随后手工 close 清掉）；
- 其他题关闭后新题几乎立即 `start_challenge`，平台仍报 409
  `invalid_state: max active challenge instances reached (3)`，旧逻辑把 409 当永久失败，
  导致队列里剩余题瞬间连环失败。

修复：
- `TSecError::is_capacity_exhausted()` 识别 409 + max active 消息；
- `start_with_retry` 把容量耗尽当可重试：最多等 90s，0.5s→2s 退避，并响应 cancel；
  普通 transient 仍最多重试 2 次；
- 新增 `close_with_retry`（瞬态错误最多重试 3 次，0.5s→2s 退避），`run_one` 使用它。
- mock 测试加入一次容量 409 和一次 close 503，验证 start 3 次、close 2 次最终成功。

验证：fmt / strict clippy / workspace tests 全绿；0 个 `#[allow]`。
