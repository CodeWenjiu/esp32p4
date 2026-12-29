# ESPP4-A 开发约定

## 工程边界

- 固件使用 stable Rust、官方预编译目标 `riscv32imafc-unknown-none-elf` 和 `#![no_std]`，不依赖 ESP-IDF SDK 或 FreeRTOS。`esp-bootloader-esp-idf` 仅提供应用描述符。
- 默认不依赖堆。仅 Slint UI 应用允许使用容量有上限的分配器；帧缓冲独立预留，BSP、执行器、网络及无线协议库保持无堆。
- 全仓库统一使用根 Cargo 工作区，共享 `Cargo.lock` 和 `target/`。成员为 `firmware/*`、`crates/*/*`（库）和 `tools/*`（主机工具）。除非有明确的独立发布或版本管理需求，不创建嵌套工作区。
- 板型由工作区成员包的 `package.metadata.board` 声明，不从目录名或 `default-members` 推断。单板兼容 `[package.metadata.board]`，多板用 `[[package.metadata.board]]`；一个板型可跨多个包，一个包也可声明多个板型，同一包不能重复声明同一板型。
- 各包显式声明依赖，不让固件依赖主机工具。不为尚未实现的功能建立空 crate、占位驱动或引入执行器。
- `firmware/*` 负责启动和应用策略，通过 `package.metadata.board` 声明板型、`targets` 可见子集、`aliases` 和可选 `default`。单项硬件验证写在该包的 `examples/`，跨板逻辑放在 `crates/support/firmware-common/`，不要用 Cargo feature 切换板卡或应用行为。`esp-hal/unstable` 用于访问 SDMMC API，不要求 nightly。
- 固件包内的纯逻辑与裸机入口按 Cargo 目标分离：可主机测试的平台无关逻辑放在同包的 `src/lib.rs`（纯 `#![no_std]`，裸机专属依赖放 `[target.'cfg(target_os = "none")'.dependencies]`，`[lib]` 设 `bench = false`、`doctest = false`，测试按需在 `#[cfg(test)]` 模块内写 `extern crate std;`）；`src/main.rs` 和 `examples/` 只承载裸机入口与硬件装配，固定 `#![no_std]`、`#![no_main]`，`[[bin]]` 显式设 `test = false`。不要在 `bin` 中用 `#![cfg_attr(not(test), ...)]` 或 `#[cfg(not(test))]` 裁剪模块来迁就主机测试。主机端对该类固件包执行测试和 clippy 时限定 `--lib --tests`（避免 Cargo 在主机上编译裸机 `examples/`）。
- 目标选择器为 `bin:<目标名>` 或 `example:<目标名>`；`targets` 缺省暴露包内全部可执行目标，显式给出时须为非空子集。`default` 缺省回落包的 `default-run`（`bin:<名称>`），否则无默认；整板最多一个默认，别名键不得重复、含 `:` 或使用保留名 `firmware`，默认和别名都必须指向对应贡献的可见目标，非空 `description` 不得冲突。
- 解析出的目标所属包决定 cargo `-p`，多包板型无需额外选包。不同包不得贡献同名可执行目标；同包跨板复用同一 ELF 仅在接线、BSP 假设和运行行为确实兼容时才安全。元数据格式与占位 TOML 示例见 `docs/board.md`。
- `async_probe` 在单核上验证独立 Embassy 执行器。任务调度放在 `firmware`，BSP 和协议库不依赖执行器。不要在协作式任务里直接调用阻塞式 SDIO 探测。
- `crates/bsp/board/` 统一板级支持（BSP）：按 `Model` 组合引脚、外设所有权和驱动，SmartArduino ESPP4-A 在 `src/smartarduino/`。只需通用能力或 P4 基础资源的库依赖 `crates/bsp/board-core/`，不依赖具体板型。`crates/connectivity/wireless/` 等协议库应独立于 HAL 和具体引脚，可在主机测试。优先复用现有依赖。

## API 和资源生命周期

