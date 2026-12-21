# 性能基准

可重复的合成数据基准：不读取任何真实会话，不向仓库写入大文件；脚本在临时目录生成 jsonl，用 release 二进制扫描并报告耗时与峰值内存。

## 用法

```bash
cargo build --release --locked
bash -n scripts/bench.sh
scripts/bench.sh                               # 默认 50 会话 × 50 轮（≈ 10000 行，约 3 MB）
scripts/bench.sh --sessions 10 --turns 20      # 小规模冒烟
scripts/bench.sh --sessions 50 --turns 200     # 更大规模（≈ 40000 行）
scripts/bench.sh --json                        # 单行 JSON，便于记录/对比
scripts/bench.sh --keep                        # 保留临时目录查看生成的 jsonl
```

每个会话 = `TURNS` 轮，每轮固定 4 行（用户指令 / 助手文本+tool_use / tool_result / 助手总结），其中每 7 轮插入纠正词、每 11 轮插入工具失败，覆盖返工与失败统计路径。命令为：

```bash
target/release/prompt-lens scan --source generic --path <临时目录>
```

默认：`SESSIONS=50`、`TURNS=50`，可用环境变量 `BENCH_SESSIONS` / `BENCH_TURNS` / `BENCH_BINARY` 覆盖。

### 峰值内存测量说明

- macOS：若 `/usr/bin/time` 存在，用 `/usr/bin/time -l` 取 `maximum resident set size`（换算 MB）。
- Linux：若 `/usr/bin/time` 存在且支持 `-v`，取 `Maximum resident set size (kbytes)`。
- 其他平台或没有 `/usr/bin/time`：退回后台运行 + `ps -o rss=` 每 20ms 采样（近似），结果会标注「ps 采样（近似）」。
- 计时优先用 `date +%s%N`，macOS 的 BSD `date` 不支持 `%N` 时回退 `perl -MTime::HiRes`（两者都没有时退化为秒级精度）。

## 最近一次本机结果

- 环境：Darwin arm64（macOS）、rustc 1.99.1、release profile（`opt-level = 2`）
- 日期：2026-12-21
- 命令：`scripts/bench.sh`（50 会话 × 50 轮 ≈ 10000 行，3,072,000 bytes，`time -l`）
- 结果：**耗时约 22–23 ms，峰值 RSS 约 7 MB**（`peakRssKb: 6912`，换算 7 MB）
- 扫描摘要：会话 50 | 轮次 2500 | 疑似返工 550（22.0%）| 工具失败 200/2500（8.0%）| Token 8.3M

（不同机器、磁盘缓存与构建环境会有波动；这是合成 generic 路径的基准，不代表真实 DSH/OpenCode 全量扫描耗时。）

## CI

`.github/workflows/ci.yml` 在 ubuntu-latest + macos-latest 上执行：`cargo test --workspace --locked`、`cargo build --release --locked`、`bash -n scripts/bench.sh`、`plugins/opencode` 测试、`plugins/dsh` 测试（Node 22）。基准脚本本身不在 CI 里跑完整规模，避免拖慢流水线；需要时本地或手动执行。
