//! 训练 checkpoint（磁盘分件套）与恢复。
//!
//! 依据：蓝图 §4.4 存档分件套 + §4.7 正确性回归（H-8，2026-12-20
//! 用户裁决 (a) 纳入阶段 5 验收：训 30 步→checkpoint→恢复→再训 30 步，
//! 与不间断 60 步权重差 <1e-6；max-Q 漂移监控见 `dream::MaxQMonitor`）。
//!
//! # 文件集（checkpoint 目录内）
//!
//! - `weights.bpk`：可训模型（H1 适配器 / H2 全脑），Burn burnpack
//!  （`Module::save_file`）；`target.bpk`：目标网络（θ⁻，TD 目标用）。
//! - `optim.bpk`：AdamW 状态（`ModuleOptimizer::save`，m/v/step_t）。
//! - `meta.json`：标量状态（步数、loss EMA、LR 缩放、版本、权重校验和、
//!   回放条数）+ 格式版本 + 英雄 id/档位/构造根种子。
//! - `replay.bin`：回放 buffer（bincode-next：全部 transition +
//!   PER 优先级 + 当前最大优先级）。
//!
//! # 与蓝图 §4.4 分件套的三处偏差（须明说，非静默改动）
//!
//! 1. 蓝图写 `weights.safetensors`（`SafetensorsStore`），但 Burn
//!    0.22.1 的 `burn-core` 没有 safetensors 支持（`burn::store` 只有
//!    burnpack record）。故权重用 burnpack（`weights.bpk`）。burnpack
//!    是 Burn 原生精确格式，且 `ModuleRecord` 在加载时把记录里的
//!    `ParamId` 恢复进参数（`transform_for_load(tensor, record_id)`），
//!    这是优化器状态能对上号的前提——换 safetensors 反而丢 id。
//! 2. 蓝图写 `scheduler.bpk`（`LrSchedulerRecord`），但本代码库没有
//!    独立的 LR 调度器对象：LR 由 `Hero::lr_now()` 按 `steps_done` +
//!    `lr_scale` 解析算出（余弦衰减到 10%）。这两标量就是完整的调度器
//!    状态，故存在 `meta.json` 里，不另立 `scheduler.bpk`。
//! 3. `ModuleOptimizer::load_record` 硬写 `Device::default()`
//!    （burn-optim 0.22.1 `module_optimizer.rs:248`），不接受设备参数；
//!    而本工作区的 burn 编译了 `cuda` 特性，`Device::default()` 的回退
//!    顺序是 CUDA 优先（burn-dispatch `device.rs`），无 CUDA 的机器上
//!    加载即 panic（CubeCL 设备服务线程起不来，`from_data` 得
//!    `RecvError`）。`Device::default()` 每次调用都重读 `BURN_DEVICE`，
//!    故加载时按英雄的实际设备设置该变量、调用后恢复原值（见
//!    `load_training_checkpoint` 第 2 步）。进程全局状态，须在暂停/
//!    启动时串行加载，不得与需要其他默认设备的并发加载混用。
//!
//! # 超出蓝图四件套的两项（续训精确性要求，必须有）
//!
//! - `target.bpk`：目标网络 θ⁻ 参与每步 TD 目标计算；只存可训权重
//!   会导致恢复后 TD 目标分叉（除非恢复点恰在目标同步步上）。
//! - `replay.bin`：PER 采样只读 `priorities`，`update_priorities`
//!   只改本 batch 的优先级与 `max_priority`；三者缺一则恢复后的采样
//!   序列与不间断训练分叉。蓝图 `meta.json` 只列“PER 元数据”，未写
//!   transition 本体存哪——本实现把回放本体存为 `replay.bin`。
//!
//! # 恢复顺序（必须按此顺序，错了 Adam 状态会对不上号）
//!
//! 1. 先由 `meta.json` 的档位/id/`root` 重建全新英雄（初始权重随后被覆盖）；
//! 2. 再加载 `weights.bpk` / `target.bpk`——加载时记录里的 `ParamId`
//!    恢复进参数（见上）；
//! 3. 最后加载 `optim.bpk`——`ModuleOptimizer::load_record` 按保存时
//!    的 `ParamId` 重建 `param_context`，下一步 `step` 按当前参数 id
//!    查表命中，Adam 的 m/v/step_t 才真正续上。若顺序反了（先载优化器
//!    后载模型），模型加载会换新 id，优化器状态查不到而被静默重初始化
//!    （Burn 的回落行为），续训即分叉——本模块的测试会捕获这一点。
//!
//! # 不做的事
//!
//! - 不碰模拟状态：回放 buffer 不进 `FullSim::hash`，checkpoint 只存
//!   训练状态，不存模拟 tick 状态。
//! - 不碰内存 checkpoint（`Hero::save_checkpoint`，每 10 步的内存克隆）：
//!   加载后把内存 checkpoint 置为恢复后的权重（与不间断臂在第 30 步的
//!   内存 checkpoint 一致），使 `|δ|>10` 丢弃回滚行为亦一致。

