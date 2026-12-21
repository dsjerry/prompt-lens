#!/usr/bin/env bash
# PromptLens 可重复性能基准：生成合成 generic jsonl 到临时目录，用 release 二进制扫描，
# 输出耗时与峰值内存。不读取用户真实会话；默认参数适中，可用 --sessions / --turns 调整。
#
# 用法：
#   scripts/bench.sh [--sessions N] [--turns N] [--binary PATH] [--keep] [--json]
#   BENCH_SESSIONS=20 BENCH_TURNS=20 scripts/bench.sh
#
# 退出码：0 成功；1 缺少二进制/扫描失败；2 参数错误。

set -euo pipefail

usage() {
  cat <<'EOF'
用法：scripts/bench.sh [options]

生成 SESSIONS 个合成会话（每会话 TURNS 轮、每轮 4 行）到临时目录，
用 release 版 prompt-lens 执行：
  prompt-lens scan --source generic --path <tmp>

参数：
  --sessions N     会话数（默认 50，或 BENCH_SESSIONS）
  --turns N        每会话轮数（默认 50，或 BENCH_TURNS；每轮 4 行）
  --binary PATH    指定 prompt-lens 二进制（默认 target/release/prompt-lens，或 BENCH_BINARY）
  --keep           保留临时目录（便于检查生成的 jsonl）
  --json           输出机器可读的单行 JSON
  -h, --help       显示本帮助

内存测量：
  - macOS / Linux 有 /usr/bin/time 时用 `time -l`（macOS）或 `time -v`（GNU）取峰值 RSS；
  - 不可用或平台不支持时退回 ps 采样（近似值），并在结果里标注。
EOF
}

SESSIONS="${BENCH_SESSIONS:-50}"
TURNS="${BENCH_TURNS:-50}"
BINARY="${BENCH_BINARY:-}"
KEEP=0
JSON_OUT=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --sessions)
      [[ $# -ge 2 ]] || { echo "缺少 --sessions 的值" >&2; exit 2; }
      SESSIONS="$2"; shift 2 ;;
    --sessions=*)
      SESSIONS="${1#*=}"; shift ;;
    --turns)
      [[ $# -ge 2 ]] || { echo "缺少 --turns 的值" >&2; exit 2; }
      TURNS="$2"; shift 2 ;;
    --turns=*)
      TURNS="${1#*=}"; shift ;;
    --binary)
      [[ $# -ge 2 ]] || { echo "缺少 --binary 的值" >&2; exit 2; }
      BINARY="$2"; shift 2 ;;
    --binary=*)
      BINARY="${1#*=}"; shift ;;
    --keep)
      KEEP=1; shift ;;
    --json)
      JSON_OUT=1; shift ;;
    -h|--help)
      usage; exit 0 ;;
    *)
      echo "未知参数：$1" >&2
      usage >&2
      exit 2 ;;
  esac
done

is_positive_int() {
  [[ "$1" =~ ^[0-9]+$ ]] && [[ "$1" -ge 1 ]]
}
if ! is_positive_int "$SESSIONS"; then
  echo "--sessions 必须是正整数，收到：$SESSIONS" >&2
  exit 2
fi
if ! is_positive_int "$TURNS"; then
  echo "--turns 必须是正整数，收到：$TURNS" >&2
  exit 2
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
if [[ -z "$BINARY" ]]; then
  BINARY="$REPO_ROOT/target/release/prompt-lens"
fi
if [[ ! -x "$BINARY" ]]; then
  echo "未找到可执行文件：$BINARY" >&2
  echo "请先构建：cargo build --release --locked（或用 --binary 指定二进制）" >&2
  exit 1
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/prompt-lens-bench.XXXXXX")"
cleanup() {
  if [[ "$KEEP" -eq 1 ]]; then
    echo "保留临时目录：$TMP_DIR" >&2
  else
    rm -rf "$TMP_DIR"
  fi
}
trap cleanup EXIT

DATA_DIR="$TMP_DIR/sessions"
RUN_OUT="$TMP_DIR/scan.out"
RUN_ERR="$TMP_DIR/scan.err"
mkdir -p "$DATA_DIR"

LINE_COUNT=$((SESSIONS * TURNS * 4))

