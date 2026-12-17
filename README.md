# ESPP4-A · 裸机 Rust

SmartArduino ESPP4-A DevKit v1.1，ESP32-P4，16 MB Flash。使用 stable Rust 的预编译目标 `riscv32imafc-unknown-none-elf`、`#![no_std]` 和 `esp-hal`。不需要 ESP-IDF SDK、FreeRTOS、C 交叉编译器或 nightly `build-std`。

## 构建与烧录

在 x86_64 Linux 上启用 Nix flakes，进入项目根目录后执行 `nix develop`，或通过 `direnv allow` 自动加载。

```sh
cargo build --workspace --locked
cargo build --release --locked
```

**先确认芯片修订版。** [esp-hal 的 P4 支持](https://github.com/esp-rs/esp-hal/blob/esp-hal-v1.3.0/esp-metadata/devices/esp32p4/soc.toml)要求芯片 revision ≥ v3.0，开发板丝印 v1.1 不是芯片版本。将数据线接到 `UART-DEBUG`（CH340X），运行：

```sh
espflash board-info
```

若芯片版本低于 v3.0，不要强制烧录。`cargo run` 会用 espflash 自带的二级引导程序及默认分区表替换原镜像；布局与厂商 `wifi_cmd` 示例不同，请先备份需要保留的固件和数据。

```sh
cargo run
```

默认监视 UART0（115200）并解码 `defmt`。按下、松开 BOOT 应看到 `BOOT: pressed`、`BOOT: released`。可用 `ESPFLASH_PORT=/dev/ttyUSB0 cargo run` 选择实际串口，或用 `DEFMT_LOG=debug cargo run` 调整编译期日志级别。

仅查看日志时，指定与板上程序匹配的 ELF（发布版把 `debug` 换成 `release`）：

```sh
espflash monitor --log-format defmt --elf target/riscv32imafc-unknown-none-elf/debug/firmware
```

## 工程边界

工作区通过 `crates/*` 自动收录一级子目录中的 crate。新增 crate 无需逐个修改 `members`，依赖关系仍需显式声明。默认成员是 `firmware`。

- `firmware/`：裸机入口、panic 处理和按键事件。`esp-bootloader-esp-idf` 仅用于生成兼容标准启动镜像的应用描述符，不构建或链接 ESP-IDF SDK。
- `crates/espp4-a/`：板级初始化与外设所有权。`BootButton` 封装 GPIO35 的低电平有效逻辑；`console` 将 GPIO37/38 上的 UART0 接到 `esp-log`，无需堆分配。
- `crates/wireless/`：独立的 `no_std` 无线协议逻辑，无第三方依赖，不持有 GPIO，不分配堆内存。

主固件和示例都在入口初始化芯片，再把外设所有权交给 BSP：

```rust
use espp4_a::Board;

let peripherals = esp_hal::init(Default::default());
let board = Board::new(peripherals);
```

`Board::new` 安装串口日志并配置 BOOT，保留共享的 `board.sdhost` 和 `board.wireless` 引脚，暂不初始化 SDMMC 或驱动无线复位脚。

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
