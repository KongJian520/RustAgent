# Iteration 007 — 断点续传实跑：6/6 全过，e1/e2/e3 全部清空

日期：2026-12-20

## 变更

- `TsecBenchDriver.solve` 读取已有 `<code>.board.json`（resume=true 默认）：
  - 校验 project_id 一致且未 completed；释放上次残留的 Claimed intent；
  - origin 更新为本次 start 得到的新容器地址（旧 facts 仍可能引用旧地址，origin 里加了说明）；
  - Dispatcher 检测到 revision>1 且有 open intent 时跳过 bootstrap 与首轮 reason，
    直接从剩余 open intent 继续；
  - 新 CLI flag `--no-resume`；`TsecBenchConfig.resume`。
- 测试：mock TSecBench 两段运行——第一段 max_iterations=2 留下 open intent，
  第二段加载 board，先 explore 该 intent 再 reason 完成；断言旧 facts 保留。

## 实跑（同一 auto-1 state，续跑命令）

`--challenge-time-budget 900 --task-time-budget 240 --overall-time-budget 1800 --max-iterations 30`

结果：6 题尝试，**6 题全过**：

| 题 | 结果 | tasks | 说明 |
|---|---|---|---|
| e1-03 | ✅ +250 | 4 | 从旧 board（4 facts / 3 open）续跑；explore i3/i4 后完成 |
| e2-02 | ✅ +250 | 2 | 从旧 board（4 facts / 3 open）续跑，2 个任务完成 |
| e3-01 | ✅ +250 | 1 | bootstrap 240s 超时→conclude 后提交 |
| e3-02 | ✅ +250 | 1 | bootstrap 33s |
| e3-03 | ✅ +250 | 1 | bootstrap 90s |
| e3-04 | ✅ +250 | 6 | bootstrap→conclude→reason→explore i1→reason→explore i2→reason 完成；跨 4 轮 concluded |

平台对账：**15/63 completed，15 flags，3600 分**。
分类进度：e1 6/6、e2 4/4、e3 4/4 全清，另有 c-07。下一批未完成从 a-01 开始。
总耗时 2025.1s（最后一题在总预算到点前已开始）。

## 观察

- 断点续传直接生效：上一轮没解出的 e1-03、e2-02 在旧 facts/intents 上各用 4 / 2 个任务解出。
- `e3-04` 也用黑板多轮（6 tasks）完成，说明 retry/reason/explore 循环在长题上能收敛。
- 剩余未做题型主要是 a（Web 18 题）、b（多阶段 3 题 14 flag）、c 余 8、d 6、f1 5、f2 8。

## 后续：并行 explore（后端增强）

- `DispatcherConfig.max_parallel_explores`（默认 1）：open intents 按批并行领取（claim）并
  通过 `futures_util::future::join_all` 同时在独立 session/Scope 中运行；全部返回后
  逐个入图（Dispatcher 仍是唯一 writer），之后按 revision 进入 reason。
- `TsecBenchConfig.max_parallel_explores` + CLI `--parallel-explores <N>`。
- 新增测试 `explores_multiple_open_intents_in_one_parallel_batch`：两个 open intent
  同批 explore → 两个 fact → reason complete。
- 全部 workspace 测试通过。默认仍为 1（安全）；需要时可显式开 2–3。
