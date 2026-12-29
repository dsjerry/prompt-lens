# 人工标注集与归因评估

目的：给「返工归因」和「疑似返工检出」建立可复核的基准，让 README 里的准确率/召回率有真实标注支撑，而不是只靠演示。

## 1. 抽样

```bash
# 默认最近全部会话，抽 150 轮：全部疑似返工轮 + 随机非返工轮补足
prompt-lens sample --since 30d --n 150 --out prompt-lens-labels.csv

# 只看 Claude Code / Codex，换种子可抽另一批
prompt-lens sample --source claude-code,codex --since 30d --n 120 --seed 7 --out labels-2.csv
```

- 同一 `--seed` 输出稳定，可复查、可分批累加。
- 输出与报告一致：路径已脱敏（`/Users/<name>/x` → `~/x`），长文本截断到固定长度。
- `stratum=rework` 是规则判定的疑似返工轮（全量保留）；`stratum=random` 是随机抽的非返工轮，用来估漏检。
- 自动跳过三类非标注目标：① 宿主框架注入的伪用户输入——前缀（`[Orca...`、`<orca_context>`、`──── From:`、`[IMPORTANT...`、`你是 AI 编码协作...`）或任意位置出现 Orca 标记（`[Bot:`、`orca_session_id`、`Orca session ID`、`STRUCTWORKER`、`worker_done`、`──── From` 等）、以 `/` 开头的斜杠命令；② 少于 10 字的寒暄/确认/短语令（`hi`、`在吗`、`可以`、`好的，开始`、`关闭PR` 等）；③ 重复语句；④ 整段会话没有任何工具调用的纯聊天会话（聊灵感、叙旧、问在不在）整体跳过；⑤ 带首次使用引导标记（`you are in your first run`、`Orca rules update` 等）的 onboarding 会话整段跳过。
- `sample --since` 除了适配器层按文件 mtime 过滤，还会按**会话开始时间**再过滤一次——长期存活的会话文件 mtime 很新，只看 mtime 会把上手期的老会话（例如第一次用 Orca 时的试错）算成「最近 30 天」。注意：**不能按「含英文或符号」一刀切**——粘贴报错日志、组件代码、依赖命令都是真实用户输入。

## 2. 需要人工填的列

| 列 | 取值 | 说明 |
|---|---|---|
| `label_rework` | `yes` / `no` | 这一轮是否属于「需要解释用户为什么又说了一遍」的返工：对上一轮结果不满意、纠错重述、指出上一轮产出有缺陷、上一轮出错后重新发起。寒暄、确认、回答追问、纯提问、全新任务、**主动追加/变更需求（正常迭代）**、执行命令（commit/push 等）记 `no` |
| `label_attribution` | `unclear_prompt` / `model_misread` / `tool_failure` / `none` | 返工的**主要原因**；`label_rework=no` 时留空或填 `none`。追加/变更需求（scope_change）不算返工，不参与此项 |
| `label_note` | 自由文本 | 拿不准时的理由，便于复核 |

参考列（不要改）：`rule_rework`、`rule_attribution`、`rule_confidence`、`rule_signals`，以及上下文
`prev_user_prompt`（上一轮用户指令）、`user_prompt`（本轮指令）、`assistant_excerpt`、`prev_tools`/`tools`、`prev_outcome`。

标注时**不要偷看** `rule_*` 列——先按自己的判断填，避免锚定偏差。

## 3. 三类怎么分

按下面顺序判断，命中即停：

1. **`tool_failure`**：上一轮以报错结束，或上一轮工具调用有失败（尤其是半数以上失败），本轮重新发起本质是在绕过环境/工具问题。
2. **`model_misread`**：上一轮指令已经写清了目标、约束、验收条件或给了路径/代码，模型仍然做偏、漏做或违反约束。
3. **`unclear_prompt`**：上一轮指令太短/缺约束/缺验收条件/没说不要动什么，导致模型只能猜，用户本轮补充或纠正。
4. **`none`**：确认是返工但证据不足以归入以上三类。

**不算返工的情况**：主动追加或变更需求（`scope_change`，如「再加一个…」「也应该支持…」）属于正常迭代，记 `no`；规则若给出 `scope_change` 归因，也只算「需求变更」提示，不计入返工率。

