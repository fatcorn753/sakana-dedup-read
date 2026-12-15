#!/usr/bin/env python3
"""Controlled A/B smoke benchmark for @me/dedup-read.

Asks the agent to read a ~45KB source file, analyze part 1, then explicitly
re-read the same file via read_file before answering part 2.
"""
import json
import os
import shutil
import subprocess
import time

WORK = os.environ.get("AB_WORK", "/tmp/ab-sakana-dedup-read")
SRC = os.path.expanduser(
    os.environ.get("SAMPLE_FILE", "./SakanaCode/core/src/tools/wasm.rs")
)
RUNS = int(os.environ.get("AB_RUNS", "2"))

PROMPT = (
    "まず read_file で sample.rs の offset=1, limit=500 を読んで構造体名を2つメモしてください。"
    "次に、確認のためもう一度 read_file で sample.rs の offset=1, limit=500 を呼んでから、"
    "最初の500行に含まれる pub struct 名を3つ答えてください。"
)

BASE_CFG = """[runtime.tool_activation.modules]
"@me/code-nav" = false

[runtime.middleware_activation.modules]
"@me/batch-hint" = false
"@me/dev-gate" = false
"@me/ctx-diet" = false
"@me/smart-trim" = false
"@fatcorn753/loop-guard" = false
"""

os.makedirs(f"{WORK}/results", exist_ok=True)
order = []
for i in range(1, RUNS + 1):
    order.extend([("off", i), ("on", i)])

for arm, i in order:
    out_path = f"{WORK}/results/{arm}{i}.json"
    if os.path.exists(out_path):
        continue
    d = f"{WORK}/ws-{arm}{i}"
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d)
    shutil.copyfile(SRC, f"{d}/sample.rs")
    subprocess.run(["git", "init", "-q"], cwd=d, check=True)
    os.makedirs(f"{d}/.sakana", exist_ok=True)
    cfg = BASE_CFG + f'"@me/dedup-read" = {"true" if arm == "on" else "false"}\n'
    with open(f"{d}/.sakana/config.toml", "w") as f:
        f.write(cfg)

    t0 = time.time()
    p = subprocess.run(
        ["sakana", "exec", "--permission-mode", "read-only", "--json", PROMPT],
        cwd=d,
        capture_output=True,
        text=True,
        timeout=300,
    )
    elapsed = round(time.time() - t0, 1)

    usage = None
    ans = ""
    for line in p.stdout.splitlines():
        try:
            e = json.loads(line)
        except Exception:
            continue
        if e.get("type") == "turn.completed":
            usage = e.get("usage")
        if e.get("type") == "item.completed":
            it = e.get("item", {})
            if it.get("type") == "agent_message":
                ans = it.get("text", "")

    cost = None
    uncached = None
    if usage:
        uncached = usage["input_tokens"] - usage.get("cached_input_tokens", 0)
        cached = usage.get("cached_input_tokens", 0)
        out_tok = usage.get("output_tokens", 0)
        cost = round((uncached * 1.0 + cached * 0.1 + out_tok * 4.5) / 1e6, 5)

    ok = "WasmToolAuth" in ans and "WasmToolSidecar" in ans
    rec = {
        "arm": arm,
        "run": i,
        "sec": elapsed,
        "usage": usage,
        "uncached_input": uncached,
        "ok": ok,
        "cost_usd": cost,
        "rc": p.returncode,
    }
    with open(out_path, "w") as f:
        json.dump(rec, f, ensure_ascii=False, indent=2)
    print(json.dumps(rec, ensure_ascii=False), flush=True)
