//! 区域图 A* + L4 寻路请求队列（蓝图 §2.5 / 研究文档 §3.3.2 v3）。
//!
//! 两层寻路的分工（方案 A）：
//! - 本文件：**区域图 A\***——64 节点区域图上的 Dijkstra（h=0 时 A* 退化为
//!   Dijkstra），只回答“下一区域是哪个”。请求只在“进入新区域 / 目的地改变”
//!   时产生，不在每 tick 每实体产生。
//! - `flow_field`：区域内的方向场（目的地场 / 出口场），实体按场移动。
//!
//! # L4 预算（蓝图 §2.5，写死在注释里，不许挪用）
//! - 常态：A* ≤ 50 请求 × 5–20 µs = 0.25–1.00 ms + 流场摊销 0.01 ms
//!   = **0.26–1.01 ms/tick**。
//! - 突发（唤醒潮等）：A* 75 × 20 µs = 1.50 ms + 0.01 ms = **≤ 1.51 ms/tick**。
//! - 上限：常态 50 请求/tick，突发 75 请求/tick；A* 请求 p95 ≤ 30 µs
//!   是通过线（模型值 5–20 µs × 1.5）。权威实测是阶段 2 的 release 口径
//!   bench（deepsim-app `bench_astar_p95`，20,000 请求，`ASTAR_P95_RELEASE`
//!   输出行，带 p95 ≤ 30 µs 断言；2026-12-14 本机实测 mean 2,043 ns /
//!   p50 2,163 ns / **p95 2,835 ns** / p99 2,985 ns，通过）；debug 口径测试
//!   `astar_request_p95_measurement` 只打印不做断言（`ASTAR_P95` 行）。
//!   注意：“3.15–4.49 µs”是阶段 0 spike 的数字（R-2 重跑 2.82/2.86/
//!   4.37 µs，release 口径），不是阶段 1 实测，不得当作阶段 1 实测引用。
//! - 唤醒重规划排空：黎明 10,000 请求按突发 75/tick 排空需
//!   `ceil(10_000/75) = 134 tick` ≈ 6.7 模拟秒，通过线 ≤ 150 tick
//!   （蓝图 §2.5）；等待期实体按回退转向朝出口格直线移动，不原地卡死
//!   （见 `flow_field::fallback_direction`）。
//!
//! # 确定性
//! 队列排序键（优先级，预约 tick，Entity index）与迁移队列同款；边权是
//! 输入的有序对的确定性函数；处理顺序与结果只取决于队列内容与 tick，
//! 与 wall-clock、线程数无关。`HashMap` 禁入模拟代码（蓝图 §2.7 禁令），
//! 本文件只用 `Vec` / `BinaryHeap` / 定长数组。

use std::cmp::Reverse;
use std::collections::BinaryHeap;

// ---------------------------------------------------------------------------
// 区域图常量
// ---------------------------------------------------------------------------

/// 区域图节点数：世界 8×8 = 64 个区域。
pub const REGION_GRAPH_NODES: usize = 64;
/// 区域图每边节点数。
pub const REGION_GRAPH_DIM: usize = 8;

/// L4 请求上限：常态每 tick 最多处理 50 个区域图 A* 请求。
pub const ASTAR_REQUESTS_PER_TICK: usize = 50;
/// L4 请求上限：突发每 tick 最多处理 75 个（唤醒潮等场景）。
pub const ASTAR_REQUESTS_PER_TICK_BURST: usize = 75;

/// L4 请求队列容量上限。黎明唤醒 10,000 请求是设计内的最大突发；
/// 容量取 2 倍，超了按优先级丢弃最差的请求并计数（不静默吞掉）。
pub const PATH_QUEUE_CAP: usize = 20_000;

// ---------------------------------------------------------------------------
// 请求优先级（数字越小越优先，与迁移队列的 W2 优先口径一致）
// ---------------------------------------------------------------------------

/// W2 硬唤醒产生的重规划请求：最高优先。
pub const PATH_PRIORITY_WAKE_HARD: u8 = 0;
/// 玩家直接下达的移动指令。
pub const PATH_PRIORITY_PLAYER: u8 = 1;
/// 普通重规划（进入新区域 / 目的地改变）。
pub const PATH_PRIORITY_REPLAN: u8 = 2;

// ---------------------------------------------------------------------------
// 区域图 Dijkstra（spike v3 移植；边权与算法不变，测试锁行为）
// ---------------------------------------------------------------------------