use crate::brain::SharedBrain;
use crate::hero::{new_adamw, Hero, HeroTier, QAdapter};
use crate::replay::{ReplayBuffer, ReplayCheckpointData};
use burn::module::Module;
use burn::tensor::Device;
use deepsim_core::rng::{derive_seed, DOMAIN_HERO};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Checkpoint 格式版本（`meta.json` 内；读到不认识的版本拒绝恢复，
/// 不得静默按旧格式解读）。
pub const CHECKPOINT_FORMAT_VERSION: u32 = 1;

/// `meta.json` 的内容：训练继续所需的全部标量状态。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrainingCheckpointMeta {
    /// 格式版本（见 [`CHECKPOINT_FORMAT_VERSION`]）。
    pub format_version: u32,
    /// 英雄 id（与构造种子 `derive_seed(root, DOMAIN_HERO, id)` 对应）。
    pub hero_id: u32,
    /// 档位（`"H1"` / `"H2"`）。
    pub tier: String,
    /// 构造根种子（H1 适配器初始种子来源；恢复重建全新英雄时用。
    /// 权重本身由记录覆盖，`root` 只决定重建时的初始权重）。
    pub root: u64,
    /// 累计做梦步数（LR 余弦衰减、目标同步、发布/内存 checkpoint 节奏用）。
    pub steps_done: u64,
    /// 上次发布以来的步数。
    pub steps_since_publish: u64,
    /// loss EMA（早停监控用）。
    pub loss_ema: f32,
    /// LR 缩放（早停触发时 0.5）。
    pub lr_scale: f32,
    /// 权重版本（发布时 +1；`train_step` 本身不改）。
    pub version: u64,
    /// 可训权重校验和（加载后重算核对，不一致即拒绝恢复）。
    pub weight_hash: u64,
    /// 回放条数（与 `replay.bin` 的条数核对）。
    pub replay_len: usize,
}

/// bincode 配置（与 `deepsim-save` 的 `bincode_config()` 同款：
/// `standard()` + 定长整数 + 小端；不启用 fingerprint / CBOR）。
fn bincode_config() -> bincode_next::config::Configuration<
    bincode_next::config::LittleEndian,
    bincode_next::config::Fixint,
    bincode_next::config::NoLimit,
> {
    bincode_next::config::standard()
        .with_fixed_int_encoding()
        .with_little_endian()
}

fn weights_path(dir: &Path) -> PathBuf {
    dir.join("weights.bpk")
}

fn target_path(dir: &Path) -> PathBuf {
    dir.join("target.bpk")
}

fn optim_path(dir: &Path) -> PathBuf {
    dir.join("optim.bpk")
}

fn meta_path(dir: &Path) -> PathBuf {
    dir.join("meta.json")
}

fn replay_path(dir: &Path) -> PathBuf {
    dir.join("replay.bin")
}

