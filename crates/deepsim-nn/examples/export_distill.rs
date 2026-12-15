//! 蒸馏导出（阶段 3 模块 3，蓝图 §4.7 T1）：
//!
//! 从主线导出英雄 `(s, Q_teacher(s))` 对，供 `stage3/distill/` 的独立
//! workspace 工程做监督学习。流程：
//! 1. 建共享脑 + H1 英雄（id 0，主干冻结、只训 Q 适配器）；
//! 2. 生成 6,000 条合成 transition（确定性伪 OBS、ε-greedy 动作、
//!    奖励代理——与 `deepsim-app` harness 的 `hero_reward_proxy` 同款
//!    口径，但 OBS 是合成分布，**不是** FullSim 跑出来的真实轨迹；
//!    真实轨迹导出由 `FullSim::hero_outbox` + 做梦线程的回放提供，
//!    本 example 是蒸馏流程的确定性 fixture，报告中明示）；
//! 3. 英雄做梦 25 步（T1 每夜上限，batch 64），教师权重随之更新；
//! 4. 算每条 transition 的 TD 误差（教师 Q 与目标网络），
//!    按 `|δ|<1.0` 过滤并确定性切分训练集 / 固定 1,000 条评估集；
//! 5. 写 `stage3/distill/data/`：`distill-train.bin`、`distill-eval.bin`、
//!    `distill.meta.txt`（教师版本 + 哈希 + 过滤计数）。
//!
//! 运行：`cargo run --offline -p deepsim-nn --example export_distill`
//! （debug 下 25 步训练约数十秒；release 更快）。

use deepsim_core::obs::{legal_mask, ACTION_COUNT, OBS_DIM};
use deepsim_core::rng::{derive_seed, SimRng, DOMAIN_DREAM};
use deepsim_nn::dream::{train_step, TokenBucket};
use deepsim_nn::replay::{split_distill_records, write_distill_file, Transition};
use deepsim_nn::{Hero, SharedBrain};
use burn::tensor::Device;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

const N_TRANSITIONS: usize = 6_000;
const DREAM_STEPS: u64 = 25;

fn pseudo_obs(n: usize) -> Vec<[f32; OBS_DIM]> {
    let mut obs = Vec::with_capacity(n);
    for i in 0..n {
        let mut o = [0.0f32; OBS_DIM];
        for (j, v) in o.iter_mut().enumerate() {
            *v = ((i * 31 + j * 7) % 100) as f32 / 100.0;
        }
        obs.push(o);
    }
    obs
}

fn main() {
    let device = Device::flex();
    let trunk = Arc::new(SharedBrain::new(&device));
    let mut hero = Hero::new_h1(&device, 0, trunk, 20261214);
    let mut rng = SimRng::from_seed(derive_seed(20261214, DOMAIN_DREAM, 0));

    // 1) 合成 transition：教师 Q 一次前向算完，ε-greedy 采样动作。
    let obs = pseudo_obs(N_TRANSITIONS + 1);
    let q_teacher = hero.q_values(&device, &obs);
    let mut transitions: Vec<Transition> = Vec::with_capacity(N_TRANSITIONS);
    for i in 0..N_TRANSITIONS {
        let mask = legal_mask(&obs[i]);
        let eps = hero.epsilon();
        let u = rng.next_f64();
        let action = if u < eps {
            let legal: Vec<u8> = (0..ACTION_COUNT as u8)
                .filter(|&a| mask[a as usize])
                .collect();
            legal[(rng.next_bounded(legal.len() as u64)) as usize]
        } else {
            let mut best = 0u8;
            let mut best_q = f32::NEG_INFINITY;
            for a in 0..ACTION_COUNT {
                if mask[a] && q_teacher[i][a] > best_q {
                    best_q = q_teacher[i][a];
                    best = a as u8;
                }
            }
            best
        };
        // 奖励代理（与 harness 同款量级）：吃/工作 +0.10，攻击 −0.10，其余 0。
        let r = match action {
            4 | 6 => 0.10,
            10 => -0.10,
            _ => 0.0,
        };
        transitions.push(Transition::new(obs[i], action, r, obs[i + 1], false));
        hero.replay.push(transitions.last().unwrap().clone());
    }
    println!(
        "export_distill: generated {N_TRANSITIONS} synthetic transitions (hero 0, H1)"
    );

    // 2) 教师做梦 25 步（T1 每夜上限），预算给足（example 口径）。
    let cancel = AtomicBool::new(false);
    let mut budget = TokenBucket::new(u64::MAX);
    let mut losses = Vec::new();
    for _ in 0..DREAM_STEPS {
        let out = train_step(&mut hero, &device, &mut rng, &cancel, &mut budget);
        assert!(out.completed, "dream step must complete: {out:?}");
        losses.push(out.loss);
    }
    println!("export_distill: teacher dreamed {DREAM_STEPS} steps, losses: {losses:?}");
    let snapshot = hero.publish_snapshot();
    println!(
        "export_distill: teacher version={} hash={:#018x}",
        snapshot.version, snapshot.hash
    );

    // 3) TD 误差（教师 Q 与目标网络）+ 教师 Q 导出。
    let q_now = hero.q_values(&device, &obs[..N_TRANSITIONS]);
    let q_next = hero
        .target_q_values(&device, &obs[1..N_TRANSITIONS + 1]);
    let mut pairs: Vec<(Transition, [f32; ACTION_COUNT])> =
        Vec::with_capacity(N_TRANSITIONS);
    for (i, mut t) in transitions.into_iter().enumerate() {
        let mut best = f32::NEG_INFINITY;
        for a in 0..ACTION_COUNT {
            if t.legal_next[a] {
                best = best.max(q_next[i][a]);
            }
        }
        let y = t.r + 0.99 * best;
        t.td_error = (q_now[i][t.a as usize] - y).abs();
        pairs.push((t, q_now[i]));
    }
    let kept = pairs
        .iter()
        .filter(|(t, _)| t.td_error.abs() < 1.0)
        .count();
    println!("export_distill: |δ|<1.0 keeps {kept}/{N_TRANSITIONS}");

    // 4) 切分并写盘。
    let seed = derive_seed(20261214, DOMAIN_DREAM, 7);
    let (train, eval, meta) = split_distill_records(
        0,
        "H1",
        snapshot.version,
        snapshot.hash,
        seed,
        &pairs,
    )
    .expect("kept records must cover the fixed 1000 eval set");
    let out_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../distill/data");
    std::fs::create_dir_all(&out_dir).expect("create distill/data");
    write_distill_file(&out_dir.join("distill-train.bin"), &train).unwrap();
    write_distill_file(&out_dir.join("distill-eval.bin"), &eval).unwrap();
    std::fs::write(out_dir.join("distill.meta.txt"), meta.to_text()).unwrap();
    println!(
        "export_distill: wrote {} (train={} eval={}) meta:\n{}",
        out_dir.display(),
        train.len(),
        eval.len(),
        meta.to_text()
    );
}
