# ESPP4-A · 裸机 Rust

SmartArduino ESPP4-A DevKit v1.1，ESP32-P4，16 MB Flash。使用 stable Rust 的预编译目标 `riscv32imafc-unknown-none-elf`、`#![no_std]` 和 `esp-hal`。不需要 ESP-IDF SDK、FreeRTOS、C 交叉编译器或 nightly `build-std`。

## 构建与烧录

在 x86_64 Linux 上启用 Nix flakes，进入项目根目录后执行 `nix develop`，或通过 `direnv allow` 自动加载。

开发 shell 不再提供独立的 `espflash` CLI；`cargo` 默认 runner 所用的 `p4flash` 仍链接 espflash Rust 库。需要原版 `espflash` 命令时，按需通过 `nix shell nixpkgs#espflash -c espflash ...` 运行（首次可能下载）。

在根目录执行 `cargo build` 默认只构建 `firmware` 及其依赖。用 `--workspace` 构建全部裸机代码时，需要排除主机工具：

```sh
cargo build --workspace --exclude p4flash --locked
cargo build --release --locked
```

**先确认芯片修订版。** [esp-hal 的 P4 支持](https://github.com/esp-rs/esp-hal/blob/esp-hal-v1.3.0/esp-metadata/devices/esp32p4/soc.toml)要求芯片 revision ≥ v3.0，开发板丝印 v1.1 不是芯片版本。将数据线接到 `UART-DEBUG`（CH340X），按需运行（首次可能下载，且该命令会复位设备）：

```sh
nix shell nixpkgs#espflash -c espflash board-info
```

若芯片版本低于 v3.0，不要强制烧录。默认烧录流程使用 `p4flash`，仅更新已初始化开发板上 `0x10000` 处的 factory 应用，不安装引导程序，也不写分区表；它会比对现有分区表，但不验证已有引导程序，不支持安全启动、安全下载或 Flash 加密。请先备份需要保留的固件和数据，并确认板子使用兼容引导程序与 16 MiB 的 espflash 默认分区布局。

默认 RISC-V runner 是 `cargo p4flash flash`。`cargo run`（包括 `--release` 和示例）会自动以主机目标的 release 配置构建 `p4flash`，再把构建出的 ELF 传给工具；工具通过芯片 ROM 串口更新并校验应用，默认以 921600 波特率传输，随后复位并以 115200 监视 UART0、解码 `defmt`。按下、松开 BOOT 应看到 `BOOT: pressed`、`BOOT: released`。

```sh
cargo run
```

未指定 `--port` 且未设置 `ESPFLASH_PORT` 时，仅当系统只有一个 USB 串口且其 VID:PID 为 `1a86:7523`（CH340X）才自动选用；其他情况请显式指定 `UART-DEBUG`，例如 `ESPFLASH_PORT=/dev/ttyUSB0 cargo run` 或 `cargo run --example async_probe -- --port /dev/ttyUSB0`。串口传输不稳定时可用 `ESPFLASH_BAUD=460800 cargo run` 临时降速，也可用 `DEFMT_LOG=debug cargo run` 调整编译期日志级别。

排查启动耗时时，`p4flash` 在各阶段（连接、核对芯片与分区表、写入、校验、复位）输出以毫秒计的累计耗时；计时从工具开始运行起算，不包含 Cargo 构建时间。`cargo p4flash check` 只检查本地 ELF，不打开串口。单独运行 `espflash` 不读取 Cargo 的 `[env]`，可用 `nix shell nixpkgs#espflash -c espflash --skip-update-check list-ports` 只检查串口枚举。

仅查看日志时，指定与板上程序匹配的 ELF（发布版把 `debug` 换成 `release`）：

```sh
nix shell nixpkgs#espflash -c espflash monitor --log-format defmt --elf target/riscv32imafc-unknown-none-elf/debug/firmware
```

### 应用更新工具 `p4flash`

`p4flash` 会先比对应用 MD5，内容相同则跳过写入。若要分步检查和更新，以发布版 `async_probe` 为例，先构建示例：

```sh
cargo build --release --locked --example async_probe
```

检查本地 ELF，不打开串口。`cargo p4flash` 别名会自动选择主机目标并构建工具，无需单独编译：

```sh
cargo p4flash check target/riscv32imafc-unknown-none-elf/release/examples/async_probe
```

连接并校验芯片、Flash 与分区表，不写 Flash，但会复位设备（未指定端口时遵循上述自动选择规则）：

```sh
cargo p4flash probe target/riscv32imafc-unknown-none-elf/release/examples/async_probe --port /dev/ttyUSB0
```

写入应用并校验，随后复位；默认以 `defmt` 格式监视 UART0，可用 `--no-monitor` 仅烧录和复位。也可用 `ESPFLASH_PORT` 指定串口：

```sh
cargo p4flash flash target/riscv32imafc-unknown-none-elf/release/examples/async_probe --port /dev/ttyUSB0
```

这块 P4 上的 `espflash` 4.7.0 曾在 `--no-stub` 写入校验通过后报告 `FlashEnd` 错误。`p4flash` 复用 espflash 库的 ROM 传输和 `defmt` 监视器，校验成功后直接硬件复位，不发 `FLASH_END`（[上游修复](https://github.com/esp-rs/espflash/pull/1119)）。此流程仍待 P4 实板验证。

首次部署（空白板或引导程序、分区表不兼容）或需要回退时，按需使用带 stub 的原版 espflash 命令（首次可能下载），并先确认芯片版本、备份原固件和数据。**这可能重写引导程序和分区表**：

```sh
nix shell nixpkgs#espflash -c espflash flash --chip esp32p4 --min-chip-rev 3.0 --flash-size 16mb --monitor --log-format defmt target/riscv32imafc-unknown-none-elf/release/examples/async_probe
```

## 工程边界

所有包共享根工作区的 `Cargo.lock` 和 `target/`。`crates/*` 和 `tools/*` 自动收录新增的库和主机工具，各包仍需显式声明依赖。

- `firmware/`：裸机入口、panic 处理和按键事件。`esp-bootloader-esp-idf` 仅用于生成兼容标准启动镜像的应用描述符，不构建或链接 ESP-IDF SDK。
- `crates/espp4-a/`：板级初始化与外设所有权。`BootButton` 封装 GPIO35 的低电平有效逻辑；`console` 将 GPIO37/38 上的 UART0 接到 `esp-log`，无需堆分配。
- `crates/wireless/`：独立的 `no_std` 无线协议逻辑，无第三方依赖，不持有 GPIO，不分配堆内存。
- `tools/p4flash/`：主机端应用更新工具，不是固件依赖。可用 `cargo build --release --locked -p p4flash --target host-tuple` 单独构建。

主固件和示例都在入口初始化芯片，再把外设所有权交给 BSP：

```rust
use espp4_a::Board;

let peripherals = esp_hal::init(Default::default());
let board = Board::new(peripherals);
```

`Board::new` 安装串口日志并配置 BOOT，保留共享的 `board.sdhost` 和 `board.wireless` 引脚，暂不初始化 SDMMC 或驱动无线复位脚。

## 独立示例：验证异步唤醒

`firmware/examples/async_probe.rs` 在单核上运行独立的 Embassy 执行器。`Board::new` 保留 `TIMG0` 和 `FROM_CPU_INTR2`，仅示例使用它们。Timer 0 每秒唤醒心跳任务，BOOT 任务通过 GPIO 电平中断等待按下或松开，再用 Timer 1 异步等待 30 ms 后复核电平。执行器是 `firmware` 的开发依赖，默认固件和 SDIO 示例仍同步运行，不启动 RTOS，也不需要堆或全局时间驱动。

`firmware/examples/async_probe/executor.rs` 用低优先级软件中断 SWI2 驱动 `embassy_executor::raw::Executor`。任务就绪时请求中断，处理函数先清除请求再调用 `poll()`，使执行期间的新唤醒仍可触发下一轮调度。主循环在临界区外调用 HAL 的 `wait_for_interrupt()`，即使中断在 `WFI` 前到达，任务也不依赖主循环再次检查队列。任务在中断上下文运行，每次轮询应尽快返回，不要直接执行阻塞式 SDIO 探测或长时间计算。

只编译：

```sh
cargo build --locked --example async_probe
```

**实板验证会烧录设备**。按上文确认芯片版本并备份后，运行 `cargo run --locked --example async_probe`。检查 `UART-DEBUG` 日志：

1. 出现 `ASYNC: ready (SWI2 + WFI)` 后，不按键也应每秒收到递增的 `ASYNC: heartbeat`。`idle_returns` 是本次与上次心跳之间等待函数返回的次数。首条可能为 0，空闲时后续应维持较小的值；若持续很大，检查是否有频繁中断或等待函数立即返回。该计数不是功耗测量。
2. 在两次心跳之间按下 BOOT 并保持几秒，再松开。应各出现一次 `BOOT: pressed` 和 `BOOT: released`，长按期间心跳不中断，按键事件不应等到下一次心跳才出现。

在 P4 v3.2 上，`platform-riscv32` 版本只输出了启动日志。切换到 `platform-spin` 后，实板上观察到连续心跳和 BOOT 按下、松开事件。通用 RISC-V 后端在临界区内执行 `WFI`，而此目标的 `esp-sync` 会在临界区提高 CLIC 的中断阈值。这是原版卡住的可能原因；上述 SWI2 方案避免了这条路径，仍需单独实板验证。

## 无线模块

BSP 的 `WirelessPins` 保留 SDMMC Slot 1 的 D0–D3（GPIO14–17）、CLK（18）、CMD（19）和复位（54）。TF 卡使用 Slot 0。默认固件不操作无线芯片。

### 独立示例：探测无线芯片的 SDIO 标识

在确认板型与芯片版本、备份需要保留的数据后，用 `UART-DEBUG` 串口运行：

```sh
cargo run --example sdio_probe
```

此命令会烧录 `firmware/examples/sdio_probe.rs`。只编译时使用 `cargo build --example sdio_probe`。示例启动时探测一次，成功或失败后均继续监听 BOOT 按键。单独监视示例时，使用 `target/riscv32imafc-unknown-none-elf/debug/examples/sdio_probe` 作为 ELF。

`cargo run` 仍运行 `firmware/src/main.rs`，无需切换 feature。示例调用 `espp4_a::sdio::probe(board.sdhost, board.wireless)` 时才初始化 SDMMC 并枚举设备。`esp-hal/unstable` 仅用于提供 SDMMC API，工具链仍是 stable Rust。

`crates/espp4-a/src/sdio.rs` 按[厂商的 Slot 1 接线](https://github.com/SmartArduino/ESPP4-A/tree/main/components/p4_wireless)配置四根数据线，在 400 kHz、1 位模式下发送初始化时钟。`wireless::sdio::probe` 依次用 CMD0、CMD5、CMD3、CMD7 完成空闲、3.3 V 工作电压协商、获取相对地址和选卡，再用 CMD52 只读 Function 0。不会切换到高速或四位传输，也不会加载无线固件。此诊断独占共享 SDHOST，不应与 TF 卡驱动同时初始化。

查看串口中 `SDIO:` 开头的行：`OCR`、`RCA`、`functions` 反映枚举结果，`manufacturer` / `product` 是设备上报的十六进制 ID，不一定能唯一确定芯片型号。`no MANFID` 表示公共 CIS 没有该元组。若 `Cmd5` 超时，先彻底断电后重试；公开资料未注明 GPIO54 复位极性及保持时间，因此不会主动驱动该脚。超时不能证明模组没有无线芯片。

### 协议与测试

- `wireless::sdio::read_card_id`：由板级驱动完成 SDIO 枚举、选卡后，传入 Function 0 单字节读取函数（CMD52，含超时及 R5 检查）。从公共 CIS 的 MANFID 元组读取厂商 ID 和产品 ID；`Ok(None)` 表示正常结束但没有该元组。最多检查 256 个元组，不访问私有寄存器。
- `wireless::station::State`：用 `on_event` 按顺序处理 STA 事件。连接请求已提交、已关联、已取得 IPv4 地址是三个不同阶段；`Online` 只表示已有 IPv4 地址，不保证外网可达。凭据、超时和重连策略由调用方决定。

主机测试不需要开发板：

```sh
cargo test --locked -p wireless --target host-tuple
```

[厂商无线组件](https://github.com/SmartArduino/ESPP4-A/tree/main/components/p4_wireless)依赖 ESP-IDF、FreeRTOS 和 lwIP。SDIO 枚举不能替代该驱动；目前没有加载无线固件或实现厂商私有协议，不能直接连接 Wi-Fi/BLE。板级引脚和原理图见 [SmartArduino/ESPP4-A](https://github.com/SmartArduino/ESPP4-A)。
