#!/usr/bin/env python3
"""Rigorous n=3 live A/B benchmark for @me/dedup-read.

Workload: Natural multi-step read+analyze+edit+verify task on real source files
without artificially telling the model to call read_file twice on the exact same
range. Records actual `read_file` call count and `[dedup-read]` trigger count
from tool messages in the session JSONL.
"""
import glob
import json
import os
import shutil
import statistics
import subprocess
import time

WORK = os.environ.get("AB_WORK", "/tmp/ab-dedup-read-v2")
SRC = os.path.expanduser(os.environ.get("SAKANA_SRC", "./SakanaCode/core/src"))
RUNS = int(os.environ.get("AB_RUNS", "3"))

PROMPT = (
    "このリポジトリの `core/src/tools/wasm.rs` と `core/src/middleware/actions.rs` を調査して:\n"
    "1. まず `read_file` で `core/src/tools/wasm.rs` (offset=1, limit=250) と `core/src/middleware/actions.rs` を読み、`docs_draft.md` に主要型とアクション一覧をまとめる。\n"
    "2. 次に `core/src/tools/builtins.rs` を読み、組み込みツール一覧を `docs_draft.md` に追記する。\n"
    "3. 最後に、自分の書いた `docs_draft.md` に誤りや抜けがないか元のソースと照合し、最終確認結果を短く報告する。"
)

BASE_CFG = """[runtime.middleware_activation.modules]
"@me/batch-hint" = false
"@me/dev-gate" = false
"@me/ctx-diet" = false
"@me/smart-trim" = false
"@fatcorn753/loop-guard" = false
"""

def inspect_session(ws_dir):
    calls = 0
    read_calls = 0
    dedup_triggers = 0
    for path in glob.glob(f"{ws_dir}/.sakana/sessions/*.jsonl"):
        if path.endswith(".events.jsonl"):
            continue
        with open(path) as f:
            for line in f:
                try:
                    m = json.loads(line)
                except Exception:
                    continue
                if m.get("role") == "assistant":
                    calls += 1
                    for tc in m.get("tool_calls") or []:
                        if (tc.get("function") or {}).get("name") == "read_file":
                            read_calls += 1
                elif m.get("role") == "tool":
                    c = m.get("content") or ""
                    if c.startswith("[dedup-read]"):
                        dedup_triggers += 1
    return calls, read_calls, dedup_triggers

os.makedirs(f"{WORK}/results", exist_ok=True)
order = []
for i in range(1, RUNS + 1):
    order.extend([("off", i), ("on", i)])

recs = []
for arm, i in order:
    out_path = f"{WORK}/results/{arm}{i}.json"
    d = f"{WORK}/ws-{arm}{i}"
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(f"{d}/core/src/tools")
    os.makedirs(f"{d}/core/src/middleware")
    shutil.copyfile(f"{SRC}/tools/wasm.rs", f"{d}/core/src/tools/wasm.rs")
    shutil.copyfile(f"{SRC}/tools/builtins.rs", f"{d}/core/src/tools/builtins.rs")
    shutil.copyfile(f"{SRC}/middleware/actions.rs", f"{d}/core/src/middleware/actions.rs")
    subprocess.run(["git", "init", "-q"], cwd=d, check=True)
    os.makedirs(f"{d}/.sakana", exist_ok=True)
    cfg = BASE_CFG + f'"@me/dedup-read" = {"true" if arm == "on" else "false"}\n'
    with open(f"{d}/.sakana/config.toml", "w") as f:
        f.write(cfg)

    t0 = time.time()
    p = subprocess.run(
        ["sakana", "exec", "--permission-mode", "workspace-write", "--json", PROMPT],
        cwd=d,
        capture_output=True,
        text=True,
        timeout=600,
    )
    elapsed = round(time.time() - t0, 1)

    usage = None
    for line in p.stdout.splitlines():
        try:
            e = json.loads(line)
        except Exception:
            continue
        if e.get("type") == "turn.completed":
            usage = e.get("usage")

    calls, read_calls, dedup_triggers = inspect_session(d)
    cost = None
    uncached = None
    if usage:
        uncached = usage["input_tokens"] - usage.get("cached_input_tokens", 0)
        cached = usage.get("cached_input_tokens", 0)
        out_tok = usage.get("output_tokens", 0)
        cost = round((uncached * 1.0 + cached * 0.1 + out_tok * 4.5) / 1e6, 5)

    ok = os.path.isfile(f"{d}/docs_draft.md") and os.path.getsize(f"{d}/docs_draft.md") > 200
    rec = {
        "arm": arm,
        "run": i,
        "sec": elapsed,
        "model_calls": calls,
        "read_file_calls": read_calls,
        "dedup_triggers": dedup_triggers,
        "usage": usage,
        "uncached_input": uncached,
        "ok": ok,
        "cost_usd": cost,
        "rc": p.returncode,
    }
    recs.append(rec)
    with open(out_path, "w") as f:
        json.dump(rec, f, ensure_ascii=False, indent=2)
    print(json.dumps(rec, ensure_ascii=False), flush=True)

for arm in ("off", "on"):
    xs = [r for r in recs if r["arm"] == arm and r["cost_usd"] is not None]
    costs = [r["cost_usd"] for r in xs]
    print(
        f"SUMMARY {arm}: n={len(xs)} cost_mean=${statistics.mean(costs):.5f} "
        f"cost_sd=${statistics.stdev(costs) if len(costs)>1 else 0:.5f} "
        f"calls={[r['model_calls'] for r in xs]} read_calls={[r['read_file_calls'] for r in xs]} "
        f"dedup_triggers={[r['dedup_triggers'] for r in xs]}",
        flush=True,
    )
