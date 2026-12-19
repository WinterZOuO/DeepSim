# DeepSim v1.5 階段 4：P1-1 / P1-2 / P1-8 閉合報告

- 日期：2026-12-19
- 依據：`STAGE4-REVIEW-v3.md` §5.3（P1-1、P1-2、P1-8 未閉合）、§6（發回重修項清單）、§8（通往 90 分路徑估算）
- 任務：用戶批准選項 (a)：先閉合 P1-1 / P1-2 / P1-8，再送 v4 重審
- 改動面：文檔 + 測試斷言，**零生產代碼改動**；未改 R-1/R-2/R-6 的代碼與測試口徑，未改任何回放哈希基線本身，未做 ③ 攤銷口徑修訂

## 0. 接手說明

上一位做同一任務的實施員在 2026-12-19 13:35 被用戶叫停。本實施員接手時先跑 `git status` / `git diff` 核查：**工作樹乾淨、無 diff，上一位未留低任何已改動的跟蹤文件**——三項全部未開始，本報告所述三項均由本實施員由頭完成，無接手已做完的部分。未跟蹤文件（`STAGE4-REVIEW-v2.md`、`STAGE4-REVIEW-v3.md`、`V3-CHOICE-VOTE-*.md`、`evidence/review-v2/`、`evidence/review-v3/`、`evidence/rework-p01/`）為此前评审與投票留低的狀態，本次未動、未提交。

## 1. P1-1 — module3 100k D2 哈希基線文檔更新：閉合

正確基線：hero-Q-off `0x907cfc762f41b68b`（重審 v2/v3 獨立復現：1 vs 4 線程一致 + 同種子回放一致，physics_total 兩臂同為 9,920,050）；勿與 hero-Q-on `0xc2ad2809d99a52bb` 混用。重定原因：379c3ef（`hash()` 加入 `founder_centroid` 哨兵）+ a321fbd（奠基英雄跨物種選拔重排基因組）。

### 改了什麼

| 文件 | 改動 |
|---|---|
| `STAGE4-REPORT.md` | 4 處舊值改為 `0x907cfc762f41b68b`（第 78、81、128、151 行；128/151 行括注註明首測值與重定原因）；§3.5 表前新增「基線更新注（2026-12-19，P1-1）」一段，寫明重定原因、復現證據、勿混用 hero-Q-on，並註明本報告所載年結邊界哈希 `0xf19cf99a67204f18` 為階段 4 當時值、第 3 層後重定為 `0xcd7fd0d1b72de785` |
| `STAGE4-REWORK-R3.md` | §3.1 表後新增基線更新注：表內 `0x6047409e10705b33` 保留為 R-3 當時實測記錄，現行基線已重定為 `0x907cfc762f41b68b` |
| `STAGE4-REWORK-R5.md` | §7.2 後新增基線更新注：§7.1「舊基線」100k 值與 §7.2 回歸值保留為 R-5 當時實測記錄，現行基線已重定為 `0x907cfc762f41b68b` |
| `STAGE5-PRECONDITIONS.md` | D3-1 格：D2 100k 值改為 `0x907cfc762f41b68b`，年結哈希同步改為 `0xcd7fd0d1b72de785`（第 3 層後重定，v3 逐字復現；舊值並註）；§6 R-5 基線段與 R-7.5 各加一注，說明舊值已重定、現行基線為 `0x907cfc762f41b68b` |

### 驗證（grep 全倉，不含 `evidence/`）

- `STAGE4-REPORT.md`：新值出現 5 處（第 78、81、128、144 注、151 行）；舊值僅殘留在 §3.5 注（第 144 行）與 128/151 行「首測值」括注內，均已註明為歷史首測值 + 重定原因。
- `STAGE5-PRECONDITIONS.md`：D3-1 格已更新；舊值僅殘留在 §6 注與 R-7.5「已作廢」句，均已註明重定後現行值。
- R-3/R-5 報告：舊值僅殘留在歷史對照表內，均有基線更新注說明保留原因。
- 其餘舊值殘留全部為歷史記錄段落，保留原因如下（未改寫）：
  - `STAGE4-REVIEW.md`（首輪评审，2026-12-15）：评审當時復現報告值，與報告逐字一致。
  - `MODULE3-REPLAY.md`（模塊 3 報告，2026-12-15）：模塊 3 當時實測值，當時正確。
  - `STAGE4-REWORK-R2.md`、`R2-RESEARCH.md`、`STAGE4-REWORK-R8.md`、`STAGE4-REWORK-CLOSEOUT.md`：重修當時的新舊基線對照表，舊基線欄為正確歷史。
  - `crates/deepsim-app/tests/rework_r5_dream.rs:854/874/877`：測試代碼，`assert_ne!` 以舊基線為對照（驗證哈希已改變），改動會改變測試語義，故不改。
  - `STAGE4-REVIEW-v2.md`、`STAGE4-REVIEW-v3.md`、`V3-CHOICE-VOTE-*.md`：评审報告與投票文件，記錄當時未閉合狀態，屬歷史。

## 2. P1-2 — 兩個 report-only 測試加斷言：閉合

### 改了什麼（只改測試斷言，不改被測代碼、不改口徑、不改門檻）

