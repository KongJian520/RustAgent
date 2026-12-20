# Iteration 008 — 懒加载安全工具目录（tool_search / tool_load / tool_unload）

日期：2026-12-20

## 设计

- `LocalToolRegistry` 拆出 visible（送进每次模型请求 schema 的工具）与 hidden catalog
  两层：`register_lazy()` 只进目录，不占上下文。
- 三个常驻 meta-tool：
  - `tool_search(query, limit?)`：按名称/描述关键词检索目录，返回 `- [lazy|loaded] 名称 — 摘要`；
    `query="*"` 列出全部；不返回完整 schema。
  - `tool_load(name)`：把匹配目录工具移入 visible，下一轮模型请求的 tools 列表出现完整 schema。
  - `tool_unload(name)`：卸载回目录，释放上下文。
- 新增 `CliTool`：argv 直执行（不经 shell）、超时/取消/进程组回收、大输出落盘，用于把预装
  CLI 安全工具注册成懒加载 tool。

## 懒加载工具（9 个，初始不占上下文）

| tool | binary | 默认超时 |
|---|---|---|
| `nmap_scan` | nmap | 300s |
| `sqlmap_scan` | sqlmap | 300s |
| `ffuf_fuzz` | ffuf | 240s |
| `gobuster_scan` | gobuster | 240s |
| `dirb_scan` | dirb | 240s |
| `whatweb_scan` | whatweb | 120s |
| `hydra_attack` | hydra | 240s |
| `smbclient_enum` | smbclient | 120s |
| `gdb_batch` | gdb | 120s |

Dockerfile 额外安装：sqlmap ffuf gobuster dirb whatweb hydra smbclient（镜像 1.79GB）。
始终可见：fs_read/write/edit/list/search、shell_exec、tool_search/load/unload
（TSecBench 每题临时再有 submit_flag）。

## 验证

- 单元测试：lazy 不进入 `specs()`、search 命中、load 后 visible、search 标 loaded、
  unload 后恢复、builtin 不可 unload。
- `cargo test --workspace` 全绿；镜像重建成功，`nmap/sqlmap/ffuf/gobuster/dirb/whatweb/hydra/smbclient/gdb`
  与 `/usr/share/dirb/wordlists/common.txt` 均存在。
- 说明：正在运行的 auto2 容器用的是上一版镜像（不含懒加载目录），下一轮启动时自动生效。
