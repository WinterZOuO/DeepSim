#!/bin/bash
# 收尾验证第二段：运行时重启中断后补跑。顺序跑，同一棵树不并行。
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
CARGO_BUILD_JOBS=1 run year-boundary-release cargo test --locked --offline --release --test full_system_replay full_system_genetics_year_boundary -- --nocapture --test-threads=1
run r5-hash-full-system cargo test --locked --offline --test rework_r5_dream rework_r5_hash_full_system_d2_hero_q_on -- --nocapture --test-threads=1
run r5-hash-same-seed cargo test --locked --offline --test rework_r5_dream rework_r5_hash_same_seed_replay_hero_q_on -- --nocapture --test-threads=1
run r5-hash-year-boundary cargo test --locked --offline --test rework_r5_dream rework_r5_hash_year_boundary_hero_q_on -- --nocapture --test-threads=1
run r5-hash-100k cargo test --locked --offline --test rework_r5_dream rework_r5_hash_100k_d2_replay_hero_q_on -- --nocapture --test-threads=1
echo "ALL DONE $(date -Is)" >> "$EVID/SUMMARY.log"
