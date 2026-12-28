# DeepSim v1.5 — MVP 落地设计综合（Altare 后端 + Web 前端）

- 日期：2026-12-28；决策：后端放 Altare 容器、前段做成 web（用户 2026-12-28 定）
- 来源：三名研究员并行研究（后端 / 前端 / 集成与计划），结论已对齐；本文件是综合稿，不是任一研究员的原文
- 状态：研究完成，待用户批准实施

## 1. 定稿架构（三个研究员一致）

```
浏览器
  │  https://deepsim.onlymagics.dpdns.org（新子域名，加进 tunnel ingress）
  ▼
Cloudflare Tunnel（cloudflared，容器内）
  │  ingress：deepsim.onlymagics.dpdns.org → http://127.0.0.1:8080
  ▼
Caddy :8080（内部门户，加路由）
  ├─ /            → 静态前端（/root/deepsim-web）
  ├─ /api/*、/ws  → 反向代理 → 后端 127.0.0.1:8901（第 2 期才有）
  └─ /replay/*    → 静态录像文件（Caddy 直 serve，第 1 期）
        │
        ▼
后端 deepsim-server（新建 crate，第 2 期）
  axum + tokio-tungstenite；模拟循环跑独立 std 线程（绝不进 tokio runtime）；
  FullSim / TickScheduler::step 从测试 harness 提升为库；FrameExtractor 产快照
        │
        ▼
引擎 deepsim-sim（Rust，CPU 单线程 tick；Burn NN 走 CPU 后端；无 GPU）
浏览器渲染：WebGL2 实例化（LOD 三档），Canvas 2D 只作降级兜底
```

关键共识：**单域名同源**（前端与 API 同域不同路径，零 CORS）；前端静态托管选容器内 Caddy，不用 Muse Space（Space 是备选，日后要账号/云存档时再迁）。

## 2. 核心判断：先做录像回放，再做实时（三个研究员中集成研究员力主，后端与前端研究员的设计与之兼容）

理由：引擎是确定性的，同种子同输入重放哈希一致（D2 已通过）——**录一次等价于一次可验证的真实运行**，不是录屏。录像模式运行时 CPU 接近零、不怕宿主机 load、不怕容器重启、断网可续播、哈希链可复验。实时跑在 Altare 上买不到录像给不了的东西，却要持续付 CPU 与抖动的代价。

- 第 1 期只做录像回放；第 2 期再加实时后端（10k 口径、按需开 session、无人看自动停）。
- 前端六个视图与渲染管线两期共用：第 1 期数据来自静态录像文件，第 2 期同一套视图接 WebSocket。

## 3. 规模档位（三个研究员一致，以本机实测数为口径，容器数待实测）

| 档位 | 本机 tick | 容器预估 | 结论 |
|---|---|---|---|
| 5k | ~1.5 ms | ~2–4 ms | 保底档，任何时候都稳 |
| 10k | ~3 ms（p95 393 µs，阶段 2 实测） | ~4–8 ms | **默认档**，20 TPS 轻松 |
| 50k | ~15 ms | ~20–40 ms | 降到 10 TPS，或接受偶发卡顿 |
| 100k | ~28.7 ms | ~40–70 ms | 20 TPS 不行；只能后台慢跑 + 看回放/统计 |

100k 全速不行的量化原因：本机已占 28.7ms/50ms 预算（57%），容器争用 ×1.3–2.5 后预算吃光；遗传年结单次调用在容器单线程下约 250–340 ms，须异步/错峰。内存不是约束（100k 一年峰值 RSS 约 100.9 MB；容器 4 GiB 内 RSSHub+FreshRSS 约 320 MB）。

## 4. 前端第一版（前端研究员）

