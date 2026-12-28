# DeepSim v1.5 — MVP 第 0 + 1 期实施报告（录像回放 demo）

- 日期：2026-12-28；批准：用户同日批准“先做录像回放”
- 设计稿：`STAGE5-MVP-WEB-DESIGN.md`（第 6 节分期表、第 8 节三项验证）
- 状态：**第 0 期 + 第 1 期完成，公网已上线**；第 2 期（实时后端）未开始
- 本地提交：`9fe2632`（stage4 master，10 个文件，+1,771 行；本提交未推 GitHub——待评审通过后再推；此前 stage-5 四批提交已由主代理用新 token DeepSim-push-2 推到 main `2bde3b6`）

## 公网 URL

- **https://deepsim.onlymagics.dpdns.org/**（静态前端 + 录像回放）
- 录像文件：https://deepsim.onlymagics.dpdns.org/replay/replay_10k_seed20261214.json（7,136,717 字节）
- RSSHub / FreshRSS 已验证仍正常：rss.onlymagics.dpdns.org 200，reader.onlymagics.dpdns.org 302（登录跳转，正常）

## 录像（第 1 期核心）

- 驱动：FullSim + TickScheduler::step + FrameExtractor + Rhai，demo_50k 同款循环，10k 口径（9,500 热 / 500 冷，setup 睡 500 个），固定种子 **20261214**，单线程，200 tick
- 录制器：`crates/deepsim-app/tests/record_replay.rs`（测试形态，不新建 crate、不动生产模拟逻辑；只加了两个 dev 依赖 base64 =0.22.1、serde_json =1.0.157，Cargo.lock 仅 +2 行）
- 终点哈希：**`0xefcc360b5f41c41a`**（引擎自算 `FullSim::hash`，DSP-1.8 口径）
- 确定性：完整 200 tick 跑了**两次**，40 个帧哈希逐个一致、终点哈希一致；修事件累积 bug 后重跑，终点哈希仍为同一值（只改了记录逻辑，未改模拟轨迹）
- 帧：40 帧（world tick 5, 10, …, 200，每 5 tick 一帧；最后一帧即终态）
- 事件：`famine_01`、`drought_01` 各 1 次（均在 tick 0 触发，随第一帧记录）；任务 `treat_sick` 完成 1 次
- 文件：`deepsim-web/replay/replay_10k_seed20261214.json`，7,136,717 字节（≤15 MB 目标）
- 帧格式（format_version 1，base64，小端）：x f32×N、y f32×N、state u8×N、needs u8×4N（0–100）、hot bitset；kind = id % 12；物种与性格 P[8] 在 header 静态数组里
- 录制机耗时（本机 4 核 VM，**不是验收数**）：tick 均值 11.5–12.5 ms、p95 12.5–14.7 ms（FullSim 全系统 tick，含 L2/L3/L3b，与阶段 2 demo 的 0.3 ms 不是同一口径——阶段 2 demo 不跑 L2/L3b NN 推理）

## 前端（静态站，`deepsim-web/`）

- WebGL2 gl.POINTS 单次 draw（位置/颜色/大小属性）+ Canvas 2D 降级；60 FPS 靠帧间线性插值
- 六个视图：地图（2048×2048 口径，实际实体分布 x 0–255 m、y 0–39 m）、人口、需求、英雄、遗传、事件+性能
- 最小交互：播放/暂停、1×/3×/10×、拖进度条、平移/缩放（鼠标+触摸双指）、点实体详情抽屉、跟随英雄（仅英雄槽 0–7）、覆盖层切换（物种/饥饿/状态/只看英雄）、下载录像 JSON
- LOD：拉近画个体点；缩远（scale < 1.2）画 8×8 区域聚合（计数 + 主导物种 + 平均饥饿）
- 页脚写明演示口径：10,000 实体 · 种子 20261214 · 录像回放（非实时）· commit 2bde3b6 · **非阶段 5 验收口径**；全文无 100k 性能数字、无 GPU 帧时间

