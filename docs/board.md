# ESP32-P4 板级资源

当前有一个实板实现 [`board::smartarduino::P4DevKit`](../crates/board/src/smartarduino/mod.rs)，通过 `Model::map` 组合板级资源，由[默认包](../firmware/espp4-a-ui/Cargo.toml)的 `firmware/espp4-a-ui/src/device.rs` 以 `Board::<P4DevKit>::new` 直接构造，硬件示例在[示例包](../firmware/espp4-a/Cargo.toml)；第二块板的接线和 ESP32-C6 固件协议尚待确认。固件包只依赖对应硬件所需的 BSP 与共享库：通用能力接口与 P4 公共驱动在 [`board-core`](../crates/board-core/src/lib.rs)，仅需能力的库依赖 `board-core`；[`board`](../crates/board/src/lib.rs) 重导出这些接口与 `p4` 并定义 `Model`、`Board<M>`、`Display`、`Touch`。

`just boards` 从 Cargo 元数据列出可选板型、描述和贡献包。`just build espp4-a` 构建默认应用 `beat`，`just check espp4-a wifi` 构建并检查无线示例，不打开串口。`just flash espp4-a wifi` 会更新应用：板名选择镜像，串口自动选择并校验[本机设备绑定](../README.md#物理设备与本机绑定)，无法自动选择时用 `--port` 或 `ESPFLASH_PORT` 指定；烧录前须[确认版本并备份](../README.md#安全前置确认版本备份和分区兼容)。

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

入口只调用一次 `esp_hal::init`，把外设交给 `Board::<M>::new(peripherals)`。板型 `M` 在编译期确定，`M::map` 分配资源，各字段可直接移交给不同任务。未显式配置时使用 `Default::default()`；默认应用 `beat` 在 [`firmware/espp4-a-ui/src/device.rs`](../firmware/espp4-a-ui/src/device.rs) 显式选择 200 MHz CPU 时钟，其他固件保持 HAL 默认时钟，显示时序不变。固件元数据中的 `espp4-a` 只用于选择镜像和绑定设备，不会在运行时切换接线。

只用按键的函数接收 `impl Button` 即可。需要具体参数类型的 Embassy 任务可用 `<P4DevKit as Model>::Button`，不用写出 GPIO 实现。显示和触控分别导入 `board::{Display, Touch}` 后使用 `board.display.into_panel()` 和 `board.touch.into_controller()`；本板共用复位，后者应交给 Slint 作为延迟构造函数 `|| board.touch.into_controller()`。

通用 Slint 渲染与裸机前台循环由 [`slint-backend`](../crates/slint-backend/src/lib.rs) 提供；应用仍负责初始化具体板、决定 CPU/堆/工作区、编译 `.slint` 和执行 BOOT/应用策略，并向其传入 `Panel`、`Graphics`、单次定时器、按钮和延迟启动的 `touch::Controller` 工厂。该库不依赖具体 BSP、应用或 `firmware-common`，不注册全局分配器（Slint 仍需应用堆）；`display` 与 `touch` 不依赖 Slint。

```rust
use board::{Board, Button, Io, Led, smartarduino::P4DevKit};

let mut board = Board::<P4DevKit>::new(esp_hal::init(Default::default()));
if let Some(led) = &mut board.led {
    led.set(board.boot.is_pressed());
}
let pin = board.io.take(0);
```

| 字段 | 用法 | ESPP4-A DevKit v1.1 |
| --- | --- | --- |
| `boot` | `is_pressed()`、`wait_for_press().await`、`wait_for_release().await`，消抖由调用方负责 | GPIO35，上拉，低电平有效 |
| `led` | `Option`，`set(true)` 表示亮 | `None`，绿色 LED1 直接接 3.3 V 电源 |
| `debug_rx` | `Console::try_read` 立即读取可用字节 | UART0 RX，TX 已移交给 `esp-log` |
| `io` | 按逻辑编号独占取走未配置的引脚 | JP2 排针，见下表 |
| `runtime` | 移交给 `runtime::run` 或 `runtime::run_with_idle_hook` | SWI2 和 TIMG0 |
| `entropy` | `fill` 一次填充多个缓冲区，返回前关闭本次启用的熵源 | RNG 和 ADC1 |
| `network` | 移交给 `WirelessHost::new`、`sdio::blocking_probe` 或 `extras.sd_card.with_host`；使用后消耗 | 不透明 `WirelessParts` 独占 SDHOST 和 Slot 1 接线 |
| `graphics` | 传入 `slint-backend` 或直接用于 PPA/DMA2D 绘制 | PPA、DMA2D TX0/TX1/RX0 |
| `display` | `into_panel()` 消费整组显示资源并返回 `Panel`，先于触控初始化 | PSRAM、DSI、VDMA_CH0、GPIO46 复位、GPIO47 触摸复位（保持高电平）、GPIO24 背光；固定选择 ST7102 480×854，字段私有 |
| `touch` | `into_controller()` 延迟到 `panel.start` 之后，返回 `impl touch::Controller` | I2C1（300 kHz，SDA49/SCL48），GPIO50 中断脚保留未配置；字段私有 |
| `extras` | BSP 的[扩展资源组](../crates/board/src/smartarduino/onboard.rs)，含 `camera`、`audio`、`sd_card`、`usb_hs` | 摄像头控制与 LP I2C、音频（I2C0/I2S0/AHB DMA_CH0）、TF 卡 Slot 0 引脚、USB HS；`board.extras.sd_card.with_host(board.network)` 与无线互斥 |

## ESPP4-A 的 IO 与共享资源

`io.take(n)` 使用从 0 开始的逻辑编号。调用成功后得到 `AnyPin`，重复取用或越界会返回 `None`。跨板应用可沿用逻辑编号，外部接线需按各自 BSP 的表调整。

| 逻辑 IO | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPIO | 0 | 1 | 6 | 7 | 8 | 12 | 13 | 20 | 22 | 23 | 51 | 52 |
| JP2 脚位 | 50 | 49 | 44 | 43 | 42 | 38 | 37 | 36 | 34 | 33 | 9 | 8 |

映射依据为[开发板介绍](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/docs/02_开发板介绍.md)和[原理图](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/hardware/ESP32-P4_DevKit_v1.1.pdf)。通用排针集合避开板载功能、外部 JTAG 与启动配置相关引脚。GPIO53 的唤醒用途存在资料差异，GPIO54 的复位极性和时序未确认，两者都不主动驱动。详见[无线硬件资料](wireless.md#硬件事实与来源)。

- TF 卡 Slot 0 和无线 Slot 1 共用唯一的 SDHOST。`board.extras.sd_card.with_host(board.network)` 将控制器交给 TF 卡，消耗同一个 `WirelessParts`，此后无法再用它构造 `WirelessHost` 或做 SDIO 探测，无线与 TF 卡互斥。
- [板商配置](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/components/espp4_a_boards/esp32_p4_devkit/board_devices.yaml)中显示和触摸共用 ST7102，触控使用与 ST7123 兼容的协议，参见 [Espressif ESP LCD Touch ST7123 1.0.2 说明](https://components.espressif.com/components/espressif/esp_lcd_touch_st7123/versions/1.0.2/readme)。板商配置的触控时钟为 100 kHz，7 位地址 `0x55`；当前 BSP 的 I2C1 设为 300 kHz，低于 [ST7123 TDDI Interface Protocol V01.11 §5.3.4](https://dl.espressif.com/AE/esp-iot-solution/ST7123+TDDI+Interface+Protocol+V01.11.pdf) 的 400 kHz 上限，ST7102 仅与该协议兼容。`board.display.into_panel()` 接管 GPIO47（TDDI 触摸复位，作为共享 enable 在显示会话期间保持高电平）；`board.touch.into_controller()` 必须在 `panel.start` 之后调用，使用 I2C1（SDA49、SCL48）。BSP 选用 [`touch::st7123::St7123`](../crates/touch/src/st7123.rs)，应用通过 [`touch::Controller::read()`](../crates/touch/src/lib.rs) 异步读取 `touch::Report`（状态无更新时直接返回 `Unchanged`），无需解析芯片寄存器。`MAX_TOUCHES` 为只读能力值，控制器在首次有效坐标读取后缓存它，后续无更新时保留；I2C 错误、复位请求或读取被取消后则重新获取。在线空闲与跟踪单指分别以 16 ms、8 ms 为最早轮询间隔，事件循环每轮至多读取一次，不保证采样率；读取失败时取消手势并 1 s 后重试。不配置 GPIO50，也不依赖中断极性；显示与触控引脚均为 BSP 私有，坐标按面板原生 480×854 竖屏直接使用，不做镜像或交换。相机与显示共用 MIPI 供电。相机当前只提供控制引脚和 LP I2C，尚无 CSI 数据通路。
- `board.graphics` 的 [`Graphics`](../crates/display/src/p4/ppa.rs) 独占 PPA 与 DMA2D TX0 / TX1 / RX0（TX0 背景/复制源、TX1 alpha、RX0 输出），独立于显示的 VDMA。[`Ppa`](../crates/display/src/p4/ppa.rs) 用 `esp-hal` 1.3 的 `Srm` 持有时钟和外设，运行 BLEND 引擎的[固定颜色 FILL](https://github.com/espressif/esp-idf/blob/d56cde364e78001559e8c413416f38018627432e/components/esp_driver_ppa/src/ppa_fill.c)和 A8 掩码 + RGB565 背景/输出的 BLEND，不运行缩放；窗口复制走 DMA2D sibling TX0/RX0 M2M 同坐标 RGB565 窗口，不经过 PPA（参考 [async_color_convert_dma2d.c](https://github.com/espressif/esp-idf/blob/d56cde364e78001559e8c413416f38018627432e/components/esp_driver_dma/src/async_color_convert_dma2d.c)）。仅在首次绘制前（两帧仍空闲）对两帧前 6 行做破坏性探测并清零，依次探测 FILL、BLEND 和复制；Flash 加密或布局（宽至少 76、高至少 6、宽偶数）不满足时不启用。FILL 探测失败不启用加速，BLEND 或复制探测失败（含暂存不足）只停用对应路径并保留其余路径。
  - 绘制同步等待 DMA 停止后才返回。单次操作超时 20 ms 或 DMA 报错时，停止通道、等待 AXI 排空并复位；1 ms 内无法安全复位则软件复位。失败时回退 CPU：FILL 运行时报错停用整个加速器，BLEND 或复制报错只停用对应路径。
  - [`Scene`](../crates/slint-backend/src/scene.rs) 在首帧点亮前同步两块扫描缓冲。连续播放时，Slint 用 `ReusedBuffer` 在独立画布上提前画下一帧；等 VDMA 交还后缓冲，才从画布复制最近两次提交的脏区。复制窗口左右扩至画布内的像素对，面积至少 1024 像素时尝试 DMA2D，失败则 CPU 复制整个窗口。无画布时等后缓冲可用后再用 `SwappedBuffers` 直接绘制。
  - [Slint 绘制适配](../crates/slint-backend/src/surface.rs)只向内对齐 RGB565 像素对；对齐后宽度至少 32 像素、面积至少 1024 像素才尝试 FILL，边缘余下的单像素交给 CPU。BLEND 用于 A8 字形/alpha 掩码，面积至少 512 像素且不超过暂存容量；背景 RGB565 与 alpha A8 先暂存到独立 PSRAM scratch，DMA 只写暂存区，成功后才把可见区域回写到帧缓冲，失败保留原帧并回退 CPU。FILL 同步以覆盖目标的 128 字节缓存行为单位（480 宽即偶数行对），实际 DMA 只写请求区域。
  - [`RenderCache`](../crates/slint-backend/src/cache.rs) 独立于双帧缓冲和 UI 堆：圆角掩码仅支持整数半径 1–24（13824 字节），未裁切的小数坐标圆角按 Slint 1.19 边界取整后复用缓存，32 个字形槽每槽 2048 像素 × 3 字节（A8 + RGB565，共 196608 字节）；内容校验命中直接复制，存储不足只禁用对应缓存。应用从两帧后的固定 PSRAM 后缀经 `Panel::take_workspace` 分配 `Ppa::SCRATCH_BYTES` 12288 + `RenderCache::BYTES` 210432 = 222720 字节工作区，另加固定 819840 字节持久画布；容量不足时退回仅工作区、无持久画布。
  - ESP32-P4 v3.2 的 `beat` Release 已在 200 MHz 和 400 MHz 验证 FILL、BLEND、DMA2D 复制的启动读回与调用。预热后 `BLEND 0 masks` 本身不表示加速失效；软件回退和探测失败以 `probe failed`、`disabling` 日志为准。启动自检不替代全屏逐像素比对。
- [`display`](../crates/display/src/lib.rs) 是无堆 RGB565 显示库：根模块定义 `Profile`、`Mask`、`Accelerator`，[`st7102::PORTRAIT_480X854`](../crates/display/src/st7102.rs) 是板商 4.96 寸 ST7102 配置（480×854 RGB565 竖屏、2 × 440 Mbps、目标像素时钟 36 MHz），[`p4::{Panel, Display, Ppa}`](../crates/display/src/p4/mod.rs) 实现 ESP32-P4 显示与光栅加速。BSP 通过 `board.display.into_panel()` 消费预留 PSRAM 并固定选择 `st7102::PORTRAIT_480X854`，接管 DSI、VDMA_CH0、GPIO46 复位、GPIO47 触摸复位（作为共享 enable 保持高电平）和 GPIO24 背光；`Panel::new` 独占该 PSRAM，为两帧预留 2 × 819840 字节（128 字节对齐），不使用堆；Slint 应用的工作区和画布取自其后缀。
  - `Panel::start` 复位并初始化面板，确认 VDMA 开始读帧后等待两次 VSYNC。第一次可能是已挂起的事件，第二次才能确认扫描仍在进行。此后才点亮背光，释放 `Display` 时先关闭背光。
  - `Display::next_frame` 等待上次切换完成才开放后缓冲，`Frame::commit` 提交换帧。不再绘制时，可用 `Display::wait_for_commit` 单独确认最后一次切换。
  - `Display::take_errors` 读取主机状态和桥接器欠载标志，只显式清除后者，不清除 HAL 的 VSYNC 标志。`CommitTimeout` 和 `VsyncTimeout` 都携带 `Option<ScanErrors>` 快照，见[显示验证](../README.md#验证-st7102-显示)。
- BSP 为显示分配 `VDMA_CH0`，为 I2S 音频分配 AHB `DMA_CH0`。这两项是软件选择。`P4DevKit::map` 只初始化 UART-DEBUG 和 BOOT，其余资源（包括显示、触控、音频和无线）以未配置状态移交；构造和字段访问不会启动它们或 DMA。

## 加入另一块 P4 板

1. 按板卡型号和版本核对原理图、调试接口、启动电平、Flash 布局和网络模块固件。主机工具仍按当前板的 16 MiB factory 布局检查，换板前需单独确认兼容性。
2. 在 `crates/board/src/<厂商>/` 实现该板型模块并实现 [`Model::map(peripherals) -> Board<Self>`](../crates/board/src/lib.rs)；用关联类型声明各资源。无屏或无触控时，对应类型可以用 `()`；需要它们的应用再约束 `M::Display: Display`、`M::Touch: Touch`。可复用 [`board-core::p4`](../crates/board-core/src/p4.rs) 的 GPIO 按钮/状态灯、UART 接收、熵源和运行时资源；仅需通用能力的库依赖 `board-core`，不要依赖 `board` 或具体板型。可参考 [`crates/board/tests/parts.rs`](../crates/board/tests/parts.rs) 的模拟板型与能力组合。
3. 参照 [ESPP4-A 清单](../firmware/espp4-a/Cargo.toml) 创建固件包和目标，并按[板型与应用声明](#板型与应用声明)配置 `[package.metadata.board]` 或 `[[package.metadata.board]]`，声明板名、可见 `targets`、别名和可选默认应用。目标名应避免跨包重名（推荐 `firmware-<板名>`、`<板名>-<示例名>`）；同包跨板复用同一 ELF 仅在接线、BSP 假设和运行行为确实兼容时采用。在 `firmware/*` 下新增包或在现有包新增目标并声明元数据后，无需修改 `justfile` 或脚本。
4. 在入口用 `Board::<M>::new` 组装具体 `Model` 和应用；共享的 BOOT 监视、运行时入口和 `Wifi` 放在 [`firmware-common`](../crates/firmware-common/src/lib.rs)。`sdio_probe` 和 `aic8800_*` 保持绑定 ESPP4-A。按实际协议为 C6 实现启动、配网和连接。若固件能传递以太网帧，就为已连接的链路实现 `network::Device` 和 `network::Session`，交给 [`Wifi::run`](wireless.md#使用-wifirun)。若 C6 固件只开放套接字或 AT 命令，须先确定 IP 栈运行在哪一侧，当前帧接口无法直接复用。

`Session::finish` 在运行器返回后把原始链路错误交给适配器清理。AIC8800 在对端断开、连接丢失或传输故障后跳过断开命令，其他情况仍尝试断开。取消整个 future 时须丢弃链路。

`cargo test --locked -p board -p board-core --target host-tuple` 在主机上用两种模拟板型和多组显示/触控能力组合检查 `Board` 资源所有权、可选 LED、独占取引脚，以及 `Display`/`Touch` 的延迟初始化边界（见 [`tests/parts.rs`](../crates/board/tests/parts.rs)）；`just test` 也可传入过滤器。实板接线、极性与启动时序仍需在对应板卡上验证。
