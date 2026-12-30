//! 阶段 2 事件与任务清单（蓝图 §9 阶段 2：5 事件 + 3 任务；
//! §7.3：事件脚本 p95 ≤5 ms、任务 ≤10 ms）。
//!
//! 清单即源码：事件名、触发条件、Rhai 源码都在这里；
//! 研究文档 §2.5/§2.6 只给了 `famine_01` 一个示例与
//! “5 个示例事件 + 3 个示例任务”的数量要求，未逐个点名，
//! 故以下 5+3 由本模块按同一范式定义（条件见各条 `trigger`）。
//! 业务字符串（`famine` / `market_price_spike` 等）只出现
//! 在本模块的数据与脚本源码里，**不进 Host 核心代码**
//! （蓝图 §1.3 Host 耦合度指标；Host 只认 `ScriptCommand`）。
//!
//! Scope 变量（`ScriptScope` 注入，均为 i64）：
//! `food_stock` 食物存量、`water_stock` 水存量、`population` 人口、
//! `housing` 住房数、`avg_health` 平均健康（0–100）、`day` 游戏天；
//! Stage 5 P5 市长脚本另用 `storage_rooms` 已完工储藏室数、
//! `workshop_rooms` 已完工工坊数。
//! 脚本可调的 host 函数只有白名单五项；脚本返回值恒为 `bool`。

use rhai::AST;

/// 一个事件：条件脚本（返回 bool）+ 触发条件说明。
/// 条件为真时脚本内的 `set_flag` / `emit_event` 写命令缓冲，
/// 在 tick 边界由 Rust 应用；脚本本身不直接改世界。
pub struct EventDef {
    /// 事件 id（同时是日志/回放里的名字）。
    pub id: &'static str,
    /// 触发条件（中文说明，与脚本逻辑一致）。
    pub trigger: &'static str,
    /// Rhai 条件脚本源码（返回 bool）。
    pub source: &'static str,
    /// 编译好的 AST（加载时编译；编译失败则整个包拒绝加载）。
    pub ast: AST,
}

/// 一个任务：完成判定脚本（返回 bool）+ 前置旗 + 奖励说明。
/// 奖励由 **Rust 侧**按 `reward` 应用（脚本不直接发奖励，
/// 研究文档 §2.5）。
pub struct TaskDef {
    /// 任务 id。
    pub id: &'static str,
    /// 完成条件（中文说明，与脚本逻辑一致）。
    pub trigger: &'static str,
    /// 前置旗：须为真才评估（`None` = 无前置）。
    pub requires_flag: Option<&'static str>,
    /// 奖励（Rust 侧应用的命令说明）。
    pub reward: &'static str,
    /// 奖励标志名（完成时 Rust 写入命令缓冲的 `SetFlag` 名）。
    pub reward_flag: &'static str,
    /// Rhai 完成判定脚本源码（返回 bool）。
    pub source: &'static str,
    /// 编译好的 AST。
    pub ast: AST,
}

/// 5 个事件（`EVENTS` 的顺序即同一 tick 内的评估顺序，
/// 命令缓冲按此顺序追加；双事件测试锁定该顺序）。
pub const EVENT_SOURCES: [(&str, &str, &str); 5] = [
    (
        "famine_01",
        "每 tick 评估：食物存量 < 2×人口 且未立 famine 旗",
        r#"
if food_stock < population * 2 && !has_flag("famine") {
    set_flag("famine", true);
    emit_event("market_price_spike");
    true
} else {
    false
}
"#,
    ),
    (
        "drought_01",
        "每 tick 评估：水存量 < 人口 且未立 drought 旗",
        r#"
if water_stock < population && !has_flag("drought") {
    set_flag("drought", true);
    set_flag("water_shortage", true);
    emit_event("water_rationing");
    true
} else {
    false
}
"#,
    ),
    (
        "festival_01",
        "每 tick 评估：day > 0 且为 30 的倍数 且食物存量 > 4×人口",
        r#"
if day > 0 && day % 30 == 0 && food_stock > population * 4 {
    emit_event("festival");
    set_flag("celebration", true);
    true
} else {
    false
}
"#,
    ),
    (
        "migration_wave_01",
        "每 tick 评估：人口 > 8000 且住房 < 人口",
        r#"
if population > 8000 && housing < population {
    emit_event("migration_wave");
    true
} else {
    false
}
"#,
    ),
    (
        "plague_01",
        "每 tick 评估：平均健康 < 40 且未立 plague 旗",
        r#"
if avg_health < 40 && !has_flag("plague") {
    set_flag("plague", true);
    emit_event("quarantine");
    true
} else {
    false
}
"#,
    ),
];

