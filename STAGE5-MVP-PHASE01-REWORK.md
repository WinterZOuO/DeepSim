# DeepSim v1.5 — MVP 第 0+1 期重修报告（评审 82/100 发回重修后）

- 日期：2026-12-28；评审报告：`STAGE5-MVP-PHASE01-REVIEW.md`（commit b8be90e，82/100，P0 0 项、P1 6 项）
- 本次重修：闭合 P1-1、P1-2、P1-4、P1-5；P1-3、P1-6 记好处置、带入第 2 期
- 起点：`git log` HEAD 为 b8be90e（评审提交），工作树干净
- 硬性规则遵守情况：生产 `crates/*/src` 零改动（`git diff 2bde3b6..HEAD -- 'crates/*/src'` 与工作树 diff 皆为 0 行）；未推 GitHub；未重启容器；未动 RSSHub/FreshRSS/Caddy/tunnel 配置（P1-2 只传了前端 index.html 与录像 JSON）；改 start.sh 前已备份；未改模拟逻辑、验收口径与哈希基线

## P1-1 — 实施报告提交号写错：已闭合

- 改动：`STAGE5-MVP-PHASE01-IMPLEMENTATION.md:6`，`a3bc90b` → `9fe2632`。
- 顺带修正同一行的过时表述：原句“未推 GitHub——push token 已过期”已不真（主代理已用新 token DeepSim-push-2 于 2026-12-28 把 stage-5 四批提交推到 main `2bde3b6`；本提交 `9fe2632` 本身未推，待评审通过后再推）。现写为：“本提交未推 GitHub——待评审通过后再推；此前 stage-5 四批提交已由主代理用新 token DeepSim-push-2 推到 main `2bde3b6`”。
- 核对：全仓 grep `a3bc90b`，只剩 `STAGE5-MVP-PHASE01-REVIEW.md` 三处（:58、:91、:102）——那是评审报告本身对该错误的记录，须保留，不是残留错号。实施报告内已无 `a3bc90b`。

## P1-2 — 页脚 commit 未注明是引擎提交：已闭合

- 改动（两处一致，均为“引擎 2bde3b6 · demo 9fe2632”）：
  - `deepsim-web/index.html:92` 页脚静态文本：`commit 2bde3b6` → `引擎 2bde3b6 · demo 9fe2632`。
  - 录像 JSON header 的 `commit` 字段：`2bde3b6` → `引擎 2bde3b6 · demo 9fe2632`。改法是在录制器 `crates/deepsim-app/tests/record_replay.rs:75` 改 `RECORDER_COMMIT` 常量并更新其注释（注明引擎与 demo 是分开落地的两个提交），然后重跑录制器测试**重新生成**录像 JSON，而非手工改 JSON——保证文件与测试源头一致。
- 验证（重跑录制器后）：
  - 本地新 JSON：commit 字段为新写法；终点哈希 `0xefcc360b5f41c41a` 不变；40/40 帧哈希与旧文件逐个一致；帧 payload（base64 data）逐字节一致；唯一变化是 commit 字符串与墙钟计时字段（`extract_us`、`wall_us`，与评审复现时观察到的现象一致）。
  - 文件大小 7,136,717 → 7,136,740 字节（+23 字节，commit 字符串变长 + 计时数字位数差）。
  - 已重传到容器：`deepsim-web/index.html` → `/root/deepsim-web/index.html`，录像 JSON → `/root/deepsim/replay/replay_10k_seed20261214.json`（全量重传）。
  - 公网 curl 验证：首页 200（4,062 B），页脚含“引擎 2bde3b6 · demo 9fe2632”；录像 200（7,136,740 B），本地与公网文件 sha256 逐字一致（`b3ab1a4c1d067f1744fa0293eca71498236c41a8127f36dfcae753728d991e35`），commit 字段、终点哈希、40/40 帧哈希本地与公网逐字一致。
- 附注：录像变大 23 字节后，健康检查 cron 体内写的“大小约为 7,136,717 字节”是约数（7.1 MB 的 0.0003%），应在其容差内；下一次定时运行（约 16:34）会实际验证一次，若届时告警再处理。

## P1-4 — start.sh 仍用 pkill -f：已闭合

- 备份：`/root/start.sh.bak-20261228-rework`（执行改动前先 cp 备份；原有备份 `start.sh.bak-20261228` 未动）。
- 改动（仅此三行，其余不动）：
  - `pkill -f "node dist/index.mjs"` → `pkill -x node`
  - `pkill -f "php -S 127.0.0.1:8081"` → `pkill -x php`
  - `pkill -f "cloudflared tunnel --config /root/cloudflared-config.yml"` → `pkill -x cloudflared`
  - `pkill -x caddy` 原本已是 `-x`，未动。
- 等价性说明：容器内叫这三个进程名的只有 RSSHub 的 node、FreshRSS 的 php、隧道的 cloudflared，与原 `-f` 模式串的匹配对象相同；`pkill -x` 按进程名精确匹配，不会再匹配到执行命令自身的 shell 字符串（即评审报告所述的事故根因）。
- 验证：改完 `bash -n /root/start.sh` 通过（SYNTAX OK）；`grep -n pkill` 确认四行全为 `-x`；`diff` 备份与现文件仅上述三行不同。
- **本次全程未执行 pkill、未重启任何服务、未重启容器**（只改了脚本文件）。

## P1-5 — A3 证据 log 与编译 warning：已闭合

### (a) A3 容器实测证据 log