/// 区域穿越成本 ∈ [100, 149]（splitmix64 风格混淆，与 (a, b) 有序对一一对应，
/// 同一版本同一输入必得同一权）。注意 (a, b) 与 (b, a) 的权一般不同——
/// 区域图是有向权图，`region_graph_dijkstra` 只保证“恒有路径”，不保证
/// 对称起止对成本相等。
pub fn region_edge_cost(a: usize, b: usize) -> u32 {
    let mut z = (a as u64)
        .wrapping_mul(0x9E3779B97F4A7C15)
        .wrapping_add((b as u64).wrapping_mul(0xBF58476D1CE4E5B9));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z = z ^ (z >> 31);
    100 + (z % 50) as u32
}

/// 内部：一次 Dijkstra，返回（到各节点的距离，前驱表）。
/// `prev[start]` 为 `u8::MAX` 哨兵；图连通（4 邻接网格），恒有路径。
fn dijkstra_full(
    start: usize,
    goal: usize,
) -> ([u32; REGION_GRAPH_NODES], [u8; REGION_GRAPH_NODES]) {
    debug_assert!(start < REGION_GRAPH_NODES && goal < REGION_GRAPH_NODES);
    let mut dist = [u32::MAX; REGION_GRAPH_NODES];
    let mut prev: [u8; REGION_GRAPH_NODES] = [u8::MAX; REGION_GRAPH_NODES];
    dist[start] = 0;
    let mut heap: BinaryHeap<Reverse<(u32, usize)>> = BinaryHeap::new();
    heap.push(Reverse((0, start)));
    while let Some(Reverse((d, u))) = heap.pop() {
        if d != dist[u] {
            continue;
        }
        if u == goal {
            break;
        }
        let ux = u % REGION_GRAPH_DIM;
        let uy = u / REGION_GRAPH_DIM;
        const DIRS: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        for (dx, dy) in DIRS {
            let vx = ux as i32 + dx;
            let vy = uy as i32 + dy;
            if vx < 0 || vy < 0 || vx >= REGION_GRAPH_DIM as i32 || vy >= REGION_GRAPH_DIM as i32 {
                continue;
            }
            let v = (vy as usize) * REGION_GRAPH_DIM + (vx as usize);
            let nd = d.saturating_add(region_edge_cost(u, v));
            if nd < dist[v] {
                dist[v] = nd;
                prev[v] = u as u8;
                heap.push(Reverse((nd, v)));
            }
        }
    }
    (dist, prev)
}

/// 64 节点区域图 Dijkstra：返回（总成本，路径节点数）。
/// 起点 == 终点时返回 (0, 1)。图连通（4 邻接网格），恒有路径。
pub fn region_graph_dijkstra(start: usize, goal: usize) -> (u32, usize) {
    if start == goal {
        return (0, 1);
    }
    let (dist, prev) = dijkstra_full(start, goal);
    // 回溯数路径节点数（prev 链以 u8::MAX 为起点哨兵）。
    let mut len = 1usize;
    let mut cur = goal;
    while cur != start {
        len += 1;
        cur = prev[cur] as usize;
    }
    (dist[goal], len)
}

/// 从 `start` 去 `goal` 的最短路径上，下一步应进入的区域。
/// `start == goal` 时返回 `None`（已在目的地所在区域，调用方应改查
/// 目的地场，而不是出口场）。
pub fn region_graph_next_step(start: usize, goal: usize) -> Option<usize> {
    if start == goal {
        return None;
    }
    let (_, prev) = dijkstra_full(start, goal);
    // 从 goal 沿 prev 回溯到 start 的直接后继。
    let mut cur = goal;
    while prev[cur] as usize != start {
        cur = prev[cur] as usize;
    }
    Some(cur)
}

/// 唤醒重规划队列的排空 tick 数（模型值，供测试与 `PathQueue` 用）：
/// `ceil(requests / per_tick)`。例：黎明 10,000 个重规划请求，按突发上限
/// 75 请求/tick 排空需 `ceil(10000/75) = 134` tick ≈ 6.7 模拟秒
/// （20 TPS），满足 §2.5 “重规划队列 ≤ 150 tick 排空”的通过线。
/// 注意：这是 A* 请求队列的排空，不是迁移队列的排空；两者上限不同
/// （迁移 2,000/tick，A* 突发 75/tick），不要混用。
pub fn replan_drain_ticks(requests: usize, per_tick: usize) -> u32 {
    assert!(per_tick > 0, "per_tick must be > 0");
    ((requests + per_tick - 1) / per_tick) as u32
}

