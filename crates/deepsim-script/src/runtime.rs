//! 脚本运行时（蓝图 §7.3）：沙箱引擎、配额、超时、命令缓冲、tick 边界应用。
//!
//! # 调用顺序（app 主循环每 tick）
//! 1. `set_sim_tick(tick)`；
//! 2. `eval_events(&scope)`（5 个事件，条件脚本档 2,000 ops / 5 ms）；
//! 3. 到节律时 `eval_tasks(&scope)`（任务脚本档 10,000 ops / 10 ms）；
//! 4. **tick 边界**：`drain_commands()` → `apply_commands(&cmds)`
//!    （标志位进 `HostState.flags`，事件进 `event_log`）。
//! 下一 tick 的 `has_flag` 读到的是上一 tick 边界已应用的标志。
//!
//! # 超时与重建
//! 超时只经 `on_progress` 回调查 `Instant`（研究文档 §2.3）；
//! 连续 3 次超时后丢弃重建 Engine（重编 AST，<50 ms 预算）。
//! 重建只丢引擎实例，不丢游戏状态（`HostState` 在 `Arc` 里，
//! 不随 Engine 重建；`pending` 命令缓冲同样保留）。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rhai::{Dynamic, Engine, EvalAltResult, ImmutableString, Position, AST};

use crate::defs::{EventDef, TaskDef, EVENT_SOURCES, MAYOR_SOURCES, TASK_SOURCES};
use crate::host::{HostState, QuotaState, ScriptCommand, TraitSource};
use crate::{
    EVENT_BUDGET_MS, MAX_ARRAY_SIZE, MAX_CALL_LEVELS, MAX_EXPR_DEPTH, MAX_FN_EXPR_DEPTH,
    MAX_MAP_SIZE, MAX_OPERATIONS_CONDITION, MAX_OPERATIONS_TASK, MAX_STRING_SIZE,
    TASK_BUDGET_MS, TIMEOUT_REBUILD_AFTER,
};

/// `on_progress` 超时令牌（回调返回 `Some(令牌)` 即终止脚本）。
const TIMEOUT_TOKEN: &str = "script-timeout";

/// 注入脚本的只读 scope（均为 i64；见 `defs` 模块头的变量表）。
#[derive(Copy, Clone, Debug, Default)]
pub struct ScriptScope {
    pub food_stock: i64,
    pub water_stock: i64,
    pub population: i64,
    pub housing: i64,
    pub avg_health: i64,
    pub day: i64,
    /// Stage 5 P5：已完工储藏室数（市长序列“住房 → 库存 → 工坊”）。
    pub storage_rooms: i64,
    /// Stage 5 P5：已完工工坊数。
    pub workshop_rooms: i64,
}

/// 一个事件的单次评估结果。
#[derive(Clone, Debug)]
pub struct EventOutcome {
    pub id: &'static str,
    pub fired: bool,
    pub duration_us: u128,
    pub error: Option<String>,
}

/// 一个任务的单次评估结果（`evaluated == false` = 前置旗未满足
/// 或已完成，本次未评估）。
#[derive(Clone, Debug)]
pub struct TaskOutcome {
    pub id: &'static str,
    pub evaluated: bool,
    pub completed: bool,
    pub duration_us: u128,
    pub error: Option<String>,
}

/// tick 边界应用命令的结果。
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct AppliedCommands {
    pub flags_set: usize,
    pub events_emitted: usize,
    /// 延后到模拟侧的 Allow 命令数（运行时不应用，只计数；镇侧应用）。
    pub allow_nodes_deferred: usize,
}

/// 运行时累计统计（HUD / profiling 用；不进确定性哈希）。
#[derive(Clone, Debug, Default)]
pub struct RuntimeStats {
    pub events_evaluated: u64,
    pub events_fired: u64,
    pub tasks_evaluated: u64,
    pub tasks_completed: u64,
    pub violations: u32,
    pub timeouts: u32,
    pub op_limit_hits: u32,
    pub quota_hits: u32,
    pub engine_rebuilds: u32,
    pub last_rebuild_us: Option<u128>,
}

fn quota_err(msg: &str) -> Box<EvalAltResult> {
    Box::new(EvalAltResult::ErrorRuntime(
        Dynamic::from(msg.to_string()),
        Position::NONE,
    ))
}