# 合成数据：每轮 4 行（用户指令 / 助手文本+工具调用 / 工具结果 / 助手总结）。
# 每 7 轮插入纠正词，每 11 轮插入工具失败，便于覆盖返工与失败指标代码路径。
for ((s = 1; s <= SESSIONS; s++)); do
  sf=$(printf "%s/sess-%04d.jsonl" "$DATA_DIR" "$s")
  : > "$sf"
  for ((t = 1; t <= TURNS; t++)); do
    # 同一小时内递增，保证时间戳单调；不跨小时/跨天，避免换行换算
    sec=$(( (s * 7 + t * 3) % 3300 ))
    ts=$(printf "2026-12-01T10:%02d:%02d.000Z" "$((sec / 60))" "$((sec % 60))")
    ts2=$(printf "2026-12-01T10:%02d:%02d.000Z" "$(((sec + 4) / 60))" "$(((sec + 4) % 60))")
    ts3=$(printf "2026-12-01T10:%02d:%02d.000Z" "$(((sec + 5) / 60))" "$(((sec + 5) % 60))")
    ts4=$(printf "2026-12-01T10:%02d:%02d.000Z" "$(((sec + 9) / 60))" "$(((sec + 9) % 60))")
    if (( t % 7 == 0 )); then
      prompt="不对，还是不行，请重新检查 src/module_${t}.rs 并运行 cargo test 验证。"
    else
      prompt="第 ${t} 轮：请修改 src/module_${t}.rs 并运行 cargo test 验证。"
    fi
    if (( t % 11 == 0 )); then
      result="error: test failed"
      is_error="true"
    else
      result="ok"
      is_error="false"
    fi
    printf '{"type":"user","sessionId":"bench-%04d","cwd":"/Users/bench/Workspace/bench-demo","timestamp":"%s","message":{"role":"user","content":"%s"}}\n' \
      "$s" "$ts" "$prompt" >> "$sf"
    printf '{"type":"assistant","sessionId":"bench-%04d","timestamp":"%s","message":{"role":"assistant","model":"bench-model","content":[{"type":"text","text":"好的，开始处理第 %d 轮。"},{"type":"tool_use","id":"call-s%04d-t%d-1","name":"Edit","input":{"path":"src/module_%d.rs"}}],"usage":{"input_tokens":1200,"output_tokens":180,"cache_read_input_tokens":600,"cache_creation_input_tokens":40}}}\n' \
      "$s" "$ts2" "$t" "$s" "$t" "$t" >> "$sf"
    printf '{"type":"user","sessionId":"bench-%04d","cwd":"/Users/bench/Workspace/bench-demo","timestamp":"%s","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"call-s%04d-t%d-1","content":"%s","is_error":%s}]}}\n' \
      "$s" "$ts3" "$s" "$t" "$result" "$is_error" >> "$sf"
    printf '{"type":"assistant","sessionId":"bench-%04d","timestamp":"%s","message":{"role":"assistant","model":"bench-model","content":[{"type":"text","text":"第 %d 轮修改完成，已运行测试。"}],"usage":{"input_tokens":800,"output_tokens":90,"cache_read_input_tokens":400,"cache_creation_input_tokens":0}}}\n' \
      "$s" "$ts4" "$t" >> "$sf"
  done
done

BYTES=$(du -sk "$DATA_DIR" | awk '{print $1 * 1024}')

