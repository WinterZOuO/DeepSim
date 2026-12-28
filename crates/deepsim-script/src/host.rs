//! Host 侧状态与命令缓冲（蓝图 §7.3 / D-7）。
//!
//! **这是 Rhai 与 ECS 之间的唯一边界。** 脚本通过白名单 host 函数
//! 接触到的全部可写状态都在这里：
//! - `pending`：命令缓冲（`ScriptCommand` 的队列），只在 tick 边界
//!   由 `ScriptRuntime::apply_commands` 应用；
//! - `flags`：已应用的标志位表（`has_flag` 的读源，`set_flag` 的
//!   目标——但 `set_flag` 只写 `pending`，不直接写 `flags`）；
//! - `quotas`：本次脚本调用的 Host 函数计数（超配额即拒绝）。
//!
//! 宿主函数约束（研究文档 §2.2，防 `on_progress` 杀不死的死循环）：
//! 全部 host 函数非阻塞、无 IO、无 sleep、内部循环有界
//! （`VecTraitTable` 是 O(1) 索引，无循环）；
//! `get_trait` 未知实体/下标读 0，不 panic、不分配。

use std::collections::HashMap;
use std::sync::Arc;

use crate::{
    QUOTA_ALLOW_NODE, QUOTA_EMIT_EVENT, QUOTA_GET_TRAIT, QUOTA_SET_FLAG,
    QUOTA_TOTAL_HOST_CALLS,
};

/// 脚本写命令缓冲的唯一命令类型（tick 边界由 Rust 应用）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptCommand {
    /// 置标志位（全局标志表，`name` 为脚本内字符串，如 `"famine"`）。
    SetFlag { name: String, value: bool },
    /// 发事件到事件总线（异步，下一 tick 处理；只记名，不立即执行）。
    EmitEvent { name: String },
    /// Allow 打标（Stage 5 P1）：把某 tile 的资源节点设为允许/禁止采集。
    /// 只写缓冲，不直接改镇——模拟侧在 tick 边界取走并经
    /// `TownState::apply_allow_commands` 应用；越界坐标由镇侧静默丢弃。
    /// 市长脚本本身是 P5 的事，本命令只是它调的接口。
    AllowNode {
        x: i64,
        y: i64,
        z: i64,
        allowed: bool,
    },
}

/// 单次脚本调用的 Host 函数计数（每次 eval 前清零）。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct QuotaState {
    pub get_trait: u32,
    pub set_flag: u32,
    pub emit_event: u32,
    pub allow_node: u32,
    /// 全部 Host 调用（含 `has_flag` / `sim_now`）。
    pub total: u32,
}

impl QuotaState {
    /// 检查并记一次 `get_trait`；超配额返回错误文本。
    pub fn count_get_trait(&mut self) -> Result<(), String> {
        self.total += 1;
        self.get_trait += 1;
        if self.get_trait > QUOTA_GET_TRAIT {
            return Err(format!("quota exceeded: get_trait > {QUOTA_GET_TRAIT}"));
        }
        self.check_total()
    }

    /// 检查并记一次 `set_flag`；超配额返回错误文本。
    pub fn count_set_flag(&mut self) -> Result<(), String> {
        self.total += 1;
        self.set_flag += 1;
        if self.set_flag > QUOTA_SET_FLAG {
            return Err(format!("quota exceeded: set_flag > {QUOTA_SET_FLAG}"));
        }
        self.check_total()
    }

    /// 检查并记一次 `emit_event`；超配额返回错误文本。
    pub fn count_emit_event(&mut self) -> Result<(), String> {
        self.total += 1;
        self.emit_event += 1;
        if self.emit_event > QUOTA_EMIT_EVENT {
            return Err(format!("quota exceeded: emit_event > {QUOTA_EMIT_EVENT}"));
        }
        self.check_total()
    }

    /// 检查并记一次 `allow_node`；超配额返回错误文本。
    pub fn count_allow_node(&mut self) -> Result<(), String> {
        self.total += 1;
        self.allow_node += 1;
        if self.allow_node > QUOTA_ALLOW_NODE {
            return Err(format!("quota exceeded: allow_node > {QUOTA_ALLOW_NODE}"));
        }
        self.check_total()
    }

    /// 记一次无独立配额的 Host 调用（`has_flag` / `sim_now`）。
    pub fn count_other(&mut self) -> Result<(), String> {
        self.total += 1;
        self.check_total()
    }

    fn check_total(&self) -> Result<(), String> {
        if self.total > QUOTA_TOTAL_HOST_CALLS {
            return Err(format!(
                "quota exceeded: total host calls > {QUOTA_TOTAL_HOST_CALLS}"
            ));
        }
        Ok(())
    }
}

