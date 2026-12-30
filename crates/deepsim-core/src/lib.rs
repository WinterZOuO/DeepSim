//! DeepSim 模拟核心：SimWorld trait、SimRng、定点数（阶段 1 骨架；模块实现由后续 agent 交付）。

pub mod building;
pub mod city;
pub mod coords;
pub mod fixed {}
pub mod gate_stats;
pub mod genetics;
pub mod grid;
pub mod mind;
pub mod movement;
pub mod neighbour_grid;
pub mod obs;
pub mod perception;
pub mod reward;
pub mod rng;
pub mod town;
pub mod world;