/// 把英雄的完整训练状态写进 `dir`（不存在则创建；已存在的文件逐个覆盖）。
///
/// `root` 是构造根种子（H1 适配器初始种子来源；恢复重建时用）。
/// 存：可训模型 + 目标网络 + Adam 状态 + 标量 meta + 回放本体。
/// H0 没有可训权重，返回错误（H0 不训练，无 checkpoint 语义）。
pub fn save_training_checkpoint(
    hero: &Hero,
    root: u64,
    dir: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create checkpoint dir: {e}"))?;
    match hero.tier {
        HeroTier::H1 => {
            let adapter = hero.adapter.as_ref().ok_or("H1 hero has no adapter")?;
            adapter
                .clone()
                .save_file(weights_path(dir))
                .map_err(|e| format!("save weights: {e}"))?;
            let target = hero
                .target_adapter
                .as_ref()
                .ok_or("H1 hero has no target adapter")?;
            target
                .clone()
                .save_file(target_path(dir))
                .map_err(|e| format!("save target: {e}"))?;
        }
        HeroTier::H2 => {
            let brain = hero.own_brain.as_ref().ok_or("H2 hero has no brain")?;
            brain
                .clone()
                .save_file(weights_path(dir))
                .map_err(|e| format!("save weights: {e}"))?;
            let target = hero
                .target_brain
                .as_ref()
                .ok_or("H2 hero has no target brain")?;
            target
                .clone()
                .save_file(target_path(dir))
                .map_err(|e| format!("save target: {e}"))?;
        }
        HeroTier::H0 => return Err("H0 hero has no trainable weights to checkpoint".into()),
    }
    hero.optim
        .save(optim_path(dir))
        .map_err(|e| format!("save optimizer: {e}"))?;
    let meta = TrainingCheckpointMeta {
        format_version: CHECKPOINT_FORMAT_VERSION,
        hero_id: hero.id,
        tier: match hero.tier {
            HeroTier::H1 => "H1".to_string(),
            HeroTier::H2 => "H2".to_string(),
            HeroTier::H0 => "H0".to_string(),
        },
        root,
        steps_done: hero.steps_done,
        steps_since_publish: hero.steps_since_publish,
        loss_ema: hero.loss_ema,
        lr_scale: hero.lr_scale,
        version: hero.version,
        // 注意：不得用 `hero.weight_hash`——它是 `publish_snapshot()` 才
        // 更新的缓存字段（训练步内不更新），保存时必是过期值；此处
        // 直接对当前权重重算（与加载后的核对用同一方法）。
        weight_hash: match hero.tier {
            HeroTier::H1 => hero
                .adapter
                .as_ref()
                .ok_or("H1 hero has no adapter")?
                .weight_checksum(),
            HeroTier::H2 => hero
                .own_brain
                .as_ref()
                .ok_or("H2 hero has no brain")?
                .weight_checksum(),
            HeroTier::H0 => return Err("H0 hero has no trainable weights to checkpoint".into()),
        },
        replay_len: hero.replay.len(),
    };
    let text = serde_json::to_string_pretty(&meta).map_err(|e| format!("encode meta: {e}"))?;
    std::fs::write(meta_path(dir), text).map_err(|e| format!("write meta: {e}"))?;
    let replay = hero.replay.to_checkpoint_data();
    let bytes = bincode_next::encode_to_vec(&replay, bincode_config())
        .map_err(|e| format!("encode replay: {e}"))?;
    std::fs::write(replay_path(dir), bytes).map_err(|e| format!("write replay: {e}"))?;
    Ok(())
}