/// 按蓝图 §7.3 造一个沙箱引擎（`Engine::new_raw()` + 仅白名单）。
/// `host` 与 `deadline` 由调用方持有，Engine 重建时复用同一份。
fn build_engine(host: &Arc<Mutex<HostState>>, deadline: &Arc<Mutex<Option<Instant>>>) -> Engine {
    let mut engine = Engine::new_raw();
    engine.set_max_call_levels(MAX_CALL_LEVELS);
    engine.set_max_expr_depths(MAX_EXPR_DEPTH, MAX_FN_EXPR_DEPTH);
    engine.set_max_string_size(MAX_STRING_SIZE);
    engine.set_max_array_size(MAX_ARRAY_SIZE);
    engine.set_max_map_size(MAX_MAP_SIZE);

    // 蓝图 §2.2 要求禁用的符号：`eval` 是语言核心函数，`new_raw` 下
    // 仍可用（不在标准包里），必须显式禁用——否则脚本可用 eval 拼
    // 代码绕开源码审查；`print`/`debug` 同理禁掉（不许脚本往 stdout 写）。
    // 注意：`for x in range` 在本沙箱里也不可用——迭代器函数来自
    // 标准包，`new_raw` 不注册；脚本循环只用 `while`（事件/任务脚本
    // 本来就不用 `for`）。
    engine.disable_symbol("eval");
    engine.disable_symbol("print");
    engine.disable_symbol("debug");

    // 超时：唯一机制是 on_progress 回调内查 Instant（研究文档 §2.3）。
    // 回调每操作触发一次；超预算即返回 Some(令牌) 终止脚本。
    let deadline_cb = Arc::clone(deadline);
    engine.on_progress(move |_ops| {
        let over = deadline_cb
            .lock()
            .map(|d| d.map(|t| Instant::now() > t).unwrap_or(false))
            .unwrap_or(false);
        if over {
            Some(Dynamic::from(TIMEOUT_TOKEN))
        } else {
            None
        }
    });

    // -- 白名单 host 函数（只读，或只写命令缓冲） --
    let h = Arc::clone(host);
    engine.register_fn(
        "get_trait",
        move |entity: i64, index: i64| -> Result<i64, Box<EvalAltResult>> {
            let mut st = h.lock().unwrap();
            st.quotas
                .count_get_trait()
                .map_err(|m| quota_err(&m))?;
            Ok(st.traits.trait_value(entity, index).unwrap_or(0))
        },
    );
    let h = Arc::clone(host);
    engine.register_fn(
        "set_flag",
        move |name: ImmutableString, value: bool| -> Result<(), Box<EvalAltResult>> {
            let mut st = h.lock().unwrap();
            st.quotas.count_set_flag().map_err(|m| quota_err(&m))?;
            // 只写命令缓冲；标志位表在 tick 边界才应用（铁律）。
            st.pending.push(ScriptCommand::SetFlag {
                name: name.to_string(),
                value,
            });
            Ok(())
        },
    );
    let h = Arc::clone(host);
    engine.register_fn(
        "emit_event",
        move |name: ImmutableString| -> Result<(), Box<EvalAltResult>> {
            let mut st = h.lock().unwrap();
            st.quotas.count_emit_event().map_err(|m| quota_err(&m))?;
            // 只写命令缓冲；事件总线在 tick 边界才收到（异步）。
            st.pending.push(ScriptCommand::EmitEvent {
                name: name.to_string(),
            });
            Ok(())
        },
    );
    let h = Arc::clone(host);
    engine.register_fn(
        "allow_node",
        move |x: i64, y: i64, z: i64, allowed: bool| -> Result<(), Box<EvalAltResult>> {
            let mut st = h.lock().unwrap();
            st.quotas.count_allow_node().map_err(|m| quota_err(&m))?;
            // 只写命令缓冲；镇侧在 tick 边界才应用（铁律）。
            st.pending.push(ScriptCommand::AllowNode {
                x,
                y,
                z,
                allowed,
            });
            Ok(())
        },
    );
    let h = Arc::clone(host);
    engine.register_fn(
        "has_flag",
        move |name: ImmutableString| -> Result<bool, Box<EvalAltResult>> {
            let mut st = h.lock().unwrap();
            st.quotas.count_other().map_err(|m| quota_err(&m))?;
            Ok(st.flags.get(name.as_str()).copied().unwrap_or(false))
        },
    );
    let h = Arc::clone(host);
    engine.register_fn("sim_now", move || -> Result<i64, Box<EvalAltResult>> {
        let mut st = h.lock().unwrap();
        st.quotas.count_other().map_err(|m| quota_err(&m))?;
        Ok(st.sim_tick)
    });

    engine
}

fn compile_events(engine: &Engine) -> Result<Vec<EventDef>, String> {
    let mut out = Vec::with_capacity(EVENT_SOURCES.len());
    for (id, trigger, source) in EVENT_SOURCES {
        let ast = engine
            .compile(source)
            .map_err(|e| format!("event {id} compile failed: {e}"))?;
        out.push(EventDef {
            id,
            trigger,
            source,
            ast,
        });
    }
    Ok(out)
}

fn compile_tasks(engine: &Engine) -> Result<Vec<TaskDef>, String> {
    let mut out = Vec::with_capacity(TASK_SOURCES.len());
    for (id, trigger, requires_flag, reward, reward_flag, source) in TASK_SOURCES {
        let ast = engine
            .compile(source)
            .map_err(|e| format!("task {id} compile failed: {e}"))?;
        out.push(TaskDef {
            id,
            trigger,
            requires_flag,
            reward,
            reward_flag,
            source,
            ast,
        });
    }
    Ok(out)
}

fn compile_mayor(engine: &Engine) -> Result<Vec<EventDef>, String> {
    let mut out = Vec::with_capacity(MAYOR_SOURCES.len());
    for (id, trigger, source) in MAYOR_SOURCES {
        let ast = engine
            .compile(source)
            .map_err(|e| format!("mayor {id} compile failed: {e}"))?;
        out.push(EventDef {
            id,
            trigger,
            source,
            ast,
        });
    }
    Ok(out)
}