- `crates/deepsim-app/tests/rework_r3_e2e.rs`（`rework_r3_e2e_eight_runs`）：8 次重複的 e2e p95 取中位數，加斷言 `median < 45.0 ms`，超線會失敗；打印文字由「report-only, no assert」改為「e2e asserts median < 45 ms, GEMM report-only」。**GEMM 仍 report-only**（本機 7/8 >30 ms，見 v3；bench 保留 GEMM 斷言）——加 GEMM 斷言會即刻變紅，不屬本次範圍。
- `crates/deepsim-app/tests/module3_probes.rs`（`module3_genetics_single_call_timing`）：50k 口徑加中位數斷言 `median <= 100.0 ms`（3 次取中位數），超線會失敗；其餘口徑（1k/10k/100k）無線，只打印。

### 驗證（release，`--nocapture --test-threads=1`，安靜機 load 0.34 起）

| 測試 | 臨時閾值 1.0 ms（驗證斷言會響） | 真實閾值（確認 pass） |
|---|---|---|
| `module3_genetics_single_call_timing` | **失敗**，exit=101：50k 中位數 91.082 ms（[59.073, 91.082, 100.676]），panic `median must be <= 100 ms, got 91.082 ms`——註：panic 文案仍印舊閾值數字 100（文案寫死），觸發條件是臨時 1.0 閾值 | **通過**，exit=0：1k 中位數 2.109 ms、10k 18.207 ms、**50k 91.647 ms**（[75.756, 91.647, 94.028]）≤ 100 ms、100k 207.981 ms（無線） |
| `rework_r3_e2e_eight_runs` | **失敗**，exit=101：e2e p95 中位數 28.246 ms，8/8 通過，panic `median over 8 reps must be < 45 ms, got 28.246 ms` | **通過**，exit=0：e2e p95s [27.999, 27.882, 27.673, 27.898, 29.304, 28.715, 27.718, 27.072]，8/8 通過，中位數約 27.9 ms < 45 ms；GEMM p95s [28.266, 33.647, 32.261, 29.167, 30.097, 29.312, 37.625, 29.727]（report-only，不斷言） |

臨時值驗證後已還原為真實閾值（45.0 / 100.0），`grep` 核實最終狀態無殘留 1.0 閾值。證據日誌：`evidence/rework-p1-closure/`（`genetics-assert-tempfail.log`、`genetics-assert-real.log`、`e2e-assert-tempfail.log`、`e2e-assert-real.log`）。

誠實說明：50k 中位數 91.647 ms 距 100 ms 線僅 8.4 ms 餘量，且本機計時跨 boot 擺動大（v2/P0-1 boot 約 1.44–1.55×、v3 boot 回升、實施方 83.264/62.884 ms、本審 62.444/69.007 ms）；斷言以中位數口徑計，單次 spike 不會誤殺，但慢 boot 下仍有變紅可能，屬口徑本身特性，非斷言寫錯。

## 3. P1-8 — R-5 報告 gate 數字漂移補注：閉合

`STAGE4-REWORK-R5.md` §4.2 新增更新注：本節 gate 均值 +21.33pp（mean=0.2133）已過期；重審 v2 與 v3 獨立重跑同 gate 均為均值 +20.31pp（mean +0.2031、95% CI [0.0591, 0.3471]，下界 >0），與 v2 逐字一致；成因是 R-2 奠基選拔改變英雄身份（v2 §5.3 已定位）。通過結論不受影響（均值 >10%、下界 >0 兩項仍通過）。§4.2 表格與 GateReport 原文保留為 R-5 當時實測記錄，不改寫。

## 4. 通用驗證

- `cargo check --locked --offline --workspace --all-targets`：**0 告警**（最終樹狀態復核一次；4 個測試日誌內 0 個 warning）。
- `git diff --stat`：6 個文件，37 行新增、9 行刪除；生產代碼（`deepsim-core` / `deepsim-sim` / `deepsim-nn` / `deepsim-app/src`）零改動。
- 未動 R-1/R-2/R-6 的代碼與測試口徑，未改任何回放哈希基線本身，未做 ③ 攤銷口徑修訂。

## 5. 提交

- Commit：提交信息 `stage4 rework P1 closure: P1-1 module3 hash baseline docs to 0x907cfc762f41b68b; P1-2 median assertions on e2e (<45ms) and genetics 50k (<=100ms); P1-8 R-5 gate drift note (+21.33pp -> +20.31pp)`（11 個文件，223 行新增、9 行刪除；hash 見 `git log -1`）
- 內容：6 個修改文件 + 本報告 + `evidence/rework-p1-closure/`（4 個測試日誌）。
- 未提交（沿用此前狀態，不屬本次範圍）：`STAGE4-REVIEW-v2.md`、`STAGE4-REVIEW-v3.md`、`V3-CHOICE-VOTE-*.md`、`evidence/review-v2/`、`evidence/review-v3/`、`evidence/rework-p01/`。

## 6. 下一步（不屬本次實施）

P1-1、P1-2、P1-8 已閉合。按用戶批准的選項 (a)，下一步由主 agent 派新獨立评审做 v4 重審（預計約 89.5→90 壓線，見 v3 §8；該估算對 A1/A2 判斷敏感，A1 的 R-7 未驗證扣 1 分與 A4 的 GEMM/tick 扣 2 分無法在本機消除）。
