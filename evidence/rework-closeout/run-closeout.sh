#!/bin/bash
# R-1/R-2/R-5 收尾验证：顺序跑，同一棵树不并行。日志进 evidence/rework-closeout/。
set -u
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/workspace/deepsim-v1.5/stage4 || exit 1
EVID=evidence/rework-closeout
run() {
  local name="$1"; shift
  echo "=== $name START $(date -Is) load: $(cat /proc/loadavg) ===" | tee -a "$EVID/$name.log"
  "$@" >> "$EVID/$name.log" 2>&1
  local rc=$?
  echo "=== $name END rc=$rc $(date -Is) ===" | tee -a "$EVID/$name.log"
  echo "$name rc=$rc $(date -Is)" >> "$EVID/SUMMARY.log"
}
run gate-r1 cargo test --locked --offline --test stage4_gates stage4_diversity_10y_gate -- --nocapture --test-threads=1
run gate-r2 cargo test --locked --offline --test stage4_gates stage4_backflow_paired_gate -- --nocapture --test-threads=1
run replay-debug cargo test --locked --offline --test full_system_replay -- --nocapture --test-threads=1
run r5-hash cargo test --locked --offline --test rework_r5_dream rework_r5_hash_ -- --nocapture --test-threads=1
CARGO_BUILD_JOBS=1 run year-boundary-release cargo test --locked --offline --release --test full_system_replay full_system_genetics_year_boundary -- --nocapture --test-threads=1
echo "ALL DONE $(date -Is)" >> "$EVID/SUMMARY.log"