边界提示：
- 只看「本轮 + 上一轮」这两轮，不要结合整个会话的后续走向倒推。
- 模型主动追问、用户只回「对」「是」不算返工。
- 用户发火/寒暄/「继续」不算返工。
- 拿不准 → 先填最像的一类，并在 `label_note` 写明另一种可能。

## 4. 懒人流程：LLM 预标注 + 人工抽检

不想从零手标时，可以先让模型预标注再人工复核：

1. 把 CSV 交给任意可用的 LLM（或让 Hermes 代做），要求它只依据 `prev_*` / `user_prompt` / `assistant_excerpt` / `prev_outcome` 填 `label_rework`、`label_attribution`，并把理由写进 `label_note`（前缀 `LLM预标注(待复核):`）。
2. 人工只做三件事：逐条扫一遍 `label_rework=yes` 的行；改掉不同意的地方；随机抽 10% 的 `no` 行复核。
3. 复核完把 `label_note` 里的「待复核」标记去掉，再跑评估。

README 引用准确率时必须写明是「LLM 预标注 + 人工抽检 N 行」，不要把未经人工确认的模型标签说成人工标注。

## 5. 评估

```bash
python3 scripts/eval-labels.py prompt-lens-labels.csv
python3 scripts/eval-labels.py prompt-lens-labels.csv --json
```

输出包含：
- 返工检出：TP/FP/FN/TN、Precision / Recall / F1（random 层决定召回，rework 层决定精度）；
- 归因一致度：覆盖率、规则给出归因时的准确率、整体准确率、三类混淆矩阵、各类 P/R/F1。

未标注完也可以运行，只统计已标注行并显示进度。样本 < 50 行时数字只作方向参考。

## 6. Golden 回归用例

真实翻车案例整理在 `crates/core/tests/fixtures/`（如 `wanli_woven_cloth.json`，路径已脱敏、文本截断），并由
`crates/core/tests/incident_cases.rs` 读取校验。

- 期望标签写在 fixture 的 `expected` 里；当前规则覆盖不到时，对应测试用 `#[ignore]` 标注并写明原因。
- 现有用例：`wanli_woven_cloth.json`（Orca 早期 3D 效果连续返工）、`claude_agent_meter_deck.json`（占比统计漏窗口过滤）、`codex_gowherer_web.json`（改完乱码）。
- 改完 `is_rework` / `attribution` 后运行：`cargo test -p prompt-lens-core --test incident_cases -- --ignored`，全绿后去掉 `#[ignore]`。

## 7. 维护约定

- 标注集保存到仓库外或 `datasets/`（不入库原始会话文本，避免泄露；如需入库只放脱敏后的 `id` + 标签）。
- 每次改归因规则后，重跑评估并在 PR 描述里贴前后对比。
- README 里引用的数字必须标明：标注规模、抽样命令、评估日期。

## 8. 评测记录（均为 LLM 预标注，未人工复核）

| 样本 | 组成 | Precision | Recall | F1 | 说明 |
|---|---|---|---|---|---|
| 调参集 120 条（本机全源） | 规则命中 43 + 随机 77 | 96.4% | 98.2% | 97.3% | 用于迭代规则，**数字偏乐观** |
| 交叉集 60 条（zcode 导出，seed=7） | 规则命中 46 + 随机 14 | 97.2% | 97.2% | 97.2% | 同样被后续规则迭代影响 |
| **新留出集 60 条（本机全源，排除调参已用行，seed=99）** | 规则命中 11 + 随机 49 | **90.9%** | **43.5%** | **58.8%** | 未参与调参，最能代表当前真实水平；召回明显不足 |

- codex 盲交叉标注一致率：交叉集 85.0%（B 口径），新留出集 83.3%。
- **注意**：`sample` 的分层抽样是「疑似返工全量 + 随机补足」，直接按原始 TP/FP/FN/TN 算 Recall 会受两层占比影响（规则命中层越大，Recall 越高）；新留出集偏保守（命中层仅 11 条）。若要对外报数，应按层加权或重新等比例抽样，并做人工抽检。
- 已知召回缺口：不含明显抱怨词的「新缺陷报告」（如「打开播放器内容右侧被遮挡」「导入 avi 显示跳过 1 个」「CPU 面板闪烁/内存面板没内容」）目前漏检较多。
