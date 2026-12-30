//! 脚本计时证据（非测试）：每个事件/任务跑 200 次，打印 p50/p95/max。
//!
//! 运行：`cargo run --release -p deepsim-script --example script_timing`
//! 事件用预编译 AST（`eval_event`），任务用 `eval_task`（每轮复位完成态）。
//! 数字只作本机口径（小 VM），不是基线机数字。

use deepsim_script::{ScriptRuntime, ScriptScope, VecTraitTable};
use std::sync::Arc;

fn p50(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

fn p95(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[(v.len() as f64 * 0.95) as usize]
}

fn main() {
    let traits = Arc::new(VecTraitTable::new(vec![0x0807_0605_0403_0201; 10]));
    let mut rt = ScriptRuntime::new(traits).expect("scripts must compile");
    let scopes = [
        ("famine_01", ScriptScope {
            food_stock: 15_000,
            water_stock: 100_000,
            population: 10_000,
            housing: 12_000,
            avg_health: 85,
            day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
        ("drought_01", ScriptScope {
            food_stock: 100_000,
            water_stock: 8_000,
            population: 10_000,
            housing: 12_000,
            avg_health: 85,
            day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
        ("festival_01", ScriptScope {
            food_stock: 50_000,
            water_stock: 100_000,
            population: 10_000,
            housing: 12_000,
            avg_health: 85,
            day: 30,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
        ("migration_wave_01", ScriptScope {
            food_stock: 100_000,
            water_stock: 100_000,
            population: 9_000,
            housing: 8_000,
            avg_health: 85,
            day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
        ("plague_01", ScriptScope {
            food_stock: 100_000,
            water_stock: 100_000,
            population: 10_000,
            housing: 12_000,
            avg_health: 30,
            day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
    ];
    for (i, (name, scope)) in scopes.iter().enumerate() {
        let mut us = Vec::with_capacity(200);
        for _ in 0..200 {
            rt.reset_flags();
            let o = rt.eval_event(i, scope);
            assert!(o.fired, "{name} must fire");
            us.push(o.duration_us);
            let _ = rt.drain_commands();
        }
        println!(
            "event {name}: n=200 p50={} us p95={} us max={} us (budget 5000 us)",
            p50(us.clone()),
            p95(us.clone()),
            us.iter().max().unwrap()
        );
    }
    let task_scopes = [
        ("build_well", ScriptScope {
            food_stock: 100_000,
            water_stock: 25_000,
            population: 10_000,
            housing: 12_000,
            avg_health: 85,
            day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
        ("stockpile_food", ScriptScope {
            food_stock: 40_000,
            water_stock: 100_000,
            population: 10_000,
            housing: 12_000,
            avg_health: 85,
            day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
        ("treat_sick", ScriptScope {
            food_stock: 100_000,
            water_stock: 100_000,
            population: 10_000,
            housing: 12_000,
            avg_health: 85,
            day: 1,
            storage_rooms: 0,
            workshop_rooms: 0,
        }),
    ];
    for (i, (name, scope)) in task_scopes.iter().enumerate() {
        let mut us = Vec::with_capacity(200);
        for _ in 0..200 {
            rt.reset_flags();
            rt.reset_tasks();
            if i == 0 {
                rt.apply_commands(&[deepsim_script::ScriptCommand::SetFlag {
                    name: "water_shortage".to_string(),
                    value: true,
                }]);
            }
            let o = rt.eval_task(i, scope);
            assert!(o.completed, "{name} must complete");
            us.push(o.duration_us);
            let _ = rt.drain_commands();
        }
        println!(
            "task {name}: n=200 p50={} us p95={} us max={} us (budget 10000 us)",
            p50(us.clone()),
            p95(us.clone()),
            us.iter().max().unwrap()
        );
    }
}