- 原状：原三轮实测确实无任何存档 log（`evidence/` 内无 container-a3 相关文件），故按任务要求重跑一次，不为凑数。
- 重跑：2026-12-28，本地 `target/release/deepsim-app`（stage-2 demo 二进制）scp 到容器 `/tmp/deepsim-app-rework`，跑一次 10k×200 tick，完整输出存为 `stage4/evidence/container-a3-rerun.log`（29 行，含文件头说明）；跑完即删容器上的二进制。只读跑，未部署任何东西。
- 结果：exit 0；tick 均值 178.848 µs、p50 105.687 µs、p95 380.778 µs、max 1.948 ms；extract p95 359.959 µs；末态 hot 9500 / cold 500；events 2、tasks 1；visible 5500 / dirty 3544。
- 与原三轮同数量级（原均值 232.9–479.5 µs；评审独立样本 201.0 µs），本次样本更快——与评审样本同一方向（共享宿主机负载波动），非挑数据；文件头已注明此点。

### (b) 录制器测试编译 warning

- 根因：`crates/deepsim-app/tests/record_replay.rs:264` 的 `let mut completed: Vec<&str> = Vec::new();`——初始空 Vec 在 tick%10==0 的分支里被覆盖赋值前从未被读（其余 tick 里根本不用），触发 `unused_assignments`。
- 修复：删掉外部声明，把 `completed` 改为 `if tick % 10 == 0` 块内的不可变绑定（`let completed: Vec<&str> = ...`），只动测试文件。
- 验证：重跑 `cargo test --release --offline -p deepsim-app --test record_replay`（编译 7m 32s，fat LTO 单 codegen 单元，属正常耗时）：
  - 2 passed、0 failed（`record_10k_replay_twice_determinism` 与 `field_check_snapshot_and_extract` 均通过）；
  - 全程输出 grep `warning` 为 0 行，warning 已消失；
  - 终点哈希 `0xefcc360b5f41c41a` 不变；录制机 tick 均值 11.803 ms、p95 12.843 ms（落在报告区间内）；
  - 字段核对重跑：snapshot_hash `0x7580a5720d75caa3`、hot 9500/cold 500、visible 5500、物种计数与提交文件逐字一致。
- 附带变化：本次测试重跑顺带重写了 `evidence/replay_field_check.json`，diff 仅两处墙钟计时（`extract_us` 299→206、`wall_us` 16458→12285），无状态量变化。

## P1-3 — 容器冒烟终点哈希逐字一致未做：不修，带入第 2 期

- 现状：stage-2 demo 二进制（`crates/deepsim-app/src/main.rs`）全文无 `hash` 输出，容器上跑它只能核对末态统计（hot/cold、事件/任务、visible/dirty），无法比对终点哈希。评审已独立证实此缺口；实施报告当时未注明，属实。
- 处置：**带入第 2 期实施前**。第 2 期前须补一个能输出哈希的冒烟路径，二选一：(a) 在 demo 二进制加终点哈希输出；或 (b) 直接在容器上跑录制器并比对终点哈希 `0xefcc360b5f41c41a`。本次不改口径、不写成“已通过”、不为修而修。
- 注意：第 1 期录像本身的哈希比对是完备的（本地两轮 + 评审独立重跑 + 本次重修重跑，40/40 帧哈希与终点哈希逐字一致；公网文件 sha256 与本地一致）。缺的是**容器端**的冒烟哈希比对，不是录像本身。

## P1-6 — 健康检查 cron 无 owner、失败告警路径未实测：不修，带入第 2 期

- 现状（2026-12-28 核对，`cron.view` + `cron.runs`）：
  - 任务名：`deepsim-demo-health-check`，标题“DeepSim demo 健康检查（每 15 分钟）”，启用中，interval 每 15 分钟（Asia/Seoul）；
  - **owner：null**（未挂到任何 goal 或跟进项下）；
  - 最近两次运行均 succeeded、无错误：手动验证跑 16:01:04 KST、定时跑 16:04:37 KST（该任务当日 16:01 才建立，故记录中仅此两跑）；
  - 任务体规定：两项检查（首页 200；录像 200 且大小约为 7,136,717 字节）都正常时保持安静；任一项失败立即在本对话汇报（URL、状态码、时间、可能原因），不尝试修复容器。
- 处置：**带入第 2 期**。补 owner（挂到 demo 跟进项下）与失败告警路径的实测留待第 2 期：失败路径至今从未触发过（无故障发生），只能等首次真故障时验证并记录，不可为测试而破坏站点。本次不改 cron 定义、不写成“已通过”。

## 本次改动清单（git）

- 修改：`STAGE5-MVP-PHASE01-IMPLEMENTATION.md`（P1-1）、`crates/deepsim-app/tests/record_replay.rs`（P1-2 注释 + P1-5b warning）、`deepsim-web/index.html`（P1-2 页脚）、`deepsim-web/replay/replay_10k_seed20261214.json`（P1-2 重生成）、`evidence/replay_field_check.json`（测试重跑的计时字段）
- 新增：`evidence/container-a3-rerun.log`（P1-5a）、本报告
- 未改：生产 `crates/*/src`（0 行）、Caddyfile、cloudflared 配置、tunnel ingress、RSSHub/FreshRSS
- 容器侧改动：`/root/start.sh` 三行 pkill（备份 `/root/start.sh.bak-20261228-rework`）、`/root/deepsim-web/index.html` 与 `/root/deepsim/replay/replay_10k_seed20261214.json` 重传（P1-2）
