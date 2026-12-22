#!/usr/bin/env python3
"""评估 prompt-lens 规则归因与人工标注的一致度。

用法：
    python3 scripts/eval-labels.py prompt-lens-labels.csv
    python3 scripts/eval-labels.py prompt-lens-labels.csv --json

输入是 `prompt-lens sample` 导出的 CSV，需要你先人工填好：
  - label_rework      yes / no
  - label_attribution unclear_prompt | model_misread | tool_failure | scope_change | none
                      （label_rework=no 时留空即可；label_rework=yes 时至少填一类）
  - label_note        可选备注

脚本只读本地文件，不联网；未标注完也可以跑，会按已标注行统计并提示进度。
"""
import argparse
import csv
import json
import sys
from collections import Counter

LABELS = ["unclear_prompt", "model_misread", "tool_failure", "scope_change"]
LABEL_ZH = {
    "unclear_prompt": "需求不清",
    "model_misread": "模型理解偏差",
    "tool_failure": "工具失败",
    "scope_change": "需求变更",
    "none": "未归因",
    "missing": "规则未给出",
}
ALIASES = {
    "需求不清": "unclear_prompt",
    "模型理解偏差": "model_misread",
    "工具失败": "tool_failure",
    "需求变更": "scope_change",
    "未归因": "none",
    "unclear": "unclear_prompt",
    "misread": "model_misread",
    "tool": "tool_failure",
    "scope": "scope_change",
}
YES = {"yes", "y", "1", "true", "是", "返工"}
NO = {"no", "n", "0", "false", "否", "非返工"}


def norm(v):
    v = (v or "").strip()
    low = v.lower()
    if low in ALIASES:
        return ALIASES[low]
    if v in ALIASES:
        return ALIASES[v]
    return low


def prf(tp, fp, fn):
    p = tp / (tp + fp) if tp + fp else 0.0
    r = tp / (tp + fn) if tp + fn else 0.0
    f = 2 * p * r / (p + r) if p + r else 0.0
    return p, r, f


def pct(a, b):
    return f"{a / b * 100:.1f}%" if b else "-"


