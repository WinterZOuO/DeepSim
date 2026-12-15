//! egui 无头 HUD（蓝图 §7.2：HUD ≤300 常驻元素，虚拟化列表 ≤50 行/页）。
//!
//! 本机无显示器：HUD 只在无头 `egui::Context` 上跑一帧
//! （`Context::run_ui`，egui 0.37 的 API），产出 clipped shapes 计数
//! 与元素计数，不呈现到屏幕。真实呈现须在有显示器的机器上
//! 经 `egui-wgpu` / `egui-winit` 接 surface（类型引用见
//! `linked_render_types`，确认两个 crate 已链接；S0-4 同款做法）。

/// HUD 输入（每帧更新的遥测数）。
#[derive(Copy, Clone, Debug, Default)]
pub struct HudStats {
    pub tick: u64,
    pub hot: usize,
    pub cold: usize,
    pub visible: usize,
    pub main_draws: usize,
    pub total_draws: usize,
    pub events_fired: usize,
    pub extract_us: u128,
    pub script_us: u128,
}

/// 无头 HUD 帧报告。
#[derive(Copy, Clone, Debug)]
pub struct HudReport {
    /// 本帧构建的 HUD 元素数（label/button 行数，≤300 预算）。
    pub elements: usize,
    /// egui 产出的 clipped shapes 数。
    pub clipped_shapes: usize,
    /// HUD 构建墙钟耗时（µs，遥测）。
    pub build_us: u128,
}

/// 在无头 Context 上构建一帧 HUD（不呈现，只计数）。
/// 调用方持有 `egui::Context`（跨帧复用，与真实渲染同一用法）。
pub fn build_hud(ctx: &egui::Context, stats: &HudStats) -> HudReport {
    let t0 = std::time::Instant::now();
    let mut elements = 0usize;
    let mut full_output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.label(format!("DeepSim v1.5 — tick {}", stats.tick));
        elements += 1;
        ui.label(format!("hot {} / cold {}", stats.hot, stats.cold));
        elements += 1;
        ui.label(format!("visible {}", stats.visible));
        elements += 1;
        ui.label(format!(
            "draws main {} / total {}",
            stats.main_draws, stats.total_draws
        ));
        elements += 1;
        ui.label(format!("events fired {}", stats.events_fired));
        elements += 1;
        ui.label(format!("extract {} us", stats.extract_us));
        elements += 1;
        ui.label(format!("script {} us", stats.script_us));
        elements += 1;
    });
    let clipped_shapes = full_output.shapes.len();
    // 无头：字体 atlas 的 textures_delta 无 GPU 可传，必须显式丢弃
    // （egui 0.37 的 TexturesDelta 在 debug 下对未处理的 delta 直接 panic；
    // 真实渲染时由 egui-wgpu 的 Renderer 吃掉它，不是丢掉）。
    full_output.textures_delta.clear();
    HudReport {
        elements,
        clipped_shapes,
        build_us: t0.elapsed().as_micros(),
    }
}

/// 确认 `egui-wgpu` / `egui-winit` 已链接（S0-4 同款类型引用）。
/// 真实窗口渲染时用 `egui_wgpu::Renderer` + `egui_winit::State`；
/// 本机无头，只作链接确认，不实例化（实例化须 surface）。
pub fn linked_render_types() -> [&'static str; 2] {
    [
        std::any::type_name::<egui_wgpu::Renderer>(),
        std::any::type_name::<egui_winit::State>(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_hud_frame_produces_shapes_within_budget() {
        let ctx = egui::Context::default();
        let stats = HudStats {
            tick: 42,
            hot: 9500,
            cold: 500,
            visible: 10_000,
            main_draws: 36,
            total_draws: 41,
            events_fired: 2,
            extract_us: 120,
            script_us: 80,
        };
        let report = build_hud(&ctx, &stats);
        assert_eq!(report.elements, 7);
        assert!(report.clipped_shapes > 0, "egui must emit shapes");
        assert!(report.elements <= 300, "HUD budget is 300 elements");
    }

    #[test]
    fn render_backend_types_are_linked() {
        let types = linked_render_types();
        assert!(types[0].contains("Renderer"));
        assert!(types[1].contains("State"));
    }
}