/// 由 `dir` 的 checkpoint 恢复一个英雄。
///
/// 顺序（必须）：重建全新英雄 → 加载 `weights.bpk` / `target.bpk`
/// （恢复权重与 `ParamId`）→ 加载 `optim.bpk`（按恢复后的 id 对上
/// Adam 状态）→ 恢复标量与回放 → 内存 checkpoint 置为恢复后的权重。
/// 任何一步失败或校验不一致都返回错误，不得用“部分恢复”的英雄继续训。
pub fn load_training_checkpoint(
    device: &Device,
    trunk: Arc<SharedBrain>,
    dir: &Path,
) -> Result<Hero, String> {
    let text = std::fs::read_to_string(meta_path(dir)).map_err(|e| format!("read meta: {e}"))?;
    let meta: TrainingCheckpointMeta =
        serde_json::from_str(&text).map_err(|e| format!("decode meta: {e}"))?;
    if meta.format_version != CHECKPOINT_FORMAT_VERSION {
        return Err(format!(
            "unsupported checkpoint format version: {} (expected {})",
            meta.format_version, CHECKPOINT_FORMAT_VERSION
        ));
    }
    let mut hero = match meta.tier.as_str() {
        "H1" => Hero::new_h1(device, meta.hero_id, trunk, meta.root),
        "H2" => Hero::new_h2(device, meta.hero_id, trunk),
        other => return Err(format!("unsupported hero tier in checkpoint: {other}")),
    };
    // 1. 模型（恢复权重与 ParamId）——必须在优化器之前。
    match hero.tier {
        HeroTier::H1 => {
            let seed = derive_seed(meta.root, DOMAIN_HERO, meta.hero_id as u64);
            let adapter = QAdapter::new(&device.clone().autodiff(), seed)
                .try_load_file(weights_path(dir))
                .map_err(|e| format!("load weights: {e}"))?;
            let target = QAdapter::new(device, seed)
                .try_load_file(target_path(dir))
                .map_err(|e| format!("load target: {e}"))?;
            hero.adapter = Some(adapter);
            hero.target_adapter = Some(target);
        }
        HeroTier::H2 => {
            let brain = SharedBrain::new(&device.clone().autodiff())
                .try_load_file(weights_path(dir))
                .map_err(|e| format!("load weights: {e}"))?;
            let target = SharedBrain::new(device)
                .try_load_file(target_path(dir))
                .map_err(|e| format!("load target: {e}"))?;
            hero.own_brain = Some(brain);
            hero.target_brain = Some(target);
        }
        HeroTier::H0 => return Err("H0 hero has no trainable weights to restore".into()),
    }
    // 2. 优化器（按恢复后的 ParamId 对上 Adam 状态）。
    //
    // Burn 0.22.1 的限制：`ModuleOptimizer::load_record` 硬写
    // `Device::default()`（见模块头注 3），无 CUDA 的机器上直接
    // panic。故在调用期间按英雄的实际设备设置 `BURN_DEVICE`、
    // 调用后恢复原值；`Device::default()` 每次调用都重读环境变量。
    let prev_burn_device = std::env::var("BURN_DEVICE").ok();
    let burn_device_override = if *device == Device::flex() {
        Some("flex")
    } else if *device == Device::cpu() {
        Some("cpu")
    } else {
        None
    };
    if let Some(value) = burn_device_override {
        std::env::set_var("BURN_DEVICE", value);
    }
    let loaded = new_adamw().load(optim_path(dir));
    match prev_burn_device {
        Some(value) => std::env::set_var("BURN_DEVICE", value),
        None => std::env::remove_var("BURN_DEVICE"),
    }
    hero.optim = loaded.map_err(|e| format!("load optimizer: {e}"))?;
    // 3. 标量状态。
    hero.steps_done = meta.steps_done;
    hero.steps_since_publish = meta.steps_since_publish;
    hero.loss_ema = meta.loss_ema;
    hero.lr_scale = meta.lr_scale;
    hero.version = meta.version;
    // 4. 回放（条数与 meta 核对；transition 数与优先级数在
    //    `from_checkpoint_data` 内核对）。
    let bytes = std::fs::read(replay_path(dir)).map_err(|e| format!("read replay: {e}"))?;
    let (replay_data, _): (ReplayCheckpointData, usize) =
        bincode_next::decode_from_slice(&bytes, bincode_config())
            .map_err(|e| format!("decode replay: {e}"))?;
    if replay_data.items.len() != meta.replay_len {
        return Err(format!(
            "replay length mismatch: meta says {}, replay.bin has {}",
            meta.replay_len,
            replay_data.items.len()
        ));
    }
    let capacity = match hero.tier {
        HeroTier::H1 => crate::replay::REPLAY_CAP_H1,
        HeroTier::H2 => crate::replay::REPLAY_CAP_H2,
        HeroTier::H0 => 0,
    };
    hero.replay = ReplayBuffer::from_checkpoint_data(capacity, replay_data)?;
    // 5. 权重校验和重算核对（加载的值必须与保存时一致）。
    let hash = match hero.tier {
        HeroTier::H1 => hero
            .adapter
            .as_ref()
            .ok_or("H1 hero has no adapter after load")?
            .weight_checksum(),
        HeroTier::H2 => hero
            .own_brain
            .as_ref()
            .ok_or("H2 hero has no brain after load")?
            .weight_checksum(),
        HeroTier::H0 => return Err("H0 hero has no trainable weights to restore".into()),
    };
    if hash != meta.weight_hash {
        return Err(format!(
            "weight checksum mismatch after load: meta {:#018x}, recomputed {:#018x}",
            meta.weight_hash, hash
        ));
    }
    hero.weight_hash = hash;
    // 6. 内存 checkpoint 置为恢复后的权重（与不间断臂在保存步的内存
    //    checkpoint 一致，使 |δ|>10 丢弃回滚行为亦一致）。
    hero.save_checkpoint();
    Ok(hero)
}