- **六个视图**：小镇地图（主视图，2048×2048 m，实体位置/地点/英雄/昼夜明暗）；人口与实体（Hot/Cold/廉价三数、可见/剔除/溢出）；需求与工作（饥饿/精力/健康/心情直方图、16 动作、16 职业、8 地点占用）；英雄与做梦（≤72 英雄、H1/H2、做梦步数、max-Q 曲线与告警）；遗传与演化（F_year 六分量、物种数、Qst、新颖度饱和度）；事件日志 + 性能/确定性（事件流、tick 均值/p95、TPS、种子、回放哈希、存档大小）。
- **明确不做**：放置建筑/改地形、给市民下指令（引擎无玩家命令 API）、账号/多人/云存档、Mod 商店/SDK 界面、100k 全量、回放 seek 界面、3D 视角；城镇库存池面板不做——引擎里没有城镇库存池，只有个人财富聚合。
- **数据流（第 2 期实时形态）**：WebSocket 单连接 + 二进制帧；模拟 20 TPS，后端 2 Hz 推快照、浏览器 60 FPS 插值；聚合 1 Hz；事件实时追加。LOD 三档：拉近逐个推（每实体 18–24 B）、中距离按格聚合、全图只推 64 区域聚合 + 热力图。全量推不动（10k×64B=640KB/帧）。
- **最小交互**：暂停/继续、1×/3×/10× 调速、地图平移缩放、点实体看详情、跟随英雄、覆盖层切换、换种子重开、下载存档（.dsim，5–8 MB）。
- **排布**：桌面左大地图 + 右标签页 + 底部事件流 + 顶部时间条；手机单列地图全屏、面板收进底部抽屉、控制条浮底，默认只显示时钟/人口/TPS。

## 5. 后端（后端研究员）

- **形态**：新建 `crates/deepsim-server`（axum + tokio-tungstenite）；tokio/serde 已在 Cargo.lock，只需新增 axum 等 pin 版。第一步是把 `FullSim` 从测试 harness 提升为库，不是重写模拟逻辑（同一份代码路径才能保哈希与验收一致）。不复用现有 `deepsim-app` 二进制（固定 10k×200 tick 跑完退出，无服务形态）；不手写 std-only HTTP/WS。
- **接口**：`GET /api/health`（cron 看门狗）、`GET /api/state`（聚合快照）、`GET /api/snapshot?x,y,r`（视口内实体，有 cap，禁无参全量）、`WS /ws`（聚合 @10Hz + 位置 @2Hz）、`POST /api/control/pause|resume|speed`（公开但限流有界）、`POST /api/control/reset|save|load`（Bearer token，不进前端）。
- **构建部署**：**容器内编译不可行**（本机 target/ 已 98G；容器盘 15GiB、1.25 核、链接 Burn/wasmtime 可能 OOM）。本机 `cargo build --release -p deepsim-server`（Rust 1.100.1，--locked）→ scp 单个二进制（约 30–40MB，参考 deepsim-app 28MB）到 `/root/deepsim/`。本机 Ubuntu 24.04 glibc 2.39，容器 Ubuntu 26.04 glibc 更新，旧 glibc 二进制在新 glibc 上可跑；实测 ldd 只有 libm/libstdc++/libgcc_s/libc，无 X11/OpenGL 依赖。启动沿用 start.sh 模式（pkill + nohup + 日志）；**同时把 cloudflared 补进 start.sh**（现不在里面，容器重启后隧道要手动重启，是已知坑）。
- **保活**：cron 每 5 分钟 curl `/health` 失败则重启；server 自身 catch_unwind 隔离单请求 panic；存档放 `/root/deepsim/data/` 只留最近 N 个，重要存档定期 rsync 回本机 evidence/（容器盘视为易失）。
- **安全**：世界单例（全站共用一个世界）；reset/改规模/改种子/save/load 必须 Bearer token；公开控制限流且有界（TPS 上限 20、规模上限 50k 写死）；WS 限并发（如 20 连接）+ 每 IP 限连；server 只绑 127.0.0.1:8901。

## 6. 分期计划（集成研究员，综合后）

| 期 | 交付物 | 依赖 | 验收标准 |
|---|---|---|---|
| 第 0 期 部署准备（0.5–1 天） | 可部署二进制（钉死 commit SHA）+ start.sh 补 cloudflared 与后端 + 外部 uptime 监控 | 新 token 推 stage 5 四批提交（24ec7b5、6285f46、bebc0bb、2bde3b6）；musl 或同版本编译验证 | 容器上 10k×200 tick 冒烟，终点哈希与本机逐字一致；pkill 后 cron 探活自启；uptime 告警能到人 |
| 第 1 期 录像回放 demo（1–2 天） | 公开 URL（deepsim.onlymagics.dpdns.org）：静态前端 + 一个 10k 录像（200 tick 循环或抽稀 1 游戏年） | 第 0 期；录像在本机生成，不占容器 CPU | 打开即见小镇在动；停掉后端进程录像照常播；终点哈希与生成时一致；页脚有口径标注（10k、种子、SHA、非验收口径） |
| 第 2 期 实时后端（2–4 天） | 容器内 Rust HTTP+WS 服务（127.0.0.1:8901）：10k、单 session、固定步长、WS 推快照、闲 10 分钟自动停；前端加 live 开关与种子选择 | 第 1 期；容器 10k tick 实测 | 容器上 10k live 持续 ≥10 TPS；WS 延迟 p95 <500 ms；RSSHub 30 分钟刷新不受影响；无人看 10 分钟后自动停 |
| 第 3 期 互动与可分享（3–5 天） | tick 边界命令、场景画廊、可分享回放链接（种子 + tick → 确定性重推）、管理端 basic auth、状态页 | 第 2 期；鉴权落地 | 命令在 tick 边界生效且哈希与本机同输入重跑一致；分享链接异机重推同一哈希；管理端无鉴权进不去 |

