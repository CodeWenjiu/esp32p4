# ESPP4-A 开发约定

## 工程边界

- 使用 stable Rust、官方预编译目标 `riscv32imafc-unknown-none-elf` 和 `#![no_std]`，不依赖堆、ESP-IDF SDK 或 FreeRTOS。`esp-bootloader-esp-idf` 仅提供应用描述符。
- 工作区成员为 `firmware` 和 `crates/*`，默认成员是 `firmware`。新库放在 `crates/<name>/`，依赖显式声明。不为尚未实现的功能建立空 crate、占位驱动或引入执行器。
- `firmware/` 负责启动和应用策略。单项硬件验证写在 `firmware/examples/`，不要用 Cargo feature 切换应用行为。`esp-hal/unstable` 用于访问 SDMMC API，不要求 nightly。
- `crates/espp4-a/` 是板级支持包（BSP），负责引脚映射、外设所有权和硬件适配。`crates/wireless/` 等协议库应独立于 HAL 和具体引脚，可在主机测试。优先复用现有依赖。

## API 和资源生命周期

- 入口调用一次 `esp_hal::init(Default::default())`，再用 `Board::new(peripherals)` 接管外设。板级构造安装 UART 日志、配置 BOOT，不启动无线模块。
- 主构造函数用 `Type::new(...)`，系统级或内部硬件初始化用 `init()`。通过所有权和 RAII 管理资源，避免可变全局硬件状态。配置优先用 `Config` 和 `Default`。
- 耗时外设在首次使用时初始化；确有多个操作共享此逻辑时，在驱动内部使用私有 `ensure_initialized()`。已知必须尽早进入安全电平的输出不要延后配置。
- `take()` 表示独占获取单例，`probe()` 表示探测，`connect()` 表示建立连接，布尔查询用 `is_*()`。可恢复错误返回 `Result<T, Error>`，不要在驱动层随意 `unwrap()`。

## 硬件与安全

- [SmartArduino ESPP4-A](https://github.com/SmartArduino/ESPP4-A)：16 MB Flash，BOOT 为 GPIO35，低电平有效。`UART-DEBUG` 通过 CH340X 连接 UART0（GPIO37/38，115200），用 `espflash` 和匹配的 ELF 解码 `defmt`，不用 probe-rs。
- 无线芯片使用 SDMMC Slot 1（D0–D3：GPIO14–17，CLK：GPIO18，CMD：GPIO19），与 TF 卡 Slot 0 共享 SDHOST。不要让两个驱动同时独占控制器。GPIO54 的复位极性和时序未确认，不要主动驱动。
- SDIO 枚举不等于 Wi-Fi 连接。未确认芯片和协议前，不猜测私有寄存器，不修改厂商二进制或绕过授权。禁止写入 eFuse `BLOCK_KEY5`。
- `cargo run` 和 `cargo run --example ...` **会烧录设备**，未经用户明确许可不要执行。烧录前用 `espflash board-info` 确认芯片 revision ≥ v3.0（不是板卡丝印版本），提醒备份原固件和数据，默认分区布局可能与厂商不同。

## 本地验证

在仓库根目录用 `nix develop` 或 direnv 加载环境。默认目标是裸机，协议测试必须显式选择主机目标：

```sh
cargo fmt --all -- --check
cargo build --workspace --locked
cargo build --example sdio_probe --locked
cargo build --release --locked --bin firmware --example sdio_probe
cargo clippy --workspace --bins --lib --examples --locked -- -D warnings
cargo test --locked -p wireless --target host-tuple
```

涉及其他示例或协议库时，替换相应名称。区分编译、主机测试和实板验证，不把前两者当作硬件已验证。