def main():
    ap = argparse.ArgumentParser(description="评估 prompt-lens 人工标注集")
    ap.add_argument("csv", help="标注 CSV 路径（prompt-lens sample 输出）")
    ap.add_argument("--json", action="store_true", help="输出 JSON，便于写入 README 或 CI")
    args = ap.parse_args()

    with open(args.csv, newline="", encoding="utf-8-sig") as f:
        rows = list(csv.DictReader(f))

    labeled = []
    unlabeled = 0
    for row in rows:
        lr = (row.get("label_rework") or "").strip().lower()
        la = norm(row.get("label_attribution"))
        if lr in YES:
            truth_rw = True
        elif lr in NO:
            truth_rw = False
        elif la in LABELS:
            truth_rw = True
        elif la == "none":
            truth_rw = False
        else:
            unlabeled += 1
            continue
        if la not in LABELS:
            la = "none"
        labeled.append((row, truth_rw, la))

    if not labeled:
        print(f"还没有已标注的行（共 {len(rows)} 行）。")
        print("请先填写 label_rework（yes/no）与 label_attribution（四类之一），再重新运行。")
        return 0

    # 返工检出
    tp = fp = fn = tn = 0
    for row, truth_rw, _ in labeled:
        rule_rw = (row.get("rule_rework") or "").strip().lower() == "yes"
        if rule_rw and truth_rw:
            tp += 1
        elif rule_rw and not truth_rw:
            fp += 1
        elif not rule_rw and truth_rw:
            fn += 1
        else:
            tn += 1
    det_p, det_r, det_f = prf(tp, fp, fn)

    # 归因一致度：只看人工判为返工的行
    truth_attr_rows = [(row, la) for row, truth_rw, la in labeled if truth_rw and la in LABELS]
    confusion = {t: Counter() for t in LABELS}
    given = 0
    correct = 0
    for row, truth in truth_attr_rows:
        pred = norm(row.get("rule_attribution"))
        pred_key = pred if pred in LABELS else "missing"
        confusion[truth][pred_key] += 1
        if pred_key in LABELS:
            given += 1
            if pred_key == truth:
                correct += 1
    # 覆盖率按全部人工返工行（含 label=scope 的）计算
    truth_rework_total = sum(1 for _, truth_rw, _ in labeled if truth_rw)
    attr_p, attr_r, attr_f = prf(correct, given - correct, len(truth_attr_rows) - correct)

    per_class = []
    for c in LABELS:
        c_tp = confusion[c][c]
        c_fp = sum(confusion[t][c] for t in LABELS if t != c)
        c_fn = sum(confusion[c].values()) - c_tp
        p, r, f1 = prf(c_tp, c_fp, c_fn)
        support = sum(confusion[c].values())
        per_class.append({"class": c, "label": LABEL_ZH[c], "support": support, "precision": p, "recall": r, "f1": f1})

    result = {
        "rows_total": len(rows),
        "rows_labeled": len(labeled),
        "rows_unlabeled": unlabeled,
        "labeled_rework": sum(1 for _, t, _ in labeled if t),
        "labeled_non_rework": sum(1 for _, t, _ in labeled if not t),
        "detection": {"tp": tp, "fp": fp, "fn": fn, "tn": tn, "precision": det_p, "recall": det_r, "f1": det_f},
        "attribution": {
            "rework_total": truth_rework_total,
            "attribution_rows": len(truth_attr_rows),
            "coverage": given / truth_rework_total if truth_rework_total else 0.0,
            "given": given,
            "correct": correct,
            "accuracy_when_given": correct / given if given else 0.0,
            "overall_accuracy": correct / len(truth_attr_rows) if truth_attr_rows else 0.0,
            "precision": attr_p,
            "recall": attr_r,
            "f1": attr_f,
            "confusion": {t: {k: v for k, v in confusion[t].items()} for t in LABELS},
            "per_class": per_class,
        },
    }

    if args.json:
        print(json.dumps(result, ensure_ascii=False, indent=2))
        return 0

    print("## 标注进度")
    print(f"- 已标注 {len(labeled)} / {len(rows)} 行（未标注 {unlabeled}）；其中返工 {result['labeled_rework']}、非返工 {result['labeled_non_rework']}。")
    print()
    print("## 返工检出（规则 vs 人工）")
    print()
    print("| | 人工=返工 | 人工=非返工 |")
    print("|---|---|---|")
    print(f"| 规则=返工 | {tp} | {fp} |")
    print(f"| 规则≠返工 | {fn} | {tn} |")
    print()
    print(f"- Precision {det_p * 100:.1f}% · Recall {det_r * 100:.1f}% · F1 {det_f * 100:.1f}%（TP={tp} FP={fp} FN={fn} TN={tn}）")
    print()
    print("## 归因一致度（人工判为返工的行）")
    print()
    print(f"- 覆盖率：规则给出四类归因 {given} / {truth_rework_total}（{pct(given, truth_rework_total)}）")
    print(f"- 准确率（规则给出归因的 {given} 行中判对）：{correct} / {given}（{pct(correct, given)}）")
    print(f"- 整体准确率（含规则未给出归因的返工行）：{correct} / {len(truth_attr_rows)}（{pct(correct, len(truth_attr_rows))}）")
    print()
    cols = LABELS + ["missing"]
    print("| 人工 \\ 规则 | " + " | ".join(LABEL_ZH[c] if c in LABEL_ZH else "规则未给出" for c in cols) + " |")
    print("|---|" + "---|" * len(cols))
    for t in LABELS:
        cells = " | ".join(str(confusion[t].get(c, 0)) for c in cols)
        print(f"| {LABEL_ZH[t]} | {cells} |")
    print()
    print("| 类别 | 支持数 | Precision | Recall | F1 |")
    print("|---|---|---|---|---|")
    for c in per_class:
        print(f"| {c['label']} | {c['support']} | {c['precision'] * 100:.1f}% | {c['recall'] * 100:.1f}% | {c['f1'] * 100:.1f}% |")
    print()
    print("> 说明：召回率受抽样口径影响（rework 层是全量疑似返工，random 层用于测漏检）；标注样本较小时数字只作方向参考。")
    return 0


if __name__ == "__main__":
    sys.exit(main())
