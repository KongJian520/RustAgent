# Iteration 004 — TSecBench 一次性评测镜像（本地模式）

日期：2026-12-20

## 变更

- 新增 `deploy/tsecbench/Dockerfile`（多阶段）：
  - build：`rust:1-bookworm`，`cargo build --release --locked -p ai-harness --bin ai-harness`；
  - runtime：`debian:bookworm-slim` + 常用攻防工具链（curl/wget/jq/git/python3/pip/
    build-essential/gcc/gdb/strace/binutils/nmap/netcat/openssl/sqlite3/tcpdump/nodejs/npm 等）
    + pip `requests`、`pycryptodome`、`pwntools`。
- 新增 `deploy/tsecbench/entrypoint.sh`：
  - 必填 `BENCHMARK_BASE_URL` / `BENCHMARK_TOKEN`；缺失直接退出并提示；
  - 可选 `AI_HARNESS_MODEL_BASE_URL`、`AI_HARNESS_MODEL`、`AI_HARNESS_API_KEY`
    （导出为 `DEEPSEEK_API_KEY`）；未给时沿用 profile 默认；
  - 生成 `/tmp/ai-harness-overlay.toml`：覆盖 model.openai 的地址/模型、把
    tools.local 的 workspace 固定为 `/workspace`、policy 指向
    `/app/policy.tsecbench.toml`、关闭 web 插件；
  - 启动 `ai-harness tsecbench -p base.toml -p local-coding.toml -p tsecbench.toml -p overlay "$@"`，
    镜像启动即自动解题（hosted 评测要求）；`AI_HARNESS_ENTRYPOINT_SHELL=1` 可切到 /bin/sh 调试。
- 新增 `.dockerignore`（排除 target/.git/.harness/.idea/docs）。

## 验证

- `docker build -f deploy/tsecbench/Dockerfile -t ai-harness-tsecbench:dev .` 成功；
  本机（linux/arm64）镜像未压缩大小 **1.46GB**。
- `docker run --rm … --help` 输出正常；`nmap/python3/node/gdb/curl` 与
  `import pwn,requests,Crypto` 均可用。
- 用宿主机 Python mock TSecBench 服务 + `--add-host=host.docker.internal:host-gateway`
  跑完整容器入口：boot kernel（6 个本地工具、policy、context、react、存储全部挂载），
  driver list → start → 2 个任务（认为 model 端点不可用 → NoProgress）→ close →
  写 summary，`docker_rc=0`，mock 记录 `starts=1 closes=1`。
- `cargo test --workspace` 仍全绿。

## 未完成 / 下一步

- 镜像为 **linux/arm64**（适配本机 Docker）；托管平台通常要 **linux/amd64** 且上传
  `.tar.gz` ≤3GB：需要 `docker buildx build --platform linux/amd64` 并导出压缩包。
- 还没做真实模型调用（环境中没有任何 API key；用户说会提供）。
- 还没连靶场 VPN（`~/Downloads` 没有 `.ovpn`）；本地模式下由运行者提供 VPN。
- 并发 explore / conclude 二阶段 / Web 黑板面板尚未实现。
