#!/bin/bash
# R-6 第 3 层：计时 + 哈希重定基线（顺序跑，避免 OOM；每步记 load）。
# 用法：bash evidence/rework-r6-layer3/run-all.sh
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/workspace/deepsim-v1.5/stage4
EVID=evidence/rework-r6-layer3
mkdir -p "$EVID"
echo "== $(date -u +%FT%TZ) start, HEAD=$(git rev-parse --short HEAD), uptime: $(uptime)"

# 1. 等安静机（1 分钟 load < 1.0，最多等 15 分钟）
for i in $(seq 1 30); do
  L=$(awk '{print $1}' /proc/loadavg)
  echo "wait-quiet try=$i load1=$L $(date -u +%T)"
  if awk -v l="$L" 'BEGIN { exit !(l < 1.0) }'; then
    echo "quiet: load1=$L"
    break
  fi
  sleep 30
done
echo "load before timing: $(uptime)" | tee "$EVID/load-before-timing.txt"
free -m | tee -a "$EVID/load-before-timing.txt"

# 2. 计时：release，两组（P0-1 口径：每档 5 次取中位数）。
# 注意：P01 行是 println!，须加 -- --nocapture 否则 cargo test 会吞掉；
# 之前一组因缺 nocapture 导致数字未入日志，已废弃重跑。
CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test rework_p01_timing -- --nocapture 2>&1 | tee "$EVID/genetics-timing-release-group1.log"
echo "load after timing group1: $(uptime)" | tee -a "$EVID/load-before-timing.txt"
CARGO_BUILD_JOBS=1 cargo test --locked --offline --release -p deepsim-app --test rework_p01_timing -- --nocapture 2>&1 | tee "$EVID/genetics-timing-release-group2.log"
echo "load after timing group2: $(uptime)" | tee -a "$EVID/load-before-timing.txt"

# 3. full_system_replay（debug，3 项：D2 / 同种子回放 / 年结边界）
echo "load before full_system_replay: $(uptime)"
CARGO_BUILD_JOBS=1 cargo test --locked --offline -p deepsim-app --test full_system_replay -- --nocapture 2>&1 | tee "$EVID/full-system-replay.log"
echo "load after full_system_replay: $(uptime)"

# 4. rework_r5_hash_*（debug，4 项；100k 单项约 95 分钟）
echo "load before rework_r5_hash: $(uptime)"
CARGO_BUILD_JOBS=1 cargo test --locked --offline -p deepsim-app --test rework_r5_dream rework_r5_hash -- --nocapture 2>&1 | tee "$EVID/rework-r5-hashes.log"
echo "load after rework_r5_hash: $(uptime)"
echo "== $(date -u +%FT%TZ) done"