- 入口调用一次 `esp_hal::init(Default::default())`，再用 `Board::<P4DevKit>::new(peripherals)` 接管外设。板级构造安装 UART 日志、配置 BOOT，不启动无线模块。
- 主构造函数用 `Type::new(...)`，系统级或内部硬件初始化用 `init()`。通过所有权和 RAII 管理资源，避免可变全局硬件状态。配置优先用 `Config` 和 `Default`。
- 耗时外设在首次使用时初始化；确有多个操作共享此逻辑时，在驱动内部使用私有 `ensure_initialized()`。已知必须尽早进入安全电平的输出不要延后配置。
- `take()` 表示独占获取单例，`probe()` 表示探测，`connect()` 表示建立连接，布尔查询用 `is_*()`。可恢复错误返回 `Result<T, Error>`，不要在驱动层随意 `unwrap()`。
- 操作本身不会失败时直接返回值；统一的可失败 trait 中，不会返回错误的实现用 `type Error = !`，不要用 `()` 表示不可能失败。传输不会失败不等于协议不会报错。
- 立即计算、状态查询和非阻塞状态转换保持同步；等待外部 I/O 默认提供异步接口且不加 `_async` 后缀。`try_` 表示不等待、立即返回；确有需求才提供 `blocking_` 诊断或启动适配，不在协作任务中使用。
- 同步与异步接口共享同一协议核心：按能力定义最小 trait 注入 I/O，时钟、等待策略与执行器解耦；不引入万能 trait、不重复实现、不在库内 `block_on`。双入口测试须验证行为等价并覆盖真实 `Pending`。

## 硬件与安全

- [SmartArduino ESPP4-A](https://github.com/SmartArduino/ESPP4-A)：16 MB Flash，BOOT 为 GPIO35，低电平有效。`UART-DEBUG` 通过 CH340X 连接 UART0（GPIO37/38，115200），用 `just p4 monitor` 和匹配的 ELF 解码 `defmt`，不用 probe-rs。独立的 `espflash` CLI 按需通过 `nix shell nixpkgs#espflash` 获取。
- 无线芯片使用 SDMMC Slot 1（D0–D3：GPIO14–17，CLK：GPIO18，CMD：GPIO19），与 TF 卡 Slot 0 共享 SDHOST。不要让两个驱动同时独占控制器。GPIO54 的复位极性和时序未确认，不要主动驱动。
- SDIO 枚举不等于 Wi-Fi 连接。未确认芯片和协议前，不猜测私有寄存器，不修改厂商二进制或绕过授权。禁止写入 eFuse `BLOCK_KEY5`。
- 裸机 `cargo run`（含示例）的 runner 是 `just p4 check --elf`，只检查镜像，不烧录。烧录须显式使用 `just p4 flash` 或 `just p4 run`。不设全仓库统一的芯片版本门槛。烧录前确认目标固件与实际芯片兼容，提醒备份原固件和数据。`p4` 只更新已部署兼容引导程序和默认分区表的板卡，不负责首次部署；默认分区布局可能与厂商不同。
- `just build`、`just check` 只面向全工程。内部主机工具 `tools/p4` 统一通过 `just p4 <子命令>` 调用，不为各子命令新增 recipe。`just p4 check <板型> [应用]` 检查本地镜像；`just p4 devices` 默认只枚举。会复位设备的操作（含 `probe`、`wifi`、`net`、`ble`、`ble-virtual`、`coprocessor`、`sdio`、`devices --identify`）及更新应用的 `flash`、`run` 均须用户明确许可。

## 本地验证

在仓库根目录用 `nix develop` 或 direnv 加载环境。默认目标是裸机，使用 `--workspace` 构建裸机代码时排除主机工具；主机工具和协议测试显式选择 `--target host-tuple`：

```sh
cargo fmt --all -- --check
cargo build --workspace --exclude p4 --locked
cargo build --examples --locked
cargo build --release --locked --bins --examples
cargo clippy --workspace --exclude p4 --bins --lib --examples --locked -- -D warnings
cargo build --release --locked -p p4 --target host-tuple
cargo test --locked -p board -p board-core -p network -p wireless -p p4 --target host-tuple
cargo clippy --locked -p p4 --target host-tuple --all-targets -- -D warnings
```

涉及其他示例或协议库时，替换相应名称。区分编译、主机测试和实板验证，不把前两者当作硬件已验证。