fn build_scope(scope: &ScriptScope) -> rhai::Scope<'static> {
    let mut s = rhai::Scope::new();
    s.push("food_stock", scope.food_stock);
    s.push("water_stock", scope.water_stock);
    s.push("population", scope.population);
    s.push("housing", scope.housing);
    s.push("avg_health", scope.avg_health);
    s.push("day", scope.day);
    s.push("storage_rooms", scope.storage_rooms);
    s.push("workshop_rooms", scope.workshop_rooms);
    s
}

fn is_timeout_token(token: &Dynamic) -> bool {
    token
        .clone()
        .try_cast::<ImmutableString>()
        .map(|s| s.as_str() == TIMEOUT_TOKEN)
        .unwrap_or(false)
        || token
            .clone()
            .try_cast::<String>()
            .map(|s| s == TIMEOUT_TOKEN)
            .unwrap_or(false)
}

/// Rhai 脚本运行时：一个沙箱引擎 + Host 侧共享状态 + 5 事件 + 3 任务
/// + Stage 5 P5 的 3 个市长脚本（`MAYOR_SOURCES`，独立于 5 事件）。
pub struct ScriptRuntime {
    engine: Engine,
    host: Arc<Mutex<HostState>>,
    deadline: Arc<Mutex<Option<Instant>>>,
    events: Vec<EventDef>,
    tasks: Vec<TaskDef>,
    mayor: Vec<EventDef>,
    task_done: Vec<bool>,
    event_log: Vec<String>,
    consecutive_timeouts: u32,
    stats: RuntimeStats,
}

impl ScriptRuntime {
    /// 新建运行时：造沙箱引擎并编译 5 事件 + 3 任务 + 3 市长脚本。
    /// 任一脚本编译失败即返回 Err（拒绝带病启动）。
    pub fn new(traits: Arc<dyn TraitSource>) -> Result<Self, String> {
        let host = Arc::new(Mutex::new(HostState::new(traits)));
        let deadline = Arc::new(Mutex::new(None));
        let engine = build_engine(&host, &deadline);
        let events = compile_events(&engine)?;
        let tasks = compile_tasks(&engine)?;
        let mayor = compile_mayor(&engine)?;
        let task_done = vec![false; tasks.len()];
        Ok(Self {
            engine,
            host,
            deadline,
            events,
            tasks,
            mayor,
            task_done,
            event_log: Vec::new(),
            consecutive_timeouts: 0,
            stats: RuntimeStats::default(),
        })
    }

    /// 设置当前模拟 tick（`sim_now()` 的返回值；确定性模拟时间）。
    pub fn set_sim_tick(&mut self, tick: i64) {
        self.host.lock().unwrap().sim_tick = tick;
    }

    /// 清空全部标志位（新开一局 / 测试复位用）。
    pub fn reset_flags(&mut self) {
        self.host.lock().unwrap().flags.clear();
    }

    /// 清除任务完成态（新开一局 / 测试复位用；与 `reset_flags` 配对）。
    pub fn reset_tasks(&mut self) {
        for done in self.task_done.iter_mut() {
            *done = false;
        }
    }

