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

- `firmware/`：裸机入口、panic 处理和按键事件。`esp-bootloader-esp-idf` 仅用于生成兼容标准启动镜像的应用描述符，不构建或链接 ESP-IDF SDK。
- `crates/espp4-a/`：板级初始化与外设所有权。`BootButton` 封装 GPIO35 的低电平有效逻辑；`console` 将 GPIO37/38 上的 UART0 接到 `esp-log`，无需堆分配。
- `WirelessPins`：保留 SDMMC Slot 1 的 D0–D3（GPIO14–17）、CLK（18）、CMD（19）和复位（54），不操作无线芯片。TF 卡使用 Slot 0。后续在板级 crate 中组装外设，将协议和驱动放到独立 crate。

[厂商无线组件](https://github.com/SmartArduino/ESPP4-A/tree/main/components/p4_wireless)依赖 ESP-IDF、FreeRTOS 和 lwIP。当前工程不下载该组件，也不提供 Wi-Fi/BLE；裸机接入需要厂商提供可用的协议资料或兼容驱动。

`flake.lock` 固定当前 stable 工具链来源，`Cargo.lock` 固定 Rust 依赖。若以后初始化 Git，记得将两个锁文件纳入版本控制。板级引脚和原理图见 [SmartArduino/ESPP4-A](https://github.com/SmartArduino/ESPP4-A)。