/// 3 个任务（`TASKS` 的顺序即评估顺序）。
/// 元组：(id, 完成条件, 前置旗, 奖励说明, 奖励标志名, 完成判定源码)。
pub const TASK_SOURCES: [(&str, &str, Option<&str>, &str, &str, &str); 3] = [
    (
        "build_well",
        "完成条件：水存量 > 2×人口",
        Some("water_shortage"),
        "奖励（Rust 应用）：set_flag well_built=true + emit task_complete",
        "well_built",
        r#"water_stock > population * 2"#,
    ),
    (
        "stockpile_food",
        "完成条件：食物存量 > 3×人口",
        None,
        "奖励（Rust 应用）：set_flag granary_full=true + emit task_complete",
        "granary_full",
        r#"food_stock > population * 3"#,
    ),
    (
        "treat_sick",
        "完成条件：平均健康 > 70",
        None,
        "奖励（Rust 应用）：set_flag healthy=true + emit task_complete",
        "healthy",
        r#"avg_health > 70"#,
    ),
];

/// 3 个市长脚本（Stage 5 P5，GM §4.4a：自治市长 Rhai 生成蓝图）。
/// 与 5 事件同款“条件为真时写命令缓冲”模型，但独立成表——
/// 市长只在建筑 L5 节律评估，不与每 tick 的 5 事件同跑（避免
/// 在 P5 路径上激活 famine/drought 等阶段 2 事件）。
/// 元组：(id, 触发条件, Rhai 条件源码)。
/// 顺序即评估顺序（住房 → 库存 → 工坊）；每条只在前序已满足时才
/// 考虑（`housing >= 1` / `storage_rooms >= 1` 写在条件里，
/// 不是靠旗——加载后旗复位也不会卡住序列，见实施报告 §2）。
/// 旗（`mayor_*_ordered`）只防“在建期间重复下单”；真正的幂等
/// 由 Rust 侧 `plan_building` 的“同种建筑已存在则跳过”保证。
/// Scope 变量除 5 事件的 6 个外，另有 `storage_rooms`（已完工储藏室数）
/// 与 `workshop_rooms`（已完工工坊数）。
pub const MAYOR_SOURCES: [(&str, &str, &str); 3] = [
    (
        "mayor_house_01",
        "住房 0 间且未下单时，下单建第一间住房",
        r#"
if housing < 1 && !has_flag("mayor_house_ordered") {
    set_flag("mayor_house_ordered", true);
    emit_event("mayor_build_house");
    true
} else {
    false
}
"#,
    ),
    (
        "mayor_storage_01",
        "住房 ≥1 间、储藏室 0 间且未下单时，下单建第一间库存",
        r#"
if housing >= 1 && storage_rooms < 1 && !has_flag("mayor_storage_ordered") {
    set_flag("mayor_storage_ordered", true);
    emit_event("mayor_build_storage");
    true
} else {
    false
}
"#,
    ),
    (
        "mayor_workshop_01",
        "储藏室 ≥1 间、工坊 0 间且未下单时，下单建第一间工坊",
        r#"
if storage_rooms >= 1 && workshop_rooms < 1 && !has_flag("mayor_workshop_ordered") {
    set_flag("mayor_workshop_ordered", true);
    emit_event("mayor_build_workshop");
    true
} else {
    false
}
"#,
    ),
];

// 编译后的 5 个事件由 `ScriptRuntime` 持有（构造时编译；
// Engine 重建时按 `EVENT_SOURCES` 重编）。
