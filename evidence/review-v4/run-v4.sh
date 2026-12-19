#!/bin/bash
# DeepSim stage 4 re-review v4 — independent verification driver
# Runs sequentially, one test file at a time, logs to evidence/review-v4/
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/workspace/deepsim-v1.5/stage4 || exit 1
LOGD=evidence/review-v4
mkdir -p "$LOGD"
export CARGO_BUILD_JOBS=1

run() {
  local name="$1"; shift
  echo "=== START $name : $(date -u +%H:%M:%S) UTC, load: $(uptime | awk -F'load average:' '{print $2}') ===" | tee -a "$LOGD/driver.log"
  "$@" > "$LOGD/$name.log" 2>&1
  local rc=$?
  echo "=== END $name : rc=$rc, $(date -u +%H:%M:%S) UTC ===" | tee -a "$LOGD/driver.log"
  return $rc
}

# --- timing group 1 (quiet machine; load now ~0.3) ---
uptime > "$LOGD/load-before-group1.txt"
run genetics-timing-release-group1 cargo test --locked --offline --release --test rework_p01_timing -- --nocapture --test-threads=1

# --- timing group 2: wait for load1 < 1.0 (max 10 min) ---
for i in $(seq 1 40); do
  L1=$(awk '{print $1}' /proc/loadavg)
  if awk -v l="$L1" 'BEGIN{exit !(l < 1.0)}'; then break; fi
  sleep 15
done
uptime > "$LOGD/load-before-group2.txt"
run genetics-timing-release-group2 cargo test --locked --offline --release --test rework_p01_timing -- --nocapture --test-threads=1

# --- P1-2 new assertions, release ---
run genetics-assert-release cargo test --locked --offline --release --test module3_probes module3_genetics_single_call_timing -- --nocapture --test-threads=1
run e2e-assert-release cargo test --locked --offline --release --test rework_r3_e2e -- --nocapture --test-threads=1

# --- unit libs, debug ---
run core-lib cargo test --locked --offline -p deepsim-core --lib -- --test-threads=1
run genetics-year-inputs cargo test --locked --offline --test genetics_year_inputs -- --test-threads=1
run nn-lib cargo test --locked --offline -p deepsim-nn --lib -- --test-threads=1
run save-lib cargo test --locked --offline -p deepsim-save --lib -- --test-threads=1

# --- gates, debug, nocapture for numbers ---
run stage4-gates cargo test --locked --offline --test stage4_gates -- --nocapture --test-threads=1

# --- full system replay, debug (contains year-boundary hash) ---
run full-system-replay cargo test --locked --offline --test full_system_replay -- --nocapture --test-threads=1

# --- R-5 dream gate, release ---
run r5-dream-gate-release cargo test --locked --offline --release --test rework_r5_dream rework_r5_dream_control_paired_gate -- --nocapture --test-threads=1

# --- module3 D2 + same-seed, release ---
run module3-d2-release cargo test --locked --offline --release --test module3_replay module3_d2_100k_1000_ticks -- --nocapture --test-threads=1
run module3-replay-release cargo test --locked --offline --release --test module3_replay module3_replay_100k_same_seed -- --nocapture --test-threads=1

# --- demo 100k, release ---
run demo-100k-release cargo test --locked --offline --release --test demo_100k -- --nocapture --test-threads=1

echo "=== DRIVER DONE $(date -u +%H:%M:%S) UTC ===" | tee -a "$LOGD/driver.log"