// ---------------------------------------------------------------------------
// L4 请求队列
// ---------------------------------------------------------------------------

/// 一个区域图 A* 请求。`entity` 是 hecs 实体 index（`entity.id()`），
/// 不是 `hecs::Entity`——队列不持有 hecs 句柄，generation 由调用方在
/// 应用结果时复核（实体可能在排队期间死亡；见 `PathResult` 的注释）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PathRequest {
    pub entity: u32,
    pub from_region: u8,
    pub to_region: u8,
    /// 目的地格（区域内线性索引 0–1023；只在 `from == to` 时由调用方
    /// 直接建目的地场，队列本身不消费它，留作调试与追踪）。
    pub dest_cell: u16,
    /// 优先级：0 最高（见 `PATH_PRIORITY_*`）。
    pub priority: u8,
    /// 预约 tick：通常是请求入队的 tick，用于同优先级内的 FIFO。
    pub scheduled_tick: u64,
}

impl PathRequest {
    /// 排序键：（优先级，预约 tick，Entity index）。与迁移队列同款键，
    /// 保证同一批请求的执行顺序在任何机器上都相同。
    pub fn sort_key(&self) -> (u8, u64, u32) {
        (self.priority, self.scheduled_tick, self.entity)
    }
}

/// 一个已处理的 A* 请求的结果。调用方凭 `entity`（index）找回实体后，
/// 须先复核 generation / 存活（排队期间实体可能已死亡或已到达），再把
/// `next_region` 写进实体的寻路状态、向流场缓存要对应出口场。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PathResult {
    pub entity: u32,
    pub from_region: u8,
    /// 下一区域：`start` 去 `to_region` 的最短路径上的第二节点。
    /// `from_region == to_region` 时等于 `to_region`（已在目的地所在区域）。
    pub next_region: u8,
    pub to_region: u8,
    pub cost: u32,
    pub path_len: usize,
}

/// 单个 tick 内 L4 处理的统计（进 `TickReport`，HUD / profiling 用）。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PathTickStats {
    /// 本 tick 处理的请求数（≤ 50 常态 / ≤ 75 突发）。
    pub processed: usize,
    /// 本 tick 是否走了突发上限（积压 > 50 时才开突发）。
    pub burst: bool,
    /// 处理后队列剩余积压。
    pub backlog: usize,
    /// 累计被丢弃的请求数（队列满时按优先级丢弃，见 `PathQueue::push`）。
    pub dropped_total: usize,
}

/// L4 寻路请求队列：上限 50/tick（突发 75/tick），排序键
/// （优先级，预约 tick，Entity index）。每个被唤醒的实体产生 1 个请求
/// 进此队列（蓝图 §2.2），不直接插队。
#[derive(Debug, Default)]
pub struct PathQueue {
    queue: Vec<PathRequest>,
    /// 入队后尚未排序（`push` 只置脏位，`process_tick` 时一次性排序，
    /// 避免每 tick 都付 O(n log n)；同一 tick 内多次 `process_tick`
    /// 不会重复排序）。
    sorted: bool,
    dropped: usize,
    processed_total: usize,
}

