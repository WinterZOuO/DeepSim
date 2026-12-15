#!/bin/bash
# 阶段 4 模块 1：bench 第二次重复 + demo_50k 同代码重跑（顺序跑，避免抢 CPU）。
# 日志：同目录 bench-release-run2.log / demo-50k-rerun.log
set -u
cd ~/workspace/deepsim-v1.5/stage4 || exit 1
export PATH="$HOME/.cargo/bin:$PATH"
mkdir -p evidence/module1

{
echo "=== run bench repeat (full) start $(date -Is) ==="
./target/release/build/deepsim-app/c2f80b8b2e40fcdb/out/bench-c2f80b8b2e40fcdb --nocapture
echo "run bench repeat exit=$? $(date -Is)"
} 2>&1 | tee evidence/module1/bench-release-run2.log

{
echo "=== build demo_50k (thin-LTO, no-run) start $(date -Is) ==="
CARGO_BUILD_JOBS=1 cargo test --release --locked --offline -p deepsim-app --test demo_50k --no-run -- -C lto=thin > evidence/module1/demo-50k-build.log 2>&1
echo "build demo_50k exit=$? $(date -Is)"
OUT=$(grep -o "target/release/build/deepsim-app/[^ ]*/out/demo_50k-[^ )]*" evidence/module1/demo-50k-build.log | head -1)
echo "binary=$OUT"
echo "=== run demo_50k start $(date -Is) ==="
"./$OUT" --nocapture --test-threads=1
echo "run demo_50k exit=$? $(date -Is)"
} 2>&1 | tee evidence/module1/demo-50k-rerun.log
echo "ALL DONE $(date -Is)"