/// `get_trait` 的读源：Host 提供的只读特质表。
/// 实现方保证：无 IO、无阻塞、O(1) 或有界。
pub trait TraitSource: Send + Sync {
    /// 读实体 `entity_id` 的第 `index` 个特质；未知实体/下标返回 `None`
    /// （调用方按 0 处理，不 panic）。
    fn trait_value(&self, entity_id: i64, index: i64) -> Option<i64>;
}

/// `Vec<u64>` 背的特质表：`index` 0..8 取 `TraitPack` 的第 `index` 个字节
/// （小端）。`TraitPack` 是 `u64`（`deepsim-sim` 的组件），字节语义由
/// Host 定义，脚本只按下标读。
pub struct VecTraitTable {
    packs: Vec<u64>,
}

impl VecTraitTable {
    pub fn new(packs: Vec<u64>) -> Self {
        Self { packs }
    }
}

impl TraitSource for VecTraitTable {
    fn trait_value(&self, entity_id: i64, index: i64) -> Option<i64> {
        if entity_id < 0 || index < 0 || index > 7 {
            return None;
        }
        let pack = *self.packs.get(entity_id as usize)?;
        Some(((pack >> (index * 8)) & 0xFF) as i64)
    }
}

/// Host 侧共享状态（`Arc<Mutex<…>>`，host 函数闭包捕获它）。
/// 注意：`pending` 与 `flags` 是**游戏状态**，Engine 重建时保留；
/// 只有 Engine 实例本身被丢弃重建。
pub struct HostState {
    /// 已应用的标志位表（`has_flag` 的读源）。
    pub flags: HashMap<String, bool>,
    /// 待应用的命令缓冲（`set_flag` / `emit_event` 只写这里）。
    pub pending: Vec<ScriptCommand>,
    /// 本次脚本调用的配额计数。
    pub quotas: QuotaState,
    /// 只读特质表（`get_trait` 的读源）。
    pub traits: Arc<dyn TraitSource>,
    /// 当前模拟 tick（`sim_now()` 的返回值；确定性模拟时间，
    /// 不是 wall-clock）。
    pub sim_tick: i64,
}

impl HostState {
    pub fn new(traits: Arc<dyn TraitSource>) -> Self {
        Self {
            flags: HashMap::new(),
            pending: Vec::new(),
            quotas: QuotaState::default(),
            traits,
            sim_tick: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotas_reject_each_function_over_its_limit() {
        let mut q = QuotaState::default();
        for _ in 0..QUOTA_GET_TRAIT {
            assert!(q.count_get_trait().is_ok());
        }
        assert!(q.count_get_trait().is_err());
        let mut q = QuotaState::default();
        for _ in 0..QUOTA_SET_FLAG {
            assert!(q.count_set_flag().is_ok());
        }
        assert!(q.count_set_flag().is_err());
        let mut q = QuotaState::default();
        for _ in 0..QUOTA_EMIT_EVENT {
            assert!(q.count_emit_event().is_ok());
        }
        assert!(q.count_emit_event().is_err());
        let mut q = QuotaState::default();
        for _ in 0..QUOTA_ALLOW_NODE {
            assert!(q.count_allow_node().is_ok());
        }
        assert!(q.count_allow_node().is_err());
    }

    #[test]
    fn total_host_call_quota_catches_mixed_calls() {
        let mut q = QuotaState::default();
        // 1,000 get_trait + 32 set_flag + 16 emit_event = 1,048；
        // 再补 952 次 has_flag/sim_now → 2,000 整；第 2,001 次拒绝。
        for _ in 0..QUOTA_GET_TRAIT {
            q.count_get_trait().unwrap();
        }
        for _ in 0..QUOTA_SET_FLAG {
            q.count_set_flag().unwrap();
        }
        for _ in 0..QUOTA_EMIT_EVENT {
            q.count_emit_event().unwrap();
        }
        for _ in 0..952 {
            q.count_other().unwrap();
        }
        assert_eq!(q.total, QUOTA_TOTAL_HOST_CALLS);
        assert!(q.count_other().is_err());
    }

    #[test]
    fn trait_table_reads_pack_bytes_and_zero_on_unknown() {
        let table = VecTraitTable::new(vec![0x0807_0605_0403_0201]);
        assert_eq!(table.trait_value(0, 0), Some(0x01));
        assert_eq!(table.trait_value(0, 7), Some(0x08));
        assert_eq!(table.trait_value(0, 8), None);
        assert_eq!(table.trait_value(1, 0), None);
        assert_eq!(table.trait_value(-1, 0), None);
    }
}
