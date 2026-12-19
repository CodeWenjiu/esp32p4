# ESP32-P4 板级资源

当前有一个实板实现 [`espp4_a::Board`](../crates/espp4-a/src/lib.rs)，由[固件入口](../firmware/espp4-a/src/main.rs)直接构造；第二块板的接线和 ESP32-C6 固件协议尚待确认。固件包只依赖对应硬件所需的 BSP 与共享库。

`just boards` 从 Cargo 元数据列出可选板型、描述和贡献包。`just build espp4-a` 构建默认程序，`just check espp4-a wifi` 构建并检查无线示例，不打开串口。`just flash espp4-a wifi` 会更新应用：板名选择镜像，串口自动选择并校验[本机设备绑定](../README.md#物理设备与本机绑定)，无法自动选择时用 `--port` 或 `ESPFLASH_PORT` 指定；烧录前须[确认版本并备份](../README.md#安全前置确认版本备份和分区兼容)。

## 板型与应用声明

板型由工作区成员包的 Cargo 元数据声明，不从 `firmware/` 目录名或 `default-members` 推断；没有 `package.metadata.board` 的成员包不会进入板型清单。

- 单板继续使用 `[package.metadata.board]` 表；一个包声明多个板型时使用 `[[package.metadata.board]]` 表数组。板型按 `name` 合并：一个板型可跨多个包，一个包也可贡献多个板型；同一包不能重复声明同一板型。
- 可执行目标来自包内 `bin` 和 `example`（`crate_types` 含 `bin`）。`targets` 可选，缺省暴露该包全部可执行目标；显式给出时必须是非空子集，选择器写作 `bin:<目标名>` 或 `example:<目标名>`。
- `default` 可选，缺省回落到包的 Cargo `default-run`（即 `bin:<名称>`），两者都没有则无默认。整个板型最多有一个有效默认应用，各包非空 `description` 不得互相冲突。`default` 和别名都必须指向对应贡献的可见目标。
- `aliases` 的值必须是对应贡献可见的 `bin:<目标名>` 或 `example:<目标名>`；键在整块板内唯一，不能是保留名 `firmware` 或包含 `:`。解析应用时，`firmware` 选择板默认；否则带 `:` 的选择器先精确匹配；无 `:` 时先查 `aliases`，未命中再按 `example:<选择器>` 解析。若最终是 `example:` 形式且未命中，还会尝试补成 `example:<板名>-<名称>`，因此目标名的 `<板名>-` 前缀可省略。
- 命令解析出应用后，以其所属包决定 cargo `-p`，因此多包板型无需额外选包。不同包不能贡献同名可执行目标（即使分属不同板型）；同一包的同一目标可被多个板型复用，但仅在该 ELF 的接线、BSP 外设/引脚假设、协议和运行行为对目标板都确实兼容时才安全，否则应拆分或改用不同目标名。

`just boards` 显示合并后的板型和包清单；主机工具（crate `p4`）由 `just` 直接调用，读取同一份元数据并通过 `cargo build --message-format=json-render-diagnostics` 定位 ELF。在 `firmware/*` 下新增包或在现有包新增目标并声明元数据后，无需修改 `justfile` 或脚本。`just build` 和 `just check` 不带参数时仍是工程级命令；带板名时交给主机工具解析和检查，如 `just build espp4-a [应用]`、`just check espp4-a [应用]`；`just check --elf PATH` 可直接检查本地镜像。

以下 TOML 仅为元数据格式示意，名称和目标均为占位，不代表已经支持第二块板；真实板卡仍须先完成硬件确认与 BSP。

附加包向已有板型贡献应用（假设该包有对应 `placeholder-board-extra` 示例目标；不设 `default-run` 且不写 `default`，因而不贡献默认应用）：

```toml
[package.metadata.board]
name = "placeholder-board"
targets = ["example:placeholder-board-extra"]

[package.metadata.board.aliases]
extra = "example:placeholder-board-extra"
```

一个包声明多个板型，并按板暴露不同可见子集：

```toml
[[package.metadata.board]]
name = "placeholder-a"
description = "占位板型 A（未验证）"
default = "example:placeholder-a-boot"
targets = ["example:placeholder-a-boot", "example:shared-probe"]
aliases = { wifi = "example:placeholder-a-boot" }

[[package.metadata.board]]
name = "placeholder-b"
description = "占位板型 B（未验证）"
default = "example:placeholder-b-boot"
targets = ["example:placeholder-b-boot", "example:shared-probe"]
aliases = { wifi = "example:placeholder-b-boot" }
```

上面的 `shared-probe` 演示同一包跨板复用同一 ELF；只有两板接线和外设假设兼容时才可这样声明。

## 取用资源

入口调用一次 `esp_hal::init(Default::default())`，把外设所有权交给具体 BSP 的 `Board::new`。[`Board::into_parts`](../crates/board/src/lib.rs) 消费整板，各字段可以分别移交给任务。只用按钮或指示灯的函数直接接收 `impl Button` 或 `impl Led` 即可。

```rust
use espp4_a::Board;
use espp4_board::{Board as _, Button, Io, Led};

let mut parts = Board::new(esp_hal::init(Default::default())).into_parts();
if let Some(led) = &mut parts.led {
    led.set(parts.boot.is_pressed());
}
let pin = parts.io.take(0);
```

| 字段 | 用法 | ESPP4-A DevKit v1.1 |
| --- | --- | --- |
| `boot` | `is_pressed()`、`wait_for_press().await`、`wait_for_release().await`，消抖由调用方负责 | GPIO35，上拉，低电平有效 |
| `led` | `Option`，`set(true)` 表示亮 | `None`，绿色 LED1 直接接 3.3 V 电源 |
| `debug_rx` | `Console::try_read` 立即读取可用字节 | UART0 RX，TX 已移交给 `esp-log` |
| `io` | 按逻辑编号独占取走未配置的引脚 | JP2 排针，见下表 |
| `runtime` | 移交给 `runtime::run` 或 `runtime::run_with_idle_hook` | SWI2 和 TIMG0 |
| `entropy` | `fill` 一次填充多个缓冲区，返回前关闭本次启用的熵源 | RNG 和 ADC1 |
| `network` | 交给对应 BSP 的驱动，启动和关联按需进行 | `WirelessParts` 独占 SDHOST 和 Slot 1 接线 |
| `onboard` | BSP 的[专用资源组](../crates/espp4-a/src/onboard.rs) | PSRAM、显示（含 GPIO47 的 TDDI 触摸复位 `touch_reset`，保持高电平）、触摸（I2C1，SDA49/SCL48，GPIO50 中断脚保留未配置）、摄像头控制、音频、TF 卡引脚和 USB HS |

## ESPP4-A 的 IO 与共享资源

`io.take(n)` 使用从 0 开始的逻辑编号。调用成功后得到 `AnyPin`，重复取用或越界会返回 `None`。跨板应用可沿用逻辑编号，外部接线需按各自 BSP 的表调整。

| 逻辑 IO | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPIO | 0 | 1 | 6 | 7 | 8 | 12 | 13 | 20 | 22 | 23 | 51 | 52 |
| JP2 脚位 | 50 | 49 | 44 | 43 | 42 | 38 | 37 | 36 | 34 | 33 | 9 | 8 |

映射依据为[开发板介绍](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/docs/02_开发板介绍.md)和[原理图](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/hardware/ESP32-P4_DevKit_v1.1.pdf)。通用排针集合避开板载功能、外部 JTAG 与启动配置相关引脚。GPIO53 的唤醒用途存在资料差异，GPIO54 的复位极性和时序未确认，两者都不主动驱动。详见[无线硬件资料](wireless.md#硬件事实与来源)。

- TF 卡 Slot 0 和无线 Slot 1 共用唯一的 SDHOST。`parts.onboard.sd_card.with_host(parts.network)` 将控制器交给 TF 卡，消耗同一个 `WirelessParts`，此后无法再用它构造 `WirelessHost`。
- [板商配置](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/components/espp4_a_boards/esp32_p4_devkit/board_devices.yaml)中显示和触摸共用 ST7102，触控使用与 ST7123 兼容的协议，参见 [Espressif ESP LCD Touch ST7123 1.0.2 说明](https://components.espressif.com/components/espressif/esp_lcd_touch_st7123/versions/1.0.2/readme)。`onboard.display.touch_reset` 接管 GPIO47（TDDI 触摸复位，显示会话期间保持高电平），`onboard.touch.into_controller()` 使用 I2C1（SDA49、SCL48），时钟 100 kHz，7 位地址 `0x55`。BSP 选用 [`touch::st7123::St7123`](../crates/touch/src/st7123.rs)，应用通过 [`touch::Controller::read()`](../crates/touch/src/lib.rs) 异步读取 `touch::Report`，无需解析芯片寄存器。触控按该组件示例定时轮询读取，不配置 GPIO50，也不依赖中断极性；坐标按面板原生 480×854 竖屏直接使用，不做镜像或交换。相机与显示共用 MIPI 供电。相机当前只提供控制引脚和 LP I2C，尚无 CSI 数据通路。
- [显示驱动](../crates/espp4-a/src/display/mod.rs)按板商的 4.96 寸屏配置使用 480×854 RGB565 竖屏、2 × 440 Mbps、目标像素时钟 36 MHz。`Panel::new` 独占 `onboard.psram`，为两帧预留 2 × 819840 字节（128 字节对齐），不使用堆。
  - `Panel::start` 复位并初始化面板，确认 VDMA 开始读帧后等待两次 VSYNC。第一次可能是已挂起的事件，第二次才能确认扫描仍在进行。此后才点亮背光，释放 `Display` 时先关闭背光。
  - `Display::next_frame` 等待上次切换完成才开放后缓冲，`Frame::commit` 提交换帧。不再绘制时，可用 `Display::wait_for_commit` 单独确认最后一次切换。
  - `Display::take_errors` 读取主机状态和桥接器欠载标志，只显式清除后者，不清除 HAL 的 VSYNC 标志。`CommitTimeout` 和 `VsyncTimeout` 都携带 `Option<ScanErrors>` 快照，见[显示验证](../README.md#验证-st7102-显示)。
- BSP 为显示分配 `VDMA_CH0`，为 I2S 音频分配 AHB `DMA_CH0`。这两项是软件选择。`onboard` 只移交资源，构造时不会启动外设或 DMA。

## 加入另一块 P4 板

1. 按板卡型号和版本核对原理图、调试接口、启动电平、Flash 布局和网络模块固件。主机工具仍按当前板的 16 MiB factory 布局检查，换板前需单独确认兼容性。
2. 在 `crates/` 加入该板 BSP，提供 `Board::new(Peripherals)`，实现 `espp4_board::Board`。可复用 [`p4`](../crates/board/src/p4.rs) 的 GPIO、UART 接收、熵源和运行时资源。
3. 参照 [ESPP4-A 清单](../firmware/espp4-a/Cargo.toml) 创建固件包和目标，并按[板型与应用声明](#板型与应用声明)配置 `[package.metadata.board]` 或 `[[package.metadata.board]]`，声明板名、可见 `targets`、别名和可选默认应用。目标名应避免跨包重名（推荐 `firmware-<板名>`、`<板名>-<示例名>`）；同包跨板复用同一 ELF 仅在接线、BSP 假设和运行行为确实兼容时采用。在 `firmware/*` 下新增包或在现有包新增目标并声明元数据后，无需修改 `justfile` 或脚本。
4. 在入口组装具体 BSP 和应用；共享的 BOOT 监视、运行时入口和 `Wifi` 放在 [`firmware-common`](../crates/firmware-common/src/lib.rs)。`sdio_probe` 和 `aic8800_*` 保持绑定 ESPP4-A。按实际协议为 C6 实现启动、配网和连接。若固件能传递以太网帧，就为已连接的链路实现 `network::Device` 和 `network::Session`，交给 [`Wifi::run`](wireless.md#使用-wifirun)。若 C6 固件只开放套接字或 AT 命令，须先确定 IP 栈运行在哪一侧，当前帧接口无法直接复用。

`Session::finish` 在运行器返回后把原始链路错误交给适配器清理。AIC8800 在对端断开、连接丢失或传输故障后跳过断开命令，其他情况仍尝试断开。取消整个 future 时须丢弃链路。

`cargo test --locked -p espp4-board --target host-tuple` 在主机上用两种模拟资源组合检查同一段应用代码、可选 LED 和独占取引脚；`just test` 也可传入过滤器。实板接线、极性与启动时序仍需在对应板卡上验证。
