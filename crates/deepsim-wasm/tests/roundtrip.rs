//! WASM 往返实测（阶段 2 app 内，蓝图 §6 / §10）：
//!
//! - WIT 控制面：真实 Component 上调 `init`（+ plugin-info 校验）与
//!   `step-physics` / `step-ai`，返回的 cmd_count 为本次调用数；
//! - Core Module 数据面：真实 Core Module Guest 上 10,000 实体往返
//!   （写 Header+Input → step-physics → 读 Header+Output），
//!   耗时 ≤ tick 的 5%（2.5 ms，蓝图 §10 验收），三方 cmd_count 交叉校验；
//! - AI tick 节律：tick 3 不到 AI tick（跳过，不调 Guest），tick 4 到；
//! - Path B（`memory.grow`）只作实验：默认往返的 `grew()` 恒为 false。
//!
//! 组件路径：`components/deepsim-guest-128k.component.wasm`（WIT 控制面）
//! 与 `components/deepsim-core-guest.wasm`（Core Module 数据面），
//! 均由阶段 2 的 Guest crate 构建后随树提交（见 `crates/deepsim-wasm/README.md`）。

use deepsim_wasm::arena::{
    AiStep, ArenaConfig, CoreModule, InputRecord, ACTION_MOVE, ACTION_NONE, ROUNDTRIP_BUDGET,
};
use deepsim_wasm::host::{
    call_step_ai, call_step_physics, init_and_validate, instantiate, test_engine,
    validate_plugin_info,
};

const N_ENTITIES: usize = 10_000;
const DT: f32 = 0.05;

fn component_bytes(name: &str) -> Vec<u8> {
    let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("components")
        .join(name);
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("missing stage-2 component {}: {e}", path.display()))
}

/// 10k 实体的确定性 Input：位置 (i%100)*8、(i/100)*8；速度 0.1；
/// 饥饿 80（≥50，无 Move 命令）或 40（<50，发 Move 命令）交替，
/// 使 cmd_count 既非 0 也非全量（防假通过）。
fn make_inputs() -> Vec<InputRecord> {
    let mut v = Vec::with_capacity(N_ENTITIES);
    for i in 0..N_ENTITIES {
        v.push(InputRecord {
            entity_index: i as u32,
            entity_gen: 1,
            pos: [(i % 100) as f32 * 8.0, (i / 100) as f32 * 8.0],
            vel: [0.1, 0.0],
            needs: [
                if i % 2 == 0 { 80.0 } else { 40.0 },
                80.0,
                90.0,
                70.0,
            ],
            traits: [0.0; 8],
        });
    }
    v
}

#[test]
fn diag_fuel_consumption_of_init() {
    // 诊断：init 一次真实消耗多少 fuel（蓝图 §6.5 的 20,000,000 是否够用）。
    // 用 u64::MAX 预算调一次，读剩余 fuel 的差值。
    let bytes = component_bytes("deepsim-guest-128k.component.wasm");
    let engine = test_engine();
    let (mut store, instance) = instantiate(&engine, &bytes).unwrap();
    store.set_fuel(u64::MAX).expect("set_fuel");
    let before = store.get_fuel().expect("get_fuel");
    let sim_step = instance.deepsim_sim_sim_step();
    let _info = sim_step.call_init(&mut store).expect("init").expect("init ok");
    let after = store.get_fuel().expect("get_fuel");
    println!("init fuel consumed: {} (before={before}, after={after})", before - after);
    // 再调一次 step-physics，看单次调用的消耗量级。
    let before = store.get_fuel().expect("get_fuel");
    let tick_info = deepsim_wasm::host::deepsim::sim::types::TickInfo {
        tick: 0,
        seed: 20261214,
        dt: DT,
        entity_count: N_ENTITIES as u32,
        phase: 0,
    };
    let _n = sim_step.call_step_physics(&mut store, tick_info).expect("step").expect("step ok");
    let after = store.get_fuel().expect("get_fuel");
    println!("step-physics fuel consumed: {}", before - after);
}

