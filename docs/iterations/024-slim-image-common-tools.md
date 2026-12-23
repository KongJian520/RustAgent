# Iteration 024 — TSecBench 瘦身镜像补齐常用工具（3GB 限制）

日期：2026-12-23

## 背景

- 托管上传限制为 3GB，完整镜像（含 Ghidra/QEMU）为 5.06GB。
- task5 全量 session 统计显示：`exec_command` 占 73.3%，其中 `python3` + `curl`
  占 82.4%；`gdb/objdump/readelf/javap/jdb` 使用次数不高，但集中在已 solved 的
  二进制/利用题上。
- 仅删除 Ghidra 会连带移除 OpenJDK 依赖，`java/javac/javap/jdb` 全部消失；其中
  c-06（solved）使用 `javap` 11 次、`javac` 3 次，c-04（solved）使用 `jdb` 3 次，
  不能按低使用频率删除。

## 变更

- 删除 Ghidra 与 QEMU（apt / Nix 清单及对应提示词）。
- 在 `deploy/tsecbench/Dockerfile.base` 单独补回常用工具：
  - Java：`default-jdk-headless`（含 `javac/javap/jdb`）
  - 远程/隧道：`openssh-client`、`sshpass`、`socat`、`ncat`、`telnet`
  - 网络/诊断：`net-tools`、`iptables`、`xxd`、`bsdextrautils`
  - 数据/远程客户端：`redis-cli`、`tesseract-ocr`
  - Python 协议库：`pymysql`、`redis`、`scapy`、`ldap3`、`impacket`
- 为控制体积，没有加入 `gcc/g++/make` 与 `mysql` 客户端；MySQL 可通过
  `pymysql` 访问，Redis 同时保留 CLI 与 Python 客户端。
- `profiles/tsecbench.toml` 同步更新预装工具提示，避免模型尝试不存在的命令。

## 镜像

- 基础镜像：`tsecbench-base:slim-v3` / `tsecbench-base:v1`
  - ID：`sha256:2326697086162161e3c2959c48eb1a033ae876eb97925125a21282559cffe2e4`
  - 大小：2.70GB
- 运行镜像：`tsecbench-run:slim-v3` / `tsecbench-run:latest`
  - ID：`sha256:791991872cbaf884c68a4a5116cc8f613ce03fbf1d6a7ebadefc48e9ed18e347`
  - 大小：2.73GB（低于 3GB）
  - `GIT_SHA=6bc078a-slim-v3`
- 上传归档：`.harness/docker/tsecbench-run-slim-v3.tar.gz`（684.1MiB）

## 验证

- 容器内确认：`java/javac/javap/jdb`、`ssh/scp/sftp/ssh-keygen/sshpass`、
  `socat/ncat/nc/telnet`、`xxd/hexdump`、`route/netstat/ss/iptables`、
  `redis-cli`、`tesseract` 均在 PATH。
- Java 编译运行冒烟：`javac` + `java` 输出 `JAVA_OK`。
- Python 导入冒烟：`requests/paramiko/pymysql/redis/scapy/ldap3/impacket/pwn/cryptography`
  全部可导入。
- 带 `NET_ADMIN/NET_RAW` 能力运行 `nmap` 与 `ping` 正常。
- 确认 `ghidra/analyzeHeadless/qemu-user/qemu-x86_64` 已不存在。
- `docker load -i tsecbench-run-slim-v3.tar.gz` 成功，manifest 可加载。

## 说明

- 当前 TSecBench 上传镜像走 `Dockerfile.base` + `Dockerfile.app`（Debian/Kali）路径；
  `Dockerfile`（Nix）与 `flake.nix` 同步移除了 Ghidra/QEMU，但未为 Nix 路径补装上述工具。
- 旧版 `tsecbench-run:slim-check`（2.04GB，缺 JDK）和
  `tsecbench-run:prev-55f5243` 仍保留用于对比/回退。