## A1 验证：重启自愈（结论：无法确认，留了人工恢复预案）

- `/entrypoint.sh` 在容器文件系统里**不存在**（`ls` 报 No such file），尽管 PID 1 是 `tini -g -- /entrypoint.sh`、PID 7 是 `/bin/bash /entrypoint.sh`（两个进程都只跑了约 1 天 5 小时，容器命名空间在此期间重启过一次）。Altare 的入口脚本由宿主机控制，无法确认新建的 /entrypoint.sh 下次启动是否被采用。
- 因此**不能靠 entrypoint 实现重启自愈**，也没有做重启演练（须用户另外批准，且演练本身测不了 entrypoint 是否生效）。
- 已做的缓解：
  - `start.sh` 已补 cloudflared（此前缺失；备份在 `/root/start.sh.bak-20261228`），并注明第 1 期无后端进程；Caddyfile 与 cloudflared-config.yml 亦已备份（`/root/Caddyfile.bak-20261228`、`/root/cloudflared-config.yml.bak-20261228`）。
  - 手动恢复预案：SSH 进容器 → `/root/start.sh` → 确认 cloudflared/Caddy/RSSHub/FreshRSS 全起 → 公网 curl 三条域名。
  - 健康检查 cron（见下）每 15 分钟探活，失败即汇报。

## A2 验证：字段核对（结果在 `evidence/replay_field_check.json`）

跑阶段 2 的 10k 口径、dump 一份真实 WorldSnapshot（tick 1，snapshot_hash `0x7580a5720d75caa3`）+ ExtractReport 转 JSON，逐字段核对：

| 视图 | 结论 |
|---|---|
| 地图 | ✓ pos（Q32.32）、kind（trait_pack % 12）、ai_state（8 种）、hot/cold 均有 |
| 人口 | ✓ hot/cold 计数、visible/culled/overflow、LOD 三档、Draw 计划均有 |
| 需求 | △ needs_q[4] 有，但 200 tick 内**只衰减**（L1 每 tick 约 0.003–0.012）、无进食/恢复动作；直方图基本是初值缓慢下移 |
| 英雄 | △ 8 个奠基槽（年龄 20、seq、血统掩码）有，位置可跟随；但 F_life 历史为空、做梦未接入（无 max-Q 曲线）；**快照的 heroes 数组为空**（HeroWeights 只在发布权重后才有） |
| 遗传 | △ 物种划分有：8 个物种，数量 [3925, 229, 224, 157, 4570, 451, 227, 217]，主导 45.7%；性格 P[8] 有（0–1）；但 F_year 六分量、Qst、新颖度饱和度**全无**（须跑到年结，每 100,000 tick） |
| 事件+性能 | △ Rhai 事件（famine_01/drought_01）与 tick 耗时（wall_us）有；但**快照的 events_log_tail 为空**（Rhai 事件只活在 ScriptRuntime 自己的日志里，不进快照），事件视图的数据来自录像逐帧记录的 Rhai 结果，不是快照 |
| 职业/地点/财富 | ✗ 全无：task_ref/path_ref 全为 0，无职业、地点注册表、财富池字段；前端未编造这些内容 |

另：抽取器热可见上限 MAX_VISIBLE_HOT = 5,000，故 HUD 的可见数是 5,500（热 5,000 + 冷 500）、溢出丢弃 4,500；**地图本身画全部 10,000 个实体**（直接取 sim 状态，不走抽取器的 visible 集），人口页已写明这一区别。

## A3 验证：容器上 10k 实测（阶段 2 demo 二进制，三次）

| 轮次 | tick 均值 | p50 | p95 | max | extract p95 |
|---|---|---|---|---|---|
| 1 | 322.8 µs | 119.0 µs | 1.531 ms | 2.979 ms | 1.433 ms |
| 2 | 479.5 µs | 136.2 µs | 2.121 ms | 6.305 ms | 1.876 ms |
| 3 | 232.9 µs | 102.6 µs | 691.3 µs | 2.202 ms | 621.7 µs |

