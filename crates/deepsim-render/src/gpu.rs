//! wgpu 无头探针（蓝图 §7.1 / S0-4 的 API 坑记录）。
//!
//! 本机无 GPU、无显示器：窗口创建与真实帧呈现**跑不到**，探针只做
//! 能做的事并如实记录——
//! 1. `Instance::new(InstanceDescriptor::new_without_display_handle())`
//!    （wgpu 30 的 `Instance::new` 按值取 descriptor，无 `Default`）；
//! 2. `enumerate_adapters`（wgpu 30 返回 `Future`，用 std-only 的
//!    最小 block_on 驱动，不引 executor crate）；
//! 3. `request_adapter`（`force_fallback_adapter: true`，即软件光栅
//!    兜底；本机无 lavapipe 等软件 Vulkan 驱动时预期失败）；
//! 4. 有 adapter 时：建 device + 64×64 离屏纹理 + 一次 clear pass
//!    并 submit，计时；无 adapter 时 `offscreen_render_us` 为 `None`，
//!    失败原因写进 `offscreen_error`，**不编造帧时间**。
//!
//! 另含 demo 窗口的纯数据配置（`WindowAttributes`，不连显示器）。

use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Instant;
use wgpu::{Backends, Instance, InstanceDescriptor, RequestAdapterOptions};

/// 最小单线程 block_on（std-only；S0-4 同款）。
/// wgpu 30 的 adapter future 由其内部线程驱动，挂起后短睡再 poll 即可。
fn block_on<F: Future>(mut fut: F) -> F::Output {
    struct NopWaker;
    impl Wake for NopWaker {
        fn wake(self: Arc<Self>) {}
    }
    let waker = Waker::from(Arc::new(NopWaker));
    let mut cx = Context::from_waker(&waker);
    // SAFETY: fut 在 pin 后不再移动，存活于本栈帧。
    let mut fut = unsafe { std::pin::Pin::new_unchecked(&mut fut) };
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(v) => return v,
            Poll::Pending => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
}

/// 无头探针结果（全部字段都是实测或如实记录的失败原因）。
#[derive(Clone, Debug)]
pub struct GpuProbe {
    /// wgpu Instance 是否创建成功。
    pub instance_created: bool,
    /// 枚举到的 adapter（`"<name> (<backend>, <device_type>)"`），可能为空。
    pub adapters: Vec<String>,
    /// fallback adapter（软件光栅）是否拿到。
    pub fallback_adapter_found: bool,
    /// device + queue 是否创建成功。
    pub device_created: bool,
    /// 离屏 clear pass（建纹理 + 编码 + submit）的墙钟耗时（µs）；
    /// 无 adapter 时为 `None`。
    pub offscreen_render_us: Option<u128>,
    /// 离屏渲染未跑成时的原因（无 adapter / 建 device 失败等）。
    pub offscreen_error: Option<String>,
    /// 整个探针的墙钟耗时（µs）。
    pub probe_us: u128,
}

/// demo 窗口的纯数据配置（不创建窗口、不连显示器）。
/// 标题与尺寸与 S0-4 smoke 一致（1280×720）。
pub fn demo_window_attributes() -> winit::window::WindowAttributes {
    winit::window::WindowAttributes::default()
        .with_title("DeepSim v1.5 — 10k demo")
        .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 720.0))
}

/// 跑一次无头探针（见模块头：能跑到的都跑，跑不到的如实记录）。
pub fn probe_headless() -> GpuProbe {
    let t0 = Instant::now();
    let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
    let adapters = block_on(instance.enumerate_adapters(Backends::all()));
    let adapter_names: Vec<String> = adapters
        .iter()
        .map(|a| {
            let info = a.get_info();
            format!("{} ({:?}, {:?})", info.name, info.backend, info.device_type)
        })
        .collect();

    // fallback adapter：软件光栅兜底（本机无 lavapipe 时预期拿不到）。
    let adapter = block_on(instance.request_adapter(&RequestAdapterOptions {
        force_fallback_adapter: true,
        ..Default::default()
    }));
    let (fallback_adapter_found, offscreen_render_us, offscreen_error, device_created) =
        match adapter {
            Err(e) => (
                false,
                None,
                Some(format!("request_adapter failed: {e:?}")),
                false,
            ),
            Ok(adapter) => {
                let t1 = Instant::now();
                match block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) {
                    Err(e) => (
                        true,
                        None,
                        Some(format!("request_device failed: {e:?}")),
                        false,
                    ),
                    Ok((device, queue)) => {
                        let tex = device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("probe-offscreen"),
                            size: wgpu::Extent3d {
                                width: 64,
                                height: 64,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format: wgpu::TextureFormat::Rgba8Unorm,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                            view_formats: &[],
                        });
                        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                        let mut encoder = device.create_command_encoder(
                            &wgpu::CommandEncoderDescriptor {
                                label: Some("probe-encoder"),
                            },
                        );
                        {
                            let _pass =
                                encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                    label: Some("probe-clear"),
                                    color_attachments: &[Some(
                                        wgpu::RenderPassColorAttachment {
                                            view: &view,
                                            resolve_target: None,
                                            depth_slice: None,
                                            ops: wgpu::Operations {
                                                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                                store: wgpu::StoreOp::Store,
                                            },
                                        },
                                    )],
                                    depth_stencil_attachment: None,
                                    timestamp_writes: None,
                                    occlusion_query_set: None,
                                    multiview_mask: None,
                                });
                        }
                        queue.submit([encoder.finish()]);
                        let _ = device.poll(wgpu::PollType::Wait {
                            submission_index: None,
                            timeout: None,
                        });
                        (
                            true,
                            Some(t1.elapsed().as_micros()),
                            None,
                            true,
                        )
                    }
                }
            }
        };

    GpuProbe {
        instance_created: true,
        adapters: adapter_names,
        fallback_adapter_found,
        device_created,
        offscreen_render_us,
        offscreen_error,
        probe_us: t0.elapsed().as_micros(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headless_probe_reports_honestly() {
        // 本机无头无 GPU：Instance 必须能建，adapter 预期为 0 个，
        // 离屏渲染必须明确记为“没跑成 + 原因”，不许编造帧时间。
        let probe = probe_headless();
        assert!(probe.instance_created);
        assert!(
            probe.offscreen_render_us.is_none() || probe.device_created,
            "offscreen time may only exist when a device was created"
        );
        if probe.adapters.is_empty() {
            assert!(!probe.fallback_adapter_found);
            assert!(!probe.device_created);
            assert!(probe.offscreen_render_us.is_none());
            assert!(probe.offscreen_error.is_some());
        }
    }

    #[test]
    fn window_attributes_are_pure_data() {
        let attrs = demo_window_attributes();
        assert_eq!(attrs.title, "DeepSim v1.5 — 10k demo");
    }
}