#[test]
fn wit_control_plane_init_and_steps() {
    let bytes = component_bytes("deepsim-guest-128k.component.wasm");
    let engine = test_engine();
    let (mut store, instance) = instantiate(&engine, &bytes).unwrap();
    // init + plugin-info 校验（20/5 通过）。
    let info = init_and_validate(&mut store, &engine, &instance).unwrap();
    assert_eq!(info.physics_hz, 20);
    assert_eq!(info.ai_hz, 5);
    assert_eq!(info.fuel_per_tick, 20_000_000);
    assert_eq!(info.max_snapshot_bytes, 16 * 1024 * 1024);
    // step-physics / step-ai 各调一次：测试 Guest 返回 0（无命令），
    // 耗时即一次真实 Component 调用的往返（不含快照拉取）。
    let tick_info = deepsim_wasm::host::deepsim::sim::types::TickInfo {
        tick: 0,
        seed: 20261214,
        dt: DT,
        entity_count: N_ENTITIES as u32,
        phase: 0,
    };
    let t0 = std::time::Instant::now();
    let n_phys = call_step_physics(&mut store, &engine, &instance, tick_info).unwrap();
    let phys_us = t0.elapsed().as_micros();
    assert_eq!(n_phys, 0, "test guest step-physics writes 0 commands");
    let tick_info_ai = deepsim_wasm::host::deepsim::sim::types::TickInfo { phase: 1, ..tick_info };
    let t0 = std::time::Instant::now();
    let n_ai = call_step_ai(&mut store, &engine, &instance, tick_info_ai).unwrap();
    let ai_us = t0.elapsed().as_micros();
    assert_eq!(n_ai, 0, "test guest step-ai writes 0 commands");
    println!("WIT step-physics call: {phys_us} us, cmd_count={n_phys}");
    println!("WIT step-ai call: {ai_us} us, cmd_count={n_ai}");
    // 控制面单次调用远小于 tick 预算（记录值，不作验收断言的唯一依据；
    // 验收断言在数据面往返测试里）。
    assert!(
        phys_us < 2_500 && ai_us < 2_500,
        "WIT step call must be < 2.5 ms (tick 5%): physics {phys_us} us, ai {ai_us} us"
    );
}

#[test]
fn wit_plugin_info_validation_rejects_bad_hz() {
    // 20/3（不整除）、0/5、20/0 均拒绝（蓝图 §6.2 / M-4）；20/5 通过。
    let mut good = deepsim_wasm::host::deepsim::sim::types::PluginInfo {
        name: "x".to_string(),
        version: deepsim_wasm::host::deepsim::sim::types::Version {
            major: 0,
            minor: 2,
            patch: 0,
        },
        abi_version: 1,
        wit_version: deepsim_wasm::host::deepsim::sim::types::Version {
            major: 0,
            minor: 2,
            patch: 0,
        },
        max_entities: 1000,
        max_commands_per_tick: 1024,
        fuel_per_tick: 20_000_000,
        physics_hz: 20,
        ai_hz: 5,
        max_snapshot_bytes: 16 * 1024 * 1024,
    };
    assert!(validate_plugin_info(&good).is_ok());
    good.ai_hz = 3;
    assert!(validate_plugin_info(&good).is_err());
    good.ai_hz = 5;
    good.physics_hz = 0;
    assert!(validate_plugin_info(&good).is_err());
    good.physics_hz = 20;
    good.ai_hz = 0;
    assert!(validate_plugin_info(&good).is_err());
    good.ai_hz = 5;
    good.max_snapshot_bytes = 17 * 1024 * 1024;
    assert!(validate_plugin_info(&good).is_err());
}