中位数：均值 322.8 µs、p95 1.531 ms。三次全部 exit 0，末态均为 hot 9,500 / cold 500。口径说明：这是**阶段 2 demo 循环**（L0/L3/迁移/抽取/脚本），不是 FullSim 全系统 tick；FullSim 的 tick 成本只在录制机上测过（均值约 12 ms，见上），容器上的 FullSim tick 尚未测——第 2 期实施前须先测。

## 部署步骤（已做）

1. DNS：`cloudflared tunnel route dns altare-rsshub deepsim.onlymagics.dpdns.org`（CNAME 已建）
2. tunnel ingress 加 `deepsim.onlymagics.dpdns.org → http://127.0.0.1:8080`
3. Caddyfile 加 `@deepsim host` 路由（`/` → /root/deepsim-web，`/replay/*` → /root/deepsim/replay），`caddy validate` 通过后 `caddy reload`
4. 前端 + 录像 scp 到容器（/root/deepsim-web/、/root/deepsim/replay/）
5. 重启 cloudflared 生效（新配置只在启动时读）
6. 公网验证：deepsim 首页 200（标题正确）、录像 JSON 200（7,136,717 字节逐字节一致）、rss 200、reader 302

### 部署中的一次事故（已恢复）

重启 cloudflared 时用的 `pkill -f "cloudflared tunnel --config …"` 把执行这条命令的 SSH shell 自身也匹配上并杀掉了（命令字符串本身含该模式），导致新 cloudflared 没启动、隧道断了约 1 分钟。已用 `nohup cloudflared … &`（不再 pkill）恢复，隧道 PID 19635，公网三条域名随后全部验证通过。教训：以后在容器内 pkill 一律用 `pkill -x <进程名>`，不用 `-f` 长模式串。

## 保活监控（E）

- cron `deepsim-demo-health-check`：每 15 分钟 curl 公网首页 + 录像 JSON（须 200、录像约 7,136,717 字节）；正常时安静，失败时汇报到本对话；不自动修复。
- 手动触发一次验证：已跑完，状态 succeeded（约 15 秒），无失败、无汇报（符合“正常时安静”的设计）。
- 下次自动运行：2026-12-28 16:04 左右（香港时间）。

## 未做的事

- **1 游戏年长录像未录**：200 tick 循环是第 1 期交付物；1 年（100,000 tick）须约 8–13 分钟录制，且每 10 tick 一帧的 f32 全量帧体积约 900 MB，须先做差分/量化编码，留待后续。
- **容器重启演练未做**：须用户另外批准；且 A1 已确认 entrypoint 路径走不通，演练只能验证“人工跑 start.sh 能恢复”，不能验证“重启后自动恢复”。
- **GitHub push 未做**：push token 已过期；主代理另在开新 token DeepSim-push-2。
- **无真机浏览器验证**：公网 HTTP 200、JSON 可解析、JS 语法检查通过均已验证；但页面在真实浏览器（桌面 Brave、手机）里的 WebGL 渲染与交互未验证——请主代理/用户打开 https://deepsim.onlymagics.dpdns.org/ 亲眼确认小镇在动。

## 第 2 期的前提条件

1. 先在容器上实测 FullSim 10k tick 成本（A3 只测了阶段 2 demo 循环；录制机上 FullSim 均值约 12 ms，容器数未知）——决定 live 模式的 TPS 档位。
2. 新建 `deepsim-server` crate（axum + WS），把 FullSim/TickScheduler 从测试 harness 提升为库（设计稿 §5）。
3. 鉴权：reset/改规模/改种子/save/load 必须 Bearer token，不进前端；公开控制限流有界。
4. 阶段 5 的 16 项外部机器验收仍待办，demo 不改变这一状态；demo 页脚口径标注须一直保留。