impl PathQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// 累计被丢弃的请求数。
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// 累计已处理的请求数。
    pub fn processed_total(&self) -> usize {
        self.processed_total
    }

    /// 入队。队列满（`PATH_QUEUE_CAP`）时：新请求若比队里最差的
    /// （优先级数字最大、预约 tick 最晚、Entity index 最大）更优先，
    /// 则顶掉最差的；否则丢弃新请求。两种情况都计入 `dropped`（顶掉
    /// 的旧请求也算一次丢弃），不静默吞掉。
    pub fn push(&mut self, req: PathRequest) {
        if self.queue.len() >= PATH_QUEUE_CAP {
            let worst_pos = self
                .queue
                .iter()
                .enumerate()
                .max_by_key(|(_, r)| r.sort_key())
                .map(|(i, _)| i);
            match worst_pos {
                Some(i) if req.sort_key() < self.queue[i].sort_key() => {
                    self.queue[i] = req;
                    self.sorted = false;
                    self.dropped += 1;
                }
                _ => {
                    self.dropped += 1;
                }
            }
            return;
        }
        self.queue.push(req);
        self.sorted = false;
    }

    /// 处理一个 tick 的请求：按排序键取前 `budget` 个（常态 50，突发 75），
    /// 逐个跑区域图 Dijkstra，返回结果。已处理的前缀被一次性 drain，
    /// 未处理的部分保持原相对顺序留在队列里（下 tick 继续）。
    ///
    /// 突发判定由调用方（`tick::TickScheduler`）做：积压 > 50 时开突发。
    pub fn process_tick(&mut self, budget: usize) -> (Vec<PathResult>, PathTickStats) {
        if !self.sorted {
            self.queue.sort_by_key(|r| r.sort_key());
            self.sorted = true;
        }
        let n = budget.min(self.queue.len());
        let mut results = Vec::with_capacity(n);
        for req in self.queue.drain(..n) {
            let (cost, path_len) =
                region_graph_dijkstra(req.from_region as usize, req.to_region as usize);
            let next_region =
                region_graph_next_step(req.from_region as usize, req.to_region as usize)
                    .unwrap_or(req.to_region as usize) as u8;
            results.push(PathResult {
                entity: req.entity,
                from_region: req.from_region,
                next_region,
                to_region: req.to_region,
                cost,
                path_len,
            });
        }
        self.processed_total += results.len();
        let stats = PathTickStats {
            processed: results.len(),
            burst: budget >= ASTAR_REQUESTS_PER_TICK_BURST,
            backlog: self.queue.len(),
            dropped_total: self.dropped,
        };
        (results, stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_graph_dijkstra_is_sane() {
        // 全 64×64 起止对：恒有路径、成本为正（除自环）、路径长度 ≤ 64。
        for s in 0..REGION_GRAPH_NODES {
            for g in 0..REGION_GRAPH_NODES {
                let (cost, len) = region_graph_dijkstra(s, g);
                assert!(
                    len >= 1 && len <= REGION_GRAPH_NODES,
                    "bad len {len} {s}->{g}"
                );
                if s == g {
                    assert_eq!((cost, len), (0, 1));
                } else {
                    assert!(cost > 0, "zero cost {s}->{g}");
                }
            }
        }
        // 对角线 (0,0)->(7,7)：曼哈顿 14 步，路径节点数 15。
        let (cost, len) = region_graph_dijkstra(0, 63);
        assert_eq!(len, 15, "diagonal path must be 15 nodes, got {len}");
        assert!(
            cost >= 14 * 100 && cost <= 14 * 149,
            "cost {cost} out of range"
        );
    }

    #[test]
    fn next_step_is_a_neighbour_on_a_shortest_path() {
        // 对全部起止对：next_step 是起点的 4 邻居，且
        // edge(start, next) + dist(next, goal) == dist(start, goal)。
        for s in 0..REGION_GRAPH_NODES {
            for g in 0..REGION_GRAPH_NODES {
                if s == g {
                    assert_eq!(region_graph_next_step(s, g), None);
                    continue;
                }
                let next = region_graph_next_step(s, g).expect("must have a next step");
                let sx = s % REGION_GRAPH_DIM;
                let sy = s / REGION_GRAPH_DIM;
                let nx = next % REGION_GRAPH_DIM;
                let ny = next / REGION_GRAPH_DIM;
                let manhattan = sx.abs_diff(nx) + sy.abs_diff(ny);
                assert_eq!(manhattan, 1, "next {next} is not a neighbour of {s}");
                let (total, _) = region_graph_dijkstra(s, g);
                let (rest, _) = region_graph_dijkstra(next, g);
                assert_eq!(
                    region_edge_cost(s, next) + rest,
                    total,
                    "next step not on a shortest path {s}->{g}"
                );
            }
        }
    }

    #[test]
    fn replan_drain_ticks_math() {
        assert_eq!(replan_drain_ticks(10_000, 75), 134);
        assert_eq!(replan_drain_ticks(10_000, 50), 200);
        assert_eq!(replan_drain_ticks(1_000, 75), 14);
        assert_eq!(replan_drain_ticks(0, 75), 0);
    }

    #[test]
    fn path_queue_caps_work_per_tick() {
        let mut q = PathQueue::new();
        for i in 0..200u32 {
            q.push(PathRequest {
                entity: i,
                from_region: 0,
                to_region: 63,
                dest_cell: 0,
                priority: PATH_PRIORITY_REPLAN,
                scheduled_tick: 0,
            });
        }
        // 常态 50/tick。
        let (res, stats) = q.process_tick(ASTAR_REQUESTS_PER_TICK);
        assert_eq!(res.len(), 50);
        assert_eq!(stats.processed, 50);
        assert!(!stats.burst);
        assert_eq!(stats.backlog, 150);
        // 突发 75/tick。
        let (res, stats) = q.process_tick(ASTAR_REQUESTS_PER_TICK_BURST);
        assert_eq!(res.len(), 75);
        assert!(stats.burst);
        assert_eq!(stats.backlog, 75);
        // 结果按排序键（优先级，预约 tick，Entity index）升序。
        assert_eq!(res[0].entity, 50);
        assert_eq!(res[74].entity, 124);
    }

    #[test]
    fn path_queue_priority_order_beats_fifo() {
        let mut q = PathQueue::new();
        // 先入队 60 个低优先级，再入队 1 个 W2 高优先级。
        for i in 0..60u32 {
            q.push(PathRequest {
                entity: i,
                from_region: 0,
                to_region: 63,
                dest_cell: 0,
                priority: PATH_PRIORITY_REPLAN,
                scheduled_tick: 0,
            });
        }
        q.push(PathRequest {
            entity: 999,
            from_region: 0,
            to_region: 63,
            dest_cell: 0,
            priority: PATH_PRIORITY_WAKE_HARD,
            scheduled_tick: 1,
        });
        let (res, _) = q.process_tick(ASTAR_REQUESTS_PER_TICK);
        assert_eq!(res[0].entity, 999, "W2 request must jump the queue");
        assert_eq!(res.len(), 50);
    }

    #[test]
    fn wake_burst_drains_in_134_ticks() {
        // 黎明 10,000 个唤醒重规划请求，按突发 75/tick 排空：134 tick ≤ 150。
        // 这是 `PathQueue` 上的真实排空循环，不是 `replan_drain_ticks` 的算式。
        let mut q = PathQueue::new();
        for i in 0..10_000u32 {
            q.push(PathRequest {
                entity: i,
                from_region: (i % 64) as u8,
                to_region: ((i * 7 + 13) % 64) as u8,
                dest_cell: 0,
                priority: PATH_PRIORITY_WAKE_HARD,
                scheduled_tick: 0,
            });
        }
        let mut ticks = 0u32;
        let mut processed = 0usize;
        while !q.is_empty() {
            let (res, _) = q.process_tick(ASTAR_REQUESTS_PER_TICK_BURST);
            assert!(res.len() <= ASTAR_REQUESTS_PER_TICK_BURST);
            processed += res.len();
            ticks += 1;
            assert!(ticks <= 150, "replan queue must drain in <= 150 ticks");
        }
        assert_eq!(processed, 10_000);
        assert_eq!(ticks, 134, "ceil(10000/75) must be 134 ticks");
    }

    #[test]
    fn astar_request_p95_measurement() {
        // 实测 64 节点区域图 A*（Dijkstra）请求的耗时分布。
        // 20,000 个确定性起止对（步长与 64 互质的伪随机序列），逐请求计时，
        // 打印 mean / p50 / p95 / p99 / max。通过线 p95 ≤ 30 µs
        // （蓝图 §2.5，模型值 5–20 µs × 1.5）；本测试只度量打印，
        // 不做通过断言——判定写进阶段报告，避免共享 VM 抖动造成假失败。
        // （spike-p1 的同名测试移植；`--nocapture` 看 `ASTAR_P95` 行。）
        let pairs: Vec<(usize, usize)> = (0..20_000)
            .map(|i| ((i * 37 + 11) % 64, (i * 53 + 7) % 64))
            .collect();
        for &(s, g) in pairs.iter().take(1_000) {
            std::hint::black_box(region_graph_dijkstra(s, g));
        }
        let mut durs: Vec<u128> = Vec::with_capacity(pairs.len());
        let mut total_cost: u64 = 0;
        for &(s, g) in &pairs {
            let t0 = std::time::Instant::now();
            let (cost, _len) = region_graph_dijkstra(s, g);
            std::hint::black_box(cost);
            total_cost += cost as u64;
            durs.push(t0.elapsed().as_nanos());
        }
        durs.sort_unstable();
        let n = durs.len();
        let mean = durs.iter().sum::<u128>() / n as u128;
        let p50 = durs[n / 2];
        let p95 = durs[(n as f64 * 0.95) as usize];
        let p99 = durs[(n as f64 * 0.99) as usize];
        let max = durs[n - 1];
        println!(
            "ASTAR_P95 n={n} mean={mean} ns p50={p50} ns p95={p95} ns p99={p99} ns max={max} ns total_cost={total_cost}"
        );
    }
}
