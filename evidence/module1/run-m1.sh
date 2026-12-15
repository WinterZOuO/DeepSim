#!/bin/bash
# 阶段 4 模块 1：demo_100k + 全量 bench 复现驱动（顺序跑，避免互相抢 CPU 污染计时）。
# 用法：bash ~/workspace/deepsim-v1.5/stage4/evidence/module1/run-m1.sh
# 日志：同目录 demo-100k-run1.log / bench-release-run1.log
set -u
cd ~/workspace/deepsim-v1.5/stage4 || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p evidence/module1

{
echo "=== build demo_100k (thin-LTO) start $(date -Is) ==="
CARGO_BUILD_JOBS=1 cargo rustc --locked --offline --release -p deepsim-app --test demo_100k -- -C lto=thin
echo "build demo_100k exit=$? $(date -Is)"
BIN=$(find target/release/build/deepsim-app -maxdepth 3 -type f -name "demo_100k-*" -executable 2>/dev/null | grep -v '\.d$' | sort | tail -1)
echo "binary=$BIN"
echo "=== run demo_100k start $(date -Is) ==="
"$BIN" --nocapture --test-threads=1
echo "run demo_100k exit=$? $(date -Is)"
} 2>&1 | tee evidence/module1/demo-100k-run1.log

{
echo "=== build bench (thin-LTO) start $(date -Is) ==="
CARGO_BUILD_JOBS=1 cargo rustc --locked --offline --release -p deepsim-app --bench bench -- -C lto=thin
echo "build bench exit=$? $(date -Is)"
BIN=$(find target/release/build/deepsim-app -maxdepth 3 -type f -name "bench-*" -executable 2>/dev/null | grep -v '\.d$' | sort | tail -1)
echo "binary=$BIN"
echo "=== run bench (full) start $(date -Is) ==="
"$BIN" --nocapture
echo "run bench exit=$? $(date -Is)"
} 2>&1 | tee evidence/module1/bench-release-run1.log
echo "ALL DONE $(date -Is)"
