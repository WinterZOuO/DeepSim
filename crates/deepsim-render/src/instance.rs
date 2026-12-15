//! 32 B 实例数据（蓝图 §7.2：pos 12 + rot_y 4 + scale 4 + tint 4 + state 4 + pad 4）。
//!
//! 布局是 GPU 上传格式的一部分，`#[repr(C)]` + 字段偏移断言锁定；
//! 改字段顺序即改 WGSL 侧 `InstanceInput`，须同步改 shader（阶段 2
//! 尚无 shader 文件，布局先由本模块的字节级测试锁定）。
//!
//! `tint` 为打包 RGBA8（`0xRRGGBBAA`，小端字节序写入缓冲）；
//! `state` 为 `AiStateKind` 的 u8 值（低 8 位，其余位保留为 0）；
//! `pad` 恒为 0，保留给未来字段（法线朝向 / 动画帧等）。

/// 一个实例 = 32 B（`size_of::<InstanceData>() == 32`，见测试）。
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct InstanceData {
    /// 世界位置（x, y, z），12 B。2D 模拟里 z 恒为 0.0。
    pub pos: [f32; 3],
    /// 绕 Y 轴旋转角（弧度），4 B。
    pub rot_y: f32,
    /// 均匀缩放，4 B。
    pub scale: f32,
    /// 打包 tint（RGBA8，`0xRRGGBBAA`），4 B。
    pub tint: u32,
    /// AI 状态（`AiStateKind` 的 u8 值），4 B。
    pub state: u32,
    /// 保留，必须为 0，4 B。
    pub pad: u32,
}

impl InstanceData {
    /// 实例字节数（蓝图 §7.2：32 B）。
    pub const SIZE: usize = 32;

    /// 小端字节序展开（`Queue::write_buffer` 的输入格式）。
    /// 不用 bytemuck：本 crate 不引额外依赖，手动拼字节并以测试锁定。
    pub fn as_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, v) in self.pos.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
        }
        out[12..16].copy_from_slice(&self.rot_y.to_le_bytes());
        out[16..20].copy_from_slice(&self.scale.to_le_bytes());
        out[20..24].copy_from_slice(&self.tint.to_le_bytes());
        out[24..28].copy_from_slice(&self.state.to_le_bytes());
        out[28..32].copy_from_slice(&self.pad.to_le_bytes());
        out
    }

    /// 一批实例拼成一块上传字节（`instances.len() * 32` B）。
    pub fn bytes_of(instances: &[InstanceData]) -> Vec<u8> {
        let mut out = Vec::with_capacity(instances.len() * Self::SIZE);
        for inst in instances {
            out.extend_from_slice(&inst.as_bytes());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_is_32_bytes_with_blueprint_layout() {
        // 蓝图 §7.2：pos 12 + rot_y 4 + scale 4 + tint 4 + state 4 + pad 4。
        assert_eq!(size_of::<InstanceData>(), 32);
        assert_eq!(align_of::<InstanceData>(), 4);
        assert_eq!(std::mem::offset_of!(InstanceData, pos), 0);
        assert_eq!(std::mem::offset_of!(InstanceData, rot_y), 12);
        assert_eq!(std::mem::offset_of!(InstanceData, scale), 16);
        assert_eq!(std::mem::offset_of!(InstanceData, tint), 20);
        assert_eq!(std::mem::offset_of!(InstanceData, state), 24);
        assert_eq!(std::mem::offset_of!(InstanceData, pad), 28);
    }

    #[test]
    fn as_bytes_is_little_endian_and_roundtrips() {
        let inst = InstanceData {
            pos: [1.0, 2.0, 0.0],
            rot_y: 0.5,
            scale: 2.0,
            tint: 0x1122_3344,
            state: 1,
            pad: 0,
        };
        let b = inst.as_bytes();
        assert_eq!(b.len(), 32);
        // 1.0f32 = 0x3F800000，小端 00 00 80 3F。
        assert_eq!(&b[0..4], &[0x00, 0x00, 0x80, 0x3F]);
        // 2.0f32 = 0x40000000，小端 00 00 00 40（pos.y 在字节 4..8）。
        assert_eq!(&b[4..8], &[0x00, 0x00, 0x00, 0x40]);
        // tint 原样小端。
        assert_eq!(&b[20..24], &[0x44, 0x33, 0x22, 0x11]);
        // state = 1。
        assert_eq!(&b[24..28], &[0x01, 0x00, 0x00, 0x00]);
        assert_eq!(&b[28..32], &[0x00, 0x00, 0x00, 0x00]);
        // 批量拼装长度 = n × 32。
        assert_eq!(InstanceData::bytes_of(&[inst, inst]).len(), 64);
        assert_eq!(InstanceData::bytes_of(&[]).len(), 0);
    }
}