    /// 事件 id 列表（`EVENTS` 顺序）。
    pub fn event_ids(&self) -> Vec<&'static str> {
        self.events.iter().map(|e| e.id).collect()
    }

    /// 任务 id 列表（`TASKS` 顺序）。
    pub fn task_ids(&self) -> Vec<&'static str> {
        self.tasks.iter().map(|t| t.id).collect()
    }

    /// 市长脚本 id 列表（`MAYOR_SOURCES` 顺序：住房 → 库存 → 工坊）。
    pub fn mayor_ids(&self) -> Vec<&'static str> {
        self.mayor.iter().map(|e| e.id).collect()
    }

    /// 累计统计。
    pub fn stats(&self) -> &RuntimeStats {
        &self.stats
    }

    /// 已应用的事件日志（按 tick 边界应用顺序）。
    pub fn event_log(&self) -> &[String] {
        &self.event_log
    }

    /// 已应用的标志位快照。
    pub fn flags_snapshot(&self) -> std::collections::HashMap<String, bool> {
        self.host.lock().unwrap().flags.clone()
    }

    /// 评估全部 5 个事件（按 `EVENTS` 顺序）；返回各事件结果。
    pub fn eval_events(&mut self, scope: &ScriptScope) -> Vec<EventOutcome> {
        let mut out = Vec::with_capacity(self.events.len());
        for i in 0..self.events.len() {
            out.push(self.eval_event(i, scope));
        }
        out
    }

    /// 评估单个事件（`eval_events` 的单步；计时测试用）。
    pub fn eval_event(&mut self, index: usize, scope: &ScriptScope) -> EventOutcome {
        let (id, ast) = {
            let e = &self.events[index];
            (e.id, e.ast.clone())
        };
        let t0 = Instant::now();
        let r = self.eval_one(
            &ast,
            scope,
            MAX_OPERATIONS_CONDITION,
            Duration::from_millis(EVENT_BUDGET_MS),
        );
        let duration_us = t0.elapsed().as_micros();
        self.stats.events_evaluated += 1;
        match r {
            Ok(fired) => {
                if fired {
                    self.stats.events_fired += 1;
                }
                EventOutcome {
                    id,
                    fired,
                    duration_us,
                    error: None,
                }
            }
            Err(e) => EventOutcome {
                id,
                fired: false,
                duration_us,
                error: Some(e),
            },
        }
    }

    /// 评估全部 3 个市长脚本（按 `MAYOR_SOURCES` 顺序：住房 → 库存 → 工坊）。
    /// 与 `eval_events` 同款调用口径：触发时脚本已把 `set_flag` /
    /// `emit_event` 写进命令缓冲；调用方须在 tick 边界 `drain_commands`
    /// 后 `apply_commands`，再读 `EmitEvent` 名去执行市长下单。
    /// 生产只在建筑 L5 节律调用（每 100 tick 一次），不在每 tick 的
    /// 5 事件路径里。
    pub fn eval_mayor(&mut self, scope: &ScriptScope) -> Vec<EventOutcome> {
        let mut out = Vec::with_capacity(self.mayor.len());
        for i in 0..self.mayor.len() {
            let (id, ast) = {
                let e = &self.mayor[i];
                (e.id, e.ast.clone())
            };
            let t0 = Instant::now();
            let r = self.eval_one(
                &ast,
                scope,
                MAX_OPERATIONS_CONDITION,
                Duration::from_millis(EVENT_BUDGET_MS),
            );
            let duration_us = t0.elapsed().as_micros();
            self.stats.events_evaluated += 1;
            match r {
                Ok(fired) => {
                    if fired {
                        self.stats.events_fired += 1;
                    }
                    out.push(EventOutcome {
                        id,
                        fired,
                        duration_us,
                        error: None,
                    });
                }
                Err(e) => out.push(EventOutcome {
                    id,
                    fired: false,
                    duration_us,
                    error: Some(e),
                }),
            }
        }
        out
    }

    /// 评估全部 3 个任务（前置旗未满足或已完成的跳过）；返回各任务结果。
    pub fn eval_tasks(&mut self, scope: &ScriptScope) -> Vec<TaskOutcome> {
        let mut out = Vec::with_capacity(self.tasks.len());
        for i in 0..self.tasks.len() {
            out.push(self.eval_task(i, scope));
        }
        out
    }

    /// 评估单个任务（`eval_tasks` 的单步；计时测试用）。
    pub fn eval_task(&mut self, index: usize, scope: &ScriptScope) -> TaskOutcome {
        let (id, requires_flag, reward_flag, ast) = {
            let t = &self.tasks[index];
            (t.id, t.requires_flag, t.reward_flag, t.ast.clone())
        };
        if self.task_done[index] {
            return TaskOutcome {
                id,
                evaluated: false,
                completed: false,
                duration_us: 0,
                error: None,
            };
        }
        if let Some(flag) = requires_flag {
            let has = self
                .host
                .lock()
                .unwrap()
                .flags
                .get(flag)
                .copied()
                .unwrap_or(false);
            if !has {
                return TaskOutcome {
                    id,
                    evaluated: false,
                    completed: false,
                    duration_us: 0,
                    error: None,
                };
            }
        }
        let t0 = Instant::now();
        let r = self.eval_one(
            &ast,
            scope,
            MAX_OPERATIONS_TASK,
            Duration::from_millis(TASK_BUDGET_MS),
        );
        let duration_us = t0.elapsed().as_micros();
        self.stats.tasks_evaluated += 1;
        match r {
            Ok(completed) => {
                if completed {
                    self.task_done[index] = true;
                    self.stats.tasks_completed += 1;
                    // 奖励由 Rust 侧应用（脚本不直接发奖励）：写命令缓冲，
                    // 在 tick 边界与脚本命令一起应用。
                    self.host.lock().unwrap().pending.push(ScriptCommand::SetFlag {
                        name: reward_flag.to_string(),
                        value: true,
                    });
                    self.host.lock().unwrap().pending.push(ScriptCommand::EmitEvent {
                        name: "task_complete".to_string(),
                    });
                }
                TaskOutcome {
                    id,
                    evaluated: true,
                    completed,
                    duration_us,
                    error: None,
                }
            }
            Err(e) => TaskOutcome {
                id,
                evaluated: true,
                completed: false,
                duration_us,
                error: Some(e),
            },
        }
    }

    /// 取出全部待应用命令（tick 边界由调用方调 `apply_commands` 应用）。
    pub fn drain_commands(&mut self) -> Vec<ScriptCommand> {
        std::mem::take(&mut self.host.lock().unwrap().pending)
    }

    /// 在 tick 边界应用命令：`SetFlag` 进标志位表，`EmitEvent` 进事件日志，
    /// `AllowNode` 不由运行时应用（运行时没有镇）——只计数，由模拟侧
    /// 在 tick 边界取走并应用到镇上。
    pub fn apply_commands(&mut self, cmds: &[ScriptCommand]) -> AppliedCommands {
        let mut applied = AppliedCommands::default();
        let mut host = self.host.lock().unwrap();
        for cmd in cmds {
            match cmd {
                ScriptCommand::SetFlag { name, value } => {
                    host.flags.insert(name.clone(), *value);
                    applied.flags_set += 1;
                }
                ScriptCommand::EmitEvent { name } => {
                    self.event_log.push(name.clone());
                    applied.events_emitted += 1;
                }
                ScriptCommand::AllowNode { .. } => {
                    applied.allow_nodes_deferred += 1;
                }
            }
        }
        applied
    }

    /// 底层探针：编译并执行任意源码（测试用；生产只跑 `EVENTS` / `TASKS`）。
    /// `max_operations == 0` 表示不限操作数（只留超时一把尺子）。
    pub fn eval_raw(
        &mut self,
        source: &str,
        max_operations: u64,
        deadline_ms: u64,
    ) -> Result<bool, String> {
        self.eval_raw_with_scope(source, &ScriptScope::default(), max_operations, deadline_ms)
    }

    /// 同 `eval_raw`，但用给定的 scope（任务计时测试用）。
    pub fn eval_raw_with_scope(
        &mut self,
        source: &str,
        scope: &ScriptScope,
        max_operations: u64,
        deadline_ms: u64,
    ) -> Result<bool, String> {
        let ast = self
            .engine
            .compile(source)
            .map_err(|e| format!("compile failed: {e}"))?;
        self.eval_one(
            &ast,
            scope,
            max_operations,
            Duration::from_millis(deadline_ms),
        )
    }

    /// 单次脚本执行：设配额、设超时、跑 AST；出错时丢弃本次调用的命令。
    fn eval_one(
        &mut self,
        ast: &AST,
        scope: &ScriptScope,
        max_operations: u64,
        budget: Duration,
    ) -> Result<bool, String> {
        let pending_before = self.host.lock().unwrap().pending.len();
        self.host.lock().unwrap().quotas = QuotaState::default();
        *self.deadline.lock().unwrap() = Some(Instant::now() + budget);
        self.engine.set_max_operations(max_operations);
        let mut rhai_scope = build_scope(scope);
        let result = self
            .engine
            .eval_ast_with_scope::<bool>(&mut rhai_scope, ast);
        *self.deadline.lock().unwrap() = None;
        match result {
            Ok(v) => {
                self.consecutive_timeouts = 0;
                Ok(v)
            }
            Err(e) => {
                // 本次调用丢弃：截断本次 eval 写入的命令（配额/超时/其他错误同理）。
                self.host.lock().unwrap().pending.truncate(pending_before);
                // 注意：`ErrorTerminated` 的 Display 只有 "Script terminated"，
                // 不含令牌；超时须在这里显式拼出令牌，否则调用方无法区分
                // 超时与脚本主动 `throw`。
                let is_timeout = matches!(&*e, EvalAltResult::ErrorTerminated(t, _) if is_timeout_token(t));
                self.record_error(&e);
                if is_timeout {
                    Err(format!(
                        "{TIMEOUT_TOKEN}: script exceeded its wall-clock budget"
                    ))
                } else {
                    Err(format!("{e}"))
                }
            }
        }
    }

    fn record_error(&mut self, e: &EvalAltResult) {
        self.stats.violations += 1;
        match e {
            EvalAltResult::ErrorTerminated(token, _) if is_timeout_token(token) => {
                self.stats.timeouts += 1;
                self.consecutive_timeouts += 1;
                if self.consecutive_timeouts >= TIMEOUT_REBUILD_AFTER {
                    self.rebuild_engine();
                }
            }
            EvalAltResult::ErrorTooManyOperations(_) => {
                self.stats.op_limit_hits += 1;
                self.consecutive_timeouts = 0;
            }
            EvalAltResult::ErrorRuntime(msg, _) if msg.to_string().contains("quota exceeded") => {
                self.stats.quota_hits += 1;
                self.consecutive_timeouts = 0;
            }
            _ => {
                self.consecutive_timeouts = 0;
            }
        }
    }

    /// 丢弃重建 Engine（连续 3 次超时后）：重注册白名单函数、重编 AST。
    /// 游戏状态（标志位、命令缓冲、事件日志）在 Host 侧，不受影响。
    fn rebuild_engine(&mut self) {
        let t0 = Instant::now();
        let engine = build_engine(&self.host, &self.deadline);
        if let Ok(events) = compile_events(&engine) {
            self.events = events;
        }
        if let Ok(tasks) = compile_tasks(&engine) {
            self.tasks = tasks;
        }
        if let Ok(mayor) = compile_mayor(&engine) {
            self.mayor = mayor;
        }
        self.engine = engine;
        self.consecutive_timeouts = 0;
        self.stats.engine_rebuilds += 1;
        self.stats.last_rebuild_us = Some(t0.elapsed().as_micros());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ENGINE_REBUILD_BUDGET_MS;
    use crate::host::VecTraitTable;

    fn test_runtime() -> ScriptRuntime {
        let traits = Arc::new(VecTraitTable::new(vec![0x0807_0605_0403_0201; 10]));
        ScriptRuntime::new(traits).expect("scripts must compile")
    }

    /// demo / 测试共用的 scope：famine 与 drought 同时满足，
    /// 其余三个事件不满足（双事件用例的输入）。
    fn dual_scope() -> ScriptScope {
        ScriptScope {
            food_stock: 15_000, // < 2×10,000 → famine
            water_stock: 8_000, // < 10,000 → drought
            population: 10_000,
            housing: 12_000, // > population → 无迁徙潮
            avg_health: 85,  // > 40 → 无瘟疫；> 70 → treat_sick 可完成
            day: 1,          // 非 30 倍数 → 无丰收节
            storage_rooms: 0,
            workshop_rooms: 0,
        }
    }

    fn p95(mut us: Vec<u128>) -> u128 {
        us.sort_unstable();
        us[(us.len() as f64 * 0.95) as usize]
    }

    #[test]
    fn five_events_and_three_tasks_are_registered() {
        let rt = test_runtime();
        assert_eq!(
            rt.event_ids(),
            vec![
                "famine_01",
                "drought_01",
                "festival_01",
                "migration_wave_01",
                "plague_01"
            ]
        );
        assert_eq!(
            rt.task_ids(),
            vec!["build_well", "stockpile_food", "treat_sick"]
        );
    }

    #[test]
    fn famine_fires_once_then_flag_blocks_refire() {
        let mut rt = test_runtime();
        let scope = dual_scope();
        // 第 1 tick：famine 触发，命令进缓冲（未应用前 has_flag 仍为 false）。
        let outcomes = rt.eval_events(&scope);
        assert!(outcomes[0].fired, "famine_01 must fire: {:?}", outcomes[0]);
        assert!(outcomes[0].error.is_none());
        let cmds = rt.drain_commands();
        // famine 的两条命令在缓冲最前面（drought 的三条在后，见双事件测试）。
        assert_eq!(
            &cmds[..2],
            &[
                ScriptCommand::SetFlag {
                    name: "famine".to_string(),
                    value: true
                },
                ScriptCommand::EmitEvent {
                    name: "market_price_spike".to_string()
                },
            ]
        );
        // tick 边界应用后，famine 旗立起；下一 tick 不再触发。
        let applied = rt.apply_commands(&cmds);
        assert!(applied.flags_set >= 1 && applied.events_emitted >= 1);
        assert_eq!(rt.flags_snapshot().get("famine"), Some(&true));
        let outcomes2 = rt.eval_events(&scope);
        assert!(!outcomes2[0].fired, "famine must not refire once flagged");
    }

    #[test]
    fn dual_events_fire_in_same_tick_and_apply_in_order_at_boundary() {
        // 任务要求的同 tick 双事件：同一 tick 内 famine_01 与 drought_01
        // 同时触发，命令依次进缓冲，在 tick 边界按顺序应用。
        let mut rt = test_runtime();
        let scope = dual_scope();
        let outcomes = rt.eval_events(&scope);
        let fired: Vec<&str> = outcomes
            .iter()
            .filter(|o| o.fired)
            .map(|o| o.id)
            .collect();
        assert_eq!(fired, vec!["famine_01", "drought_01"]);
        assert!(outcomes.iter().all(|o| o.error.is_none()));
        // 命令缓冲顺序 = 评估顺序（famine 的两条在前，drought 的三条在后）。
        let cmds = rt.drain_commands();
        assert_eq!(
            cmds,
            vec![
                ScriptCommand::SetFlag {
                    name: "famine".to_string(),
                    value: true
                },
                ScriptCommand::EmitEvent {
                    name: "market_price_spike".to_string()
                },
                ScriptCommand::SetFlag {
                    name: "drought".to_string(),
                    value: true
                },
                ScriptCommand::SetFlag {
                    name: "water_shortage".to_string(),
                    value: true
                },
                ScriptCommand::EmitEvent {
                    name: "water_rationing".to_string()
                },
            ]
        );
        // tick 边界应用：三旗立起，两事件进日志（顺序与缓冲一致）。
        let applied = rt.apply_commands(&cmds);
        assert_eq!(
            applied,
            AppliedCommands {
                flags_set: 3,
                events_emitted: 2,
                allow_nodes_deferred: 0,
            }
        );
        let flags = rt.flags_snapshot();
        assert_eq!(flags.get("famine"), Some(&true));
        assert_eq!(flags.get("drought"), Some(&true));
        assert_eq!(flags.get("water_shortage"), Some(&true));
        assert_eq!(
            rt.event_log(),
            &["market_price_spike".to_string(), "water_rationing".to_string()]
        );
    }

    #[test]
    fn quota_exceeded_rejects_and_discards_the_call() {
        let mut rt = test_runtime();
        // 注意：本沙箱 `for x in range` 不可用（迭代器在标准包里，
        // new_raw 不注册），配额探针一律用 `while` 循环。
        // set_flag 33 次 > 32：拒绝，本次调用写进缓冲的 32 条全部丢弃。
        let err = rt
            .eval_raw(
                r#"let i = 0; while i < 40 { set_flag("x", true); i += 1; } true"#,
                MAX_OPERATIONS_TASK,
                100,
            )
            .unwrap_err();
        assert!(err.contains("quota exceeded"), "got: {err}");
        assert!(rt.drain_commands().is_empty(), "rejected call must be discarded");
        assert_eq!(rt.stats().quota_hits, 1);
        // emit_event 17 次 > 16：同样拒绝并丢弃。
        let err = rt
            .eval_raw(
                r#"let i = 0; while i < 20 { emit_event("e"); i += 1; } true"#,
                MAX_OPERATIONS_TASK,
                100,
            )
            .unwrap_err();
        assert!(err.contains("quota exceeded"), "got: {err}");
        assert!(rt.drain_commands().is_empty());
        // get_trait 1,001 次 > 1,000：拒绝。探针用 100,000 ops，
        // 让配额（而非操作数上限）成为唯一约束。
        let err = rt
            .eval_raw(
                r#"let i = 0; while i < 1001 { get_trait(0, 0); i += 1; } true"#,
                100_000,
                100,
            )
            .unwrap_err();
        assert!(err.contains("quota exceeded"), "got: {err}");
        // Host 调用总数 2,001 次 > 2,000：拒绝（同上，100,000 ops）。
        let err = rt
            .eval_raw(
                r#"let i = 0; while i < 2001 { has_flag("x"); i += 1; } true"#,
                100_000,
                100,
            )
            .unwrap_err();
        assert!(err.contains("quota exceeded"), "got: {err}");
    }

    #[test]
    fn allow_node_writes_buffer_and_defers_to_sim() {
        // Stage 5 P1 的 Allow 接口：脚本调 allow_node 只写命令缓冲，
        // 运行时不应用（只计数），由模拟侧在 tick 边界应用到镇上。
        let mut rt = test_runtime();
        let ok = rt
            .eval_raw(
                r#"allow_node(3, 20, 0, false); allow_node(99, 0, 0, true); set_flag("mayor_ran", true); true"#,
                MAX_OPERATIONS_CONDITION,
                100,
            )
            .unwrap();
        assert!(ok);
        let cmds = rt.drain_commands();
        assert_eq!(
            cmds,
            vec![
                ScriptCommand::AllowNode {
                    x: 3,
                    y: 20,
                    z: 0,
                    allowed: false
                },
                ScriptCommand::AllowNode {
                    x: 99,
                    y: 0,
                    z: 0,
                    allowed: true
                },
                ScriptCommand::SetFlag {
                    name: "mayor_ran".to_string(),
                    value: true
                },
            ]
        );
        // tick 边界应用：旗立起，Allow 命令只计数、不进运行时状态。
        let applied = rt.apply_commands(&cmds);
        assert_eq!(applied.flags_set, 1);
        assert_eq!(applied.events_emitted, 0);
        assert_eq!(applied.allow_nodes_deferred, 2);
        assert_eq!(rt.flags_snapshot().get("mayor_ran"), Some(&true));
        assert!(rt.event_log().is_empty());
    }

    #[test]
    fn allow_node_quota_rejects_and_discards_the_call() {
        let mut rt = test_runtime();
        // allow_node 65 次 > 64：拒绝，本次调用写进缓冲的 64 条全部丢弃。
        let err = rt
            .eval_raw(
                r#"let i = 0; while i < 65 { allow_node(i, 20, 0, true); i += 1; } true"#,
                MAX_OPERATIONS_TASK,
                100,
            )
            .unwrap_err();
        assert!(err.contains("quota exceeded"), "got: {err}");
        assert!(rt.drain_commands().is_empty(), "rejected call must be discarded");
    }

    #[test]
    fn op_limit_kills_infinite_loop_before_timeout() {
        let mut rt = test_runtime();
        // 死循环先撞操作数上限（条件档 2,000），不是超时。
        let err = rt
            .eval_raw("while true {} true", MAX_OPERATIONS_CONDITION, 100)
            .unwrap_err();
        assert!(err.contains("Too many operations"), "got: {err}");
        assert_eq!(rt.stats().op_limit_hits, 1);
        assert_eq!(rt.stats().timeouts, 0);
        assert!(rt.drain_commands().is_empty());
    }

    #[test]
    fn timeout_discards_call_and_rebuilds_engine_after_three() {
        let mut rt = test_runtime();
        // 不限操作数、2 ms 截止、百万次循环：超时是唯一能停下它的机制。
        // set_flag 先写缓冲，超时后本次调用的命令必须被丢弃。
        let src = r#"set_flag("t", true); let i = 0; while i < 1000000 { let q = i * 2; i += 1; } true"#;
        for _ in 0..3 {
            let err = rt.eval_raw(src, 0, 2).unwrap_err();
            assert!(err.contains("script-timeout"), "got: {err}");
            assert!(
                rt.drain_commands().is_empty(),
                "timed-out call must be discarded"
            );
        }
        // 连续 3 次超时 → Engine 重建 1 次（<50 ms 预算），运行时仍可用。
        assert_eq!(rt.stats().timeouts, 3);
        assert_eq!(rt.stats().engine_rebuilds, 1);
        let rebuild_us = rt.stats().last_rebuild_us.expect("rebuild timed");
        assert!(
            rebuild_us < ENGINE_REBUILD_BUDGET_MS * 1_000,
            "rebuild took {rebuild_us} us, budget is 50 ms"
        );
        assert_eq!(rt.flags_snapshot().get("t"), None);
        // 重建后正常脚本仍能跑（famine 触发）。
        let outcomes = rt.eval_events(&dual_scope());
        assert!(outcomes[0].fired);
    }

    #[test]
    fn task_completes_and_reward_is_applied_by_rust() {
        let mut rt = test_runtime();
        let scope = dual_scope();
        // build_well 前置旗 water_shortage 未立 → 不评估。
        // （用 eval_task 单步断言，不用 eval_tasks 全量——全量会在
        // 本测试后半段前就把 treat_sick 完成掉。）
        let o0 = rt.eval_task(0, &scope);
        assert!(!o0.evaluated);
        // 触发 drought 立起 water_shortage 旗（tick 边界应用），
        // 但水存量 8,000 < 2×10,000 → 评估了，未完成。
        let events = rt.eval_events(&scope);
        assert!(events[1].fired);
        let cmds = rt.drain_commands();
        rt.apply_commands(&cmds);
        let o0 = rt.eval_task(0, &scope);
        assert!(o0.evaluated && !o0.completed);
        // treat_sick：avg_health 85 > 70 → 完成；奖励由 Rust 应用。
        let o2 = rt.eval_task(2, &scope);
        assert!(o2.evaluated && o2.completed);
        let cmds = rt.drain_commands();
        assert_eq!(
            cmds,
            vec![
                ScriptCommand::SetFlag {
                    name: "healthy".to_string(),
                    value: true
                },
                ScriptCommand::EmitEvent {
                    name: "task_complete".to_string()
                },
            ]
        );
        rt.apply_commands(&cmds);
        assert_eq!(rt.flags_snapshot().get("healthy"), Some(&true));
        assert!(rt.event_log().contains(&"task_complete".to_string()));
        // 已完成的任务不再重复评估。
        let o2 = rt.eval_task(2, &scope);
        assert!(!o2.evaluated);
    }

    #[test]
    fn sandbox_has_no_eval_no_time_no_io() {
        let mut rt = test_runtime();
        // eval / print / debug 被显式禁用（disable_symbol），
        // timestamp / 文件函数在 new_raw 白名单之外，必须拒绝。
        for src in [
            r#"eval("1"); true"#,
            r#"print("x"); true"#,
            r#"debug("x"); true"#,
            r#"timestamp(); true"#,
            r#"let f = open("x"); true"#,
        ] {
            let err = rt.eval_raw(src, MAX_OPERATIONS_TASK, 100).unwrap_err();
            assert!(
                err.contains("Unknown")
                    || err.contains("not found")
                    || err.contains("Cannot find")
                    || err.contains("disabled"),
                "sandbox must reject {src:?}, got: {err}"
            );
        }
    }

    #[test]
    fn event_and_task_p95_within_budget() {
        // 计时测试（200 次/脚本，p95 断言）：事件 ≤5 ms，任务 ≤10 ms。
        // 本机为小 VM，数字只作本机口径；余量见 MODULE2.md。
        let mut rt = test_runtime();
        let firing = [
            ScriptScope {
                food_stock: 15_000,
                water_stock: 100_000,
                population: 10_000,
                housing: 12_000,
                avg_health: 85,
                day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // famine
            ScriptScope {
                food_stock: 100_000,
                water_stock: 8_000,
                population: 10_000,
                housing: 12_000,
                avg_health: 85,
                day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // drought
            ScriptScope {
                food_stock: 50_000,
                water_stock: 100_000,
                population: 10_000,
                housing: 12_000,
                avg_health: 85,
                day: 30,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // festival
            ScriptScope {
                food_stock: 100_000,
                water_stock: 100_000,
                population: 9_000,
                housing: 8_000,
                avg_health: 85,
                day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // migration_wave
            ScriptScope {
                food_stock: 100_000,
                water_stock: 100_000,
                population: 10_000,
                housing: 12_000,
                avg_health: 30,
                day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // plague
        ];
        for (i, scope) in firing.iter().enumerate() {
            let mut us = Vec::with_capacity(200);
            for _ in 0..200 {
                rt.reset_flags();
                let o = rt.eval_event(i, scope);
                assert!(o.fired, "event {} must fire in timing scope", rt.event_ids()[i]);
                assert!(o.error.is_none());
                us.push(o.duration_us);
                let _ = rt.drain_commands();
            }
            let p = p95(us);
            assert!(
                p <= EVENT_BUDGET_MS as u128 * 1_000,
                "event {} p95 {p} us exceeds 5 ms",
                rt.event_ids()[i]
            );
        }
        // 任务：build_well 须先立 water_shortage 旗；其余直接可完成。
        let task_scopes = [
            ScriptScope {
                food_stock: 100_000,
                water_stock: 25_000,
                population: 10_000,
                housing: 12_000,
                avg_health: 85,
                day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // build_well：水 25,000 > 2×10,000
            ScriptScope {
                food_stock: 40_000,
                water_stock: 100_000,
                population: 10_000,
                housing: 12_000,
                avg_health: 85,
                day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // stockpile_food：40,000 > 3×10,000
            ScriptScope {
                food_stock: 100_000,
                water_stock: 100_000,
                population: 10_000,
                housing: 12_000,
                avg_health: 85,
                day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
            }, // treat_sick：85 > 70
        ];
        // 任务计时：走真实的 eval_task 路径（预编译 AST，不含编译时间）；
        // 每轮复位完成态与标志位，build_well 每轮重立前置旗。
        for (i, scope) in task_scopes.iter().enumerate() {
            let mut us = Vec::with_capacity(200);
            for _ in 0..200 {
                rt.reset_flags();
                rt.reset_tasks();
                if i == 0 {
                    rt.apply_commands(&[ScriptCommand::SetFlag {
                        name: "water_shortage".to_string(),
                        value: true,
                    }]);
                }
                let o = rt.eval_task(i, scope);
                assert!(o.evaluated, "task {} must be evaluated", rt.task_ids()[i]);
                assert!(o.completed, "task {} must complete in its timing scope", rt.task_ids()[i]);
                assert!(o.error.is_none());
                us.push(o.duration_us);
                let _ = rt.drain_commands();
            }
            let p = p95(us);
            assert!(
                p <= TASK_BUDGET_MS as u128 * 1_000,
                "task {} p95 {p} us exceeds 10 ms",
                rt.task_ids()[i]
            );
        }
    }
}