now_ms() {
  local ns
  ns=$(date +%s%N 2>/dev/null || true)
  if [[ "$ns" =~ ^[0-9]+$ ]] && [[ ${#ns} -ge 16 ]]; then
    echo $((ns / 1000000))
  elif command -v perl >/dev/null 2>&1; then
    perl -MTime::HiRes=time -e 'printf "%.0f\n", time() * 1000'
  else
    echo $((SECONDS * 1000))
  fi
}

ELAPSED_MS=""
PEAK_KB=""
MEASURE_MODE=""
OS_NAME="$(uname -s 2>/dev/null || echo unknown)"

if [[ -x /usr/bin/time && "$OS_NAME" == "Darwin" ]]; then
  START_MS=$(now_ms)
  set +e
  /usr/bin/time -l "$BINARY" scan --source generic --path "$DATA_DIR" > "$RUN_OUT" 2> "$RUN_ERR"
  STATUS=$?
  set -e
  END_MS=$(now_ms)
  ELAPSED_MS=$((END_MS - START_MS))
  if [[ $STATUS -ne 0 ]]; then
    echo "扫描失败（退出码 $STATUS）：" >&2
    tail -n 20 "$RUN_ERR" >&2
    exit 1
  fi
  PEAK_KB=$(awk '/maximum resident set size/ { print int($1 / 1024); exit }' "$RUN_ERR" || true)
  MEASURE_MODE="time -l"
elif [[ -x /usr/bin/time ]] && /usr/bin/time -v true >/dev/null 2>&1; then
  START_MS=$(now_ms)
  set +e
  /usr/bin/time -v "$BINARY" scan --source generic --path "$DATA_DIR" > "$RUN_OUT" 2> "$RUN_ERR"
  STATUS=$?
  set -e
  END_MS=$(now_ms)
  ELAPSED_MS=$((END_MS - START_MS))
  if [[ $STATUS -ne 0 ]]; then
    echo "扫描失败（退出码 $STATUS）：" >&2
    tail -n 20 "$RUN_ERR" >&2
    exit 1
  fi
  PEAK_KB=$(awk '/Maximum resident set size/ { print $6; exit }' "$RUN_ERR" || true)
  MEASURE_MODE="time -v"
else
  # 跨平台兜底：后台运行 + ps 采样峰值 RSS（KB）
  START_MS=$(now_ms)
  "$BINARY" scan --source generic --path "$DATA_DIR" > "$RUN_OUT" 2> "$RUN_ERR" &
  PID=$!
  PEAK_KB=0
  while kill -0 "$PID" 2>/dev/null; do
    RSS=$(ps -o rss= -p "$PID" 2>/dev/null | tr -d '[:space:]' || true)
    if [[ "$RSS" =~ ^[0-9]+$ ]] && [[ "$RSS" -gt "$PEAK_KB" ]]; then
      PEAK_KB="$RSS"
    fi
    sleep 0.02
  done
  set +e
  wait "$PID"
  STATUS=$?
  set -e
  END_MS=$(now_ms)
  if [[ $STATUS -ne 0 ]]; then
    echo "扫描失败（退出码 $STATUS）：" >&2
    tail -n 20 "$RUN_ERR" >&2
    exit 1
  fi
  ELAPSED_MS=$((END_MS - START_MS))
  MEASURE_MODE="ps 采样（近似）"
fi

if ! [[ "$PEAK_KB" =~ ^[0-9]+$ ]]; then
  PEAK_KB=0
  MEASURE_MODE="${MEASURE_MODE:-ps 采样}（未能解析峰值 RSS，标记为 0）"
fi
PEAK_MB=$(( (PEAK_KB + 512) / 1024 ))
SUMMARY_LINE=$(head -n 2 "$RUN_OUT" | tr '\n' ' ' | sed 's/  */ /g')

if [[ "$JSON_OUT" -eq 1 ]]; then
  printf '{"sessions":%d,"turnsPerSession":%d,"lines":%d,"bytes":%d,"elapsedMs":%d,"peakRssKb":%d,"peakRssMb":%d,"measurement":"%s","binary":"%s"}\n' \
    "$SESSIONS" "$TURNS" "$LINE_COUNT" "$BYTES" "$ELAPSED_MS" "$PEAK_KB" "$PEAK_MB" "$MEASURE_MODE" "$BINARY"
else
  cat <<EOF
PromptLens 基准（合成 generic jsonl，不读真实会话）
  会话：${SESSIONS} × ${TURNS} 轮 ≈ ${LINE_COUNT} 行，${BYTES} bytes
  二进制：${BINARY}
  命令：prompt-lens scan --source generic --path <tmp>
  耗时：${ELAPSED_MS} ms
  峰值内存：${PEAK_MB} MB（${MEASURE_MODE}）
  扫描摘要：${SUMMARY_LINE}
EOF
  if [[ "$KEEP" -eq 0 ]]; then
    echo "  临时目录：跑完已清理（加 --keep 可保留）"
  fi
fi