与阶段 5 的关系：第 0–3 期**不满足任何 A 节外部机器验收项**（A1/A4/A5/A6/B11/B12 等），也不替代它们；demo 页脚必须写明演示口径，不得冒充验收通过。阶段 5 整体仍未完成（16 项外部机器项、I-2 Hot cap、H-9 新线数字与 max-Q 门槛待确认）。

## 7. 风险清单（按严重度，三个研究员重合项已合并）

1. **容器重启后服务不恢复**（中/高）：tunnel + Caddy + RSSHub + 后端全灭到人工 SSH。缓解：cloudflared 与后端写进 start.sh；核查 /entrypoint.sh（PID 1 tini 之下）能否改成开机自调 start.sh；外部 uptime 监控告警。
2. **宿主机高 load 拖垮实时 tick**（高/高，已观测 load 103–132）：缓解：默认录像模式；live 只跑 10k + 固定步长 + 掉帧降速；前端明示 tick 率与“宿主机忙”。
3. **容器闲置封存**（低/高）：RSSHub 流量已让新容器活了 13 天；再加本机 cron 每 15 分钟 curl 公网 demo URL 做健康检查（真实入站流量）；录像与前端 bundle 在本机留异地备份。
4. **公网无鉴权入口被滥用**（低/中）：公开面只读；开新 run/改种子/注入命令放 127.0.0.1 + basic auth 或一次性 token；单 session + 速率限制 + 闲时自动停。
5. **push token 过期、代码不同步**（已发生/中）：stage 5 四批提交未上 GitHub；H-8 修的两个真问题只在本地。缓解：先开新 classic token（repo scope）推上去；部署二进制钉死 commit SHA，SHA 写进 demo 页脚。
6. **二进制与容器 glibc 不匹配**（中/中）：优先 musl 静态编译，或在同版本 Ubuntu 26.04 环境编译；首次部署跑 ldd 与冒烟，哈希与本机对照。
7. **前后端版本漂移**（低/低–中）：协议版本化（/api/v1/ + payload 内 format_version）；录像文件头带版本；前端拒绝不匹配版本并提示。

## 8. 开工前必须做的三项验证（三名研究员一致，各自独立提出）

1. **容器重启能否自愈**：读 /entrypoint.sh 全文，确认能否加 start.sh 调用；做一次“重启容器 → 全部服务自愈”演练。不过关则后续一切留人工恢复预案。
2. **容器上 10k/50k 真实 tick 成本**：把现成 release `deepsim-app` 二进制 scp 上容器跑 10k×200 tick 三次取中位数/p95，RSSHub 刷新时段再跑一次；不要凭本机数字定 TPS 与默认规模。
3. **真实快照样本与 WS 链路**：跑阶段 2 的 10k demo，dump 一份真实 WorldSnapshot + ExtractReport 转 JSON，逐字段核对前端六个视图要的量（尤其实体详情查询与职业/地点显示名，D-9 注明未冻结）；再部署最小 WS 原型，用手机 Brave 在 4G 下实测首帧延迟、10 分钟丢帧率、流量消耗。

## 9. 待用户决定的事

1. 是否按本计划实施（第 0 + 1 期先行）？
2. 阶段 5 四批提交上 GitHub 须开新 classic token（DeepSim-push 已于 2026-12-26 过期）——实施时须他配合开 token（浏览器任务走他的 GitHub 登录）。
3. 仍待确认的两项旧事（不阻塞 demo，但阻塞阶段 5 完成）：H-9 新线数字（最坏保存 <250 ms / 加载 <100 ms；基准 <200/<100 ms 不变）与 max-Q 告警是否补暖启动/基线门槛。
