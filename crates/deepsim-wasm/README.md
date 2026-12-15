# DeepSim WASM Host（阶段 2 模块 3，蓝图 §6）

- 双轨：WIT 控制面（`deepsim:sim@0.2.0`，Wasmtime =48.0.11）+
  Core Module 数据面（Header 128 B、Path A 静态 Arena）。
- WIT 与 snapshot-core 逻辑继承自阶段 0 S0-3（`stage0/s03-wasm`），
  未从零重写；Guest 在阶段 2 树内重建，产物随树提交在 `components/`。

## 依赖 pin

wasmtime =48.0.11（蓝图首选 LTS；不用 51.0.1 混用）+
wasmtime-wasi =48.0.11（仅测试 Guest 的最小 WASI）+
wit-bindgen =0.64.1（Guest 绑定）+ anyhow =1.0.103。

## 组件（随树提交）

| 文件 | 来源 | 用途 |
|---|---|---|
| `components/deepsim-guest-128k.component.wasm` | `deepsim-wasm-guest`（默认 feature），`wasm32-wasip2` release | WIT 控制面 + 128 KiB 快照拉取测试（9 次调用，校验和 `0x76285bb8`） |
| `components/deepsim-guest-100k.component.wasm` | `deepsim-wasm-guest --features snap-100k`，`wasm32-wasip2` release | 100 KiB 快照拉取测试（8 次调用，校验和 `0x57458f51`） |
| `components/deepsim-core-guest.wasm` | `deepsim-wasm-guest-core`，`wasm32-unknown-unknown` release | Core Module 数据面往返测试（10k 实体，≤2.5 ms） |

## 重建步骤

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cd ~/workspace/deepsim-v1.5/stage2

# WIT 双侧绑定编译检查（Guest wit-bindgen + Host bindgen!）
cargo check --locked --offline -p deepsim-wasm-guest --target wasm32-wasip2
cargo check --locked --offline -p deepsim-wasm

# 构建两个 Component 变体（注意：两档共用同一输出文件名，
# 必须先拷 128k 再建 100k，否则后者覆盖前者）
cargo build --release --locked --offline -p deepsim-wasm-guest --target wasm32-wasip2
cp target/wasm32-wasip2/release/deepsim_wasm_guest.wasm \
   crates/deepsim-wasm/components/deepsim-guest-128k.component.wasm
cargo build --release --locked --offline -p deepsim-wasm-guest --features snap-100k --target wasm32-wasip2
cp target/wasm32-wasip2/release/deepsim_wasm_guest.wasm \
   crates/deepsim-wasm/components/deepsim-guest-100k.component.wasm

# 构建 Core Module Guest（零导入，Host 以空导入表实例化）
cargo build --release --locked --offline -p deepsim-wasm-guest-core --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/deepsim_wasm_guest_core.wasm \
   crates/deepsim-wasm/components/deepsim-core-guest.wasm

# 校验（wasm-tools 1.264.0，见 stage0/s03-wasm/tools/wasm-tools）
~/workspace/deepsim-v1.5/stage0/s03-wasm/tools/wasm-tools validate \
  crates/deepsim-wasm/components/deepsim-guest-128k.component.wasm
~/workspace/deepsim-v1.5/stage0/s03-wasm/tools/wasm-tools validate \
  crates/deepsim-wasm/components/deepsim-guest-100k.component.wasm
~/workspace/deepsim-v1.5/stage0/s03-wasm/tools/wasm-tools validate \
  crates/deepsim-wasm/components/deepsim-core-guest.wasm

# 测试
cargo test --locked --offline -p deepsim-wasm -- --nocapture
```

## 已知事项

- `wasm32-wasip2` 的 rust-std 已在磁盘上，但 rustup 的 manifest 未登记
  该 target（`rustup target add wasm32-wasip2` 会报冲突并回滚）；
  `cargo check/build --target wasm32-wasip2` 仍可直接用（stage0 同款情况）。
- Guest 产物已是 Component（二进制魔数 `00 61 73 6d 0d 00 01 00`），
  无需再跑 `wasm-tools component new`（S0-3 偏差说明第 1 条）。
- 测试 Guest 链接 std，因而导入 WASI（Host 用 wasmtime-wasi 提供最小
  WASI，无预开目录、无网络）；生产插件加载仍须按方向 2 §6.4 做导入表
  白名单校验，本模块不覆盖（S0-3 偏差说明第 3 条）。
- Path B（`memory.grow` 动态扩容）只作实验（`arena.rs` 的
  `experimental_grow_memory` + `roundtrip.rs` 的 `core_module_path_b_is_experiment_only`），
  不进默认路径；默认往返的 `CoreModule::grew()` 恒为 false。