#[test]
fn core_module_roundtrip_10k_within_5_percent_of_tick() {
    let bytes = component_bytes("deepsim-core-guest.wasm");
    let cfg = ArenaConfig::default_20_5();
    let inputs = make_inputs();
    let mut module = CoreModule::load(&bytes).unwrap();
    assert!(!module.grew(), "default path must not grow memory");
    // 预热一次（wasmtime 首次调用含编译/加载抖动，不计入验收测量）。
    let _ = module.roundtrip_physics(&cfg, 0, DT, &inputs).unwrap();
    // 验收测量：连续 5 次往返，取中位数；≤ 2.5 ms（tick 50 ms 的 5%）。
    let mut times = Vec::with_capacity(5);
    let mut last_cmd = 0u32;
    for tick in 1..=5u64 {
        let r = module.roundtrip_physics(&cfg, tick, DT, &inputs).unwrap();
        times.push(r.elapsed);
        last_cmd = r.cmd_count;
        // cmd_count = 本次调用数：恰为饥饿 < 50 的实体数（奇数下标一半）。
        assert_eq!(r.cmd_count, 5_000, "cmd_count must be this call's 5000");
        assert_eq!(r.outputs.len(), N_ENTITIES);
        // 抽查积分正确性：pos += vel·dt（dt=0.05，vx=0.1 → +0.005）。
        for (i, o) in r.outputs.iter().enumerate().take(4) {
            let expect_x = inputs[i].pos[0] + 0.1 * DT;
            assert!(
                (o.pos[0] - expect_x).abs() < 1e-4,
                "entity {i}: pos.x {} != {expect_x}",
                o.pos[0]
            );
            assert_eq!(
                o.action,
                if i % 2 == 0 { ACTION_NONE } else { ACTION_MOVE },
                "entity {i}: hunger alternates, action must follow"
            );
        }
    }
    times.sort_unstable();
    let median = times[2];
    let r0 = module.roundtrip_physics(&cfg, 99, DT, &inputs).unwrap();
    println!(
        "Core Module roundtrip 10k entities: median {median:?} (5 runs: {times:?}), cmd_count={last_cmd}, budget={ROUNDTRIP_BUDGET:?}"
    );
    println!(
        "  phase breakdown (one roundtrip): write={:?} call={:?} read={:?}",
        r0.write_elapsed, r0.call_elapsed, r0.read_elapsed
    );
    assert!(
        median <= ROUNDTRIP_BUDGET,
        "roundtrip median {median:?} exceeds tick 5% budget {ROUNDTRIP_BUDGET:?}"
    );
    assert!(!module.grew(), "default path must not grow memory (Path B not used)");
}

#[test]
fn core_module_ai_tick_rhythm() {
    let bytes = component_bytes("deepsim-core-guest.wasm");
    let cfg = ArenaConfig::default_20_5();
    let inputs = make_inputs();
    let mut module = CoreModule::load(&bytes).unwrap();
    // tick 3 不是 AI tick（ratio=4）：跳过，不调 Guest。
    assert!(matches!(
        module.step_ai_if_due(&cfg, 3, DT, &inputs).unwrap(),
        AiStep::Skipped
    ));
    // tick 4 是 AI tick：调用，cmd_count = 70%（(i·7+4)%10<7 的实体数）。
    match module.step_ai_if_due(&cfg, 4, DT, &inputs).unwrap() {
        AiStep::Called { cmd_count, elapsed } => {
            let expect = inputs
                .iter()
                .filter(|r| (r.entity_index.wrapping_mul(7).wrapping_add(4)) % 10 < 7)
                .count() as u32;
            assert_eq!(cmd_count, expect, "AI cmd_count must be this call's count");
            assert_eq!(expect, 7_000);
            println!("Core Module step-ai tick 4: cmd_count={cmd_count}, {elapsed:?}");
        }
        AiStep::Skipped => panic!("tick 4 must be an AI tick"),
    }
    // tick 0 也是 AI tick；tick 1 不是。
    assert!(matches!(
        module.step_ai_if_due(&cfg, 1, DT, &inputs).unwrap(),
        AiStep::Skipped
    ));
}

#[test]
fn core_module_path_b_is_experiment_only() {
    // Path B（memory.grow）只作实验：调一次证明可行，但默认往返路径
    // 的 grew() 仍为 false（见 roundtrip 测试的断言）；本测试只验证
    // grow 本身不破坏 Arena 与后续往返。
    let bytes = component_bytes("deepsim-core-guest.wasm");
    let cfg = ArenaConfig::default_20_5();
    let inputs = make_inputs();
    let mut module = CoreModule::load(&bytes).unwrap();
    let prev_pages = module.experimental_grow_memory(1).unwrap();
    assert!(prev_pages >= 16, "arena needs >= 16 pages, got {prev_pages}");
    assert!(module.grew());
    let r = module.roundtrip_physics(&cfg, 0, DT, &inputs).unwrap();
    assert_eq!(r.cmd_count, 5_000);
    // 实验结论写进输出：Path B 可行，但默认路径不用它。
    println!("Path B experiment: grew 1 page (was {prev_pages}), roundtrip still OK");
}
