# ESP32-P4 板级资源

当前有一个实板实现 [`board::smartarduino::P4DevKit`](../crates/board/src/smartarduino/mod.rs)，通过 `Model::map` 组合板级资源，由固件包 [`firmware/espp4-a`](../firmware/espp4-a/Cargo.toml) 的 [`src/device.rs`](../firmware/espp4-a/src/device.rs) 以 `Board::<P4DevKit>::new` 直接构造，硬件示例也在该包 `examples/`；默认应用的 UI 与事件消费库在 [`crates/demo-ui`](../crates/demo-ui/src/lib.rs)，不持有具体板。第二块板的接线和 ESP32-C6 固件协议尚待确认。固件包只依赖对应硬件所需的 BSP 与共享库：通用能力接口与 P4 公共驱动在 [`board-core`](../crates/board-core/src/lib.rs)，仅需能力的库依赖 `board-core`；[`board`](../crates/board/src/lib.rs) 重导出这些接口与 `p4` 并定义 `Model`、`Board<M>`、`Display`、`Touch`。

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

入口只调用一次 `esp_hal::init`，把外设交给 `Board::<M>::new(peripherals)`。板型 `M` 在编译期确定，`M::map` 分配资源，各字段可直接移交给不同任务。固件元数据中的 `espp4-a` 只用于选择镜像和绑定设备，不会在运行时切换接线。

### 动态调频

默认应用 `beat` 在 [`device.rs`](../firmware/espp4-a/src/device.rs) 调用 [`power_management::p4`](../crates/power-management/src/p4.rs) 的 `boot_clocks()`，再用 `Power::take(runtime::idle_micros)` 取得调频单例。CPU 以 200 MHz 启动，CPLL 和 MPLL 固定在 400 MHz。对目标频率 `10 × n MHz`（`n = 9..=40`），CPU 分频比为 `40/n`，用商和余数写入整数及分数分频字段。例如 230 MHz 使用 `1 + 17/23` 分频，不需重锁 PLL。

| CPU 主频 | MEM 相对 CPU | SYS 相对 MEM | APB 相对 SYS |
| --- | --- | --- | --- |
| 90–100 MHz | /1 | /1 | /1 |
| 110–200 MHz | /1 | /1 | /2 |
| 210–400 MHz | /2 | /1 | /2 |

[切换顺序](../crates/power-management/src/plan.rs)遵循 ESP32-P4 TRM §12.3.1：跨区间时先到相应的 100 或 200 MHz 整数档，再单独锁存 APB 或 MEM 分频。即使按分数分频的最短周期计算，MEM 和 SYS 也不超过 200 MHz，APB 不超过 100 MHz。PSRAM 固定为 80 MHz（`dfs::PSRAM_TIMING`，低于 HAL 默认的 250 MHz）。选择 90 MHz 下限，为 AXI 平均频率留出 10 MHz 余量，避免在线重配 PSRAM。调频不改电压和显示时钟，其他示例沿用默认配置。

`esp-hal` 1.3 只缓存整数分频，分数档下 HAL 报告的 CPU 和总线频率是上界，不是平均值。应用用 `power_management::p4::cpu_mhz()` 直接读取硬件生效分频；每次锁存分数档后，在退出时钟树锁前修正 ROM 的每微秒周期数。只有启动 HP hart 的前台路径修改这些分频；APB 频率会随档位变化，接入依赖总线时钟的外设时，需要重新核对时序，不能按固定 100 MHz 配置。

启动核上的协作任务通过 [`PowerManager`](../crates/power-management/src/manager.rs) 共享时钟，不从中断或其他核调用：

- `power.request_min_cpu(speed)` 返回请求句柄，`set_min` 调整下限，丢弃句柄即撤销请求。管理器取所有有效请求的最高值。升频立即生效，总线被锁时除外；降低或撤销请求不会强制降频。
- `power.lock_bus()` 冻结当前 CPU/MEM/SYS/APB 分频，不指定频率，也不互斥访问外设。锁可嵌套，最后一个锁释放时只处理仍有效的升频请求。若操作必须达到指定主频，应先请求并用 `is_satisfied()` 确认，再锁定时钟。
- `beat` 在面板启动、画布复制（含异步 DMA2D 收尾）和 I²C 触控读取期间持有时钟锁。日常等待后缓冲和连续扫描不持有此锁。

ESP32-P4 v3.2 临时 release 固件短测：首次 UI 更新前连续自唤醒 550 ms（WFI 累计增量为 0），CPU 从 90 经 150、250 升至 400 MHz，空闲后回到 90 MHz。嵌套锁期间请求 230 和 400 MHz，撤销后者再解锁，主频从 90 直接升至 230 MHz。模拟 BPM 拖动时 360 次采样均为 400 MHz，释放后回到播放的 200 MHz，返回主页后降至 90 MHz。正式固件不含测试负载或模拟输入。

### 外设和任务

只用按键的函数接收 `impl Button` 即可。需要具体参数类型的 Embassy 任务可用 `<P4DevKit as Model>::Button`，不用写出 GPIO 实现。

PSRAM 由固件独占管理：先以 [`Psram::new(board.psram, timing)`](../crates/firmware-common/src/psram.rs) 消费独立于显示资源的原始 token（`beat` 传 `dfs::PSRAM_TIMING`，显示示例传 `Default::default()`），再以一次 `board.display.into_panel(|bytes| psram.reserve(bytes))` 消费整组显示资源并取得 `Panel`。`Panel::new` 在这次回调中一次取得两帧内存（2 × 819840 字节），`Panel` 拥有帧；`Psram` 仍由固件持有，供其后预留工作区/画布。触控导入 `board::Touch` 后使用 `board.touch.into_controller()`；本板共用复位，只能在 `panel.start` 之后由应用调用并交给独立异步任务读取。

[`Psram::reserve`](../crates/firmware-common/src/psram.rs) 在启动期从剩余后缀切出连续区间，每个预留按 128 B 对齐：对齐填充和向上取整到 128 B 的部分都计入 `reserved_bytes()`；只清零请求的字节，填充与尾部保持未初始化，预留不回收，预留之间不共享缓存行。失败时不消耗后缀，可降级重试更小的请求。`reserved_bytes()` 是 HAL 返回的物理容量减去剩余可用区，包含 HAL 已占、对齐填充和所有成功预留，失败重试不计；它不是实时读写量或堆。

默认应用的职责划分：

- 固件（[`main.rs`](../firmware/espp4-a/src/main.rs)、[`device.rs`](../firmware/espp4-a/src/device.rs)）：负责板启动、硬件采样、任务/队列、堆/PSRAM 预留和链接策略。向 `App::new` 传入 `Config { chip, core_id, memory }` 和首个 `Sample`。BOOT 映射为 `Event::Button`，超量程温度过滤为 `None`。UI 任务在 `app.tick` 后更新最低主频请求：有效触控或 Pulse 多指编辑 400 MHz，Pulse 播放 200 MHz，否则不额外限制。
- [`power-management`](../crates/power-management/src/lib.rs)：按启动核的非 WFI 时间和任务请求选档，管理时钟锁并驱动 P4 分频。不依赖执行器、应用或具体板型。
- [`crates/demo-ui`](../crates/demo-ui/src/lib.rs)（包 `demo-ui`）：Slint 节奏应用库，编译 `.slint` 并内嵌 DejaVu Sans 与 `SLINT_FONT_PATH` 的界面字形子集（字体许可见 [`SourceHanSansSC-OFL.txt`](../crates/demo-ui/SourceHanSansSC-OFL.txt)），实现系统概览主页、Pulse、节拍与触控/按键/监控事件消费，并提供主机测试；继续使用 `slint-backend`，不持有具体板，不初始化硬件、不调度任务，也不注册堆，界面按 480×854 固定布局。应用库放在 `crates/` 是为了脱离具体板做主机测试并被其他固件/板型复用。
- [`slint-backend`](../crates/slint-backend/src/lib.rs)：通用 RGB565 Slint 渲染与裸机适配，接收固件传入的 `Panel`、`Graphics`、工作区与 `embedded_hal_async::delay::DelayNs` 定时器；UI 由固件作为独立 Embassy 任务调度，只有该任务操作 Slint，按键与 `touch::Controller` 由应用持有；不依赖具体 BSP、应用、`firmware-common` 或 `power-management`，不注册全局分配器（Slint 仍需应用堆）；`display` 与 `touch` 不依赖 Slint。固件向 `p4::run` 的 `lock_bus` 参数传 `|| power.lock_bus()`，固定时钟时传 `|| ()`。

裸机异步入口使用 [`p4-runtime`](../crates/p4-runtime/src/lib.rs)（`firmware_common::runtime` 重导出）：`run`/`run_with_idle_hook`/`run_with_hook` 向 `init` 提供 `Spawner` 与 `Timers`，任务只在 `init` 返回后由单个启动核的前台循环用 Embassy `raw::Executor` 协作轮询。唤醒只设置原子 pending 标志，主循环仅屏蔽 MIE 复查 pending 后执行 `WFI`，并累计空闲微秒；不使用 SWI2，中断处理也不轮询执行器。`beat` 用 `run_with_hook` 在每次轮询完成和 `WFI` 返回后调用 `power.service()`。即使任务连续自唤醒也能调频；调频本身不增加任务或定时器。

BSP 的 `RuntimeParts` 交出 `TIMG0`、`TIMG1`。默认 `beat` 在 `runtime::start_time(spawner, timers.timer0)` 启动单个前台定时服务任务，只使用一个 `TIMG0` timer0 按 Embassy 集成任务队列的最早截止时间唤醒，`Delay`/`Timer` 共享该时间驱动；`TIMG0` timer1 与 `TIMG1` 未用。`async_probe` 用 timer1 的独立中断验证共享队列插入更早截止时间和取消后的重新等待，心跳和 BOOT 消抖共享 timer0。其他示例仍可通过 `into_one_shots` 独占两通道。任务在主循环中协作运行，勿在其中直接执行阻塞式 SDIO 探测或长计算，`sdio_probe` 仍同步运行。默认 UI 与 4 个异步示例共用该运行时，其他示例维持原状。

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
| `debug_rx` | `Console::try_read` 立即读取可用字节 | UART0 RX（阻塞模式），TX 已移交给 `esp-log`；UART0 中断保留给 TX FIFO 续发 |
| `io` | 按逻辑编号独占取走未配置的引脚 | JP2 排针，见下表 |
| `runtime` | 移交给 `runtime::run`、`runtime::run_with_idle_hook` 或 `runtime::run_with_hook` | `TIMG0`、`TIMG1`；默认 `beat` 在 `start_time(..., timers.timer0)` 共享单个 timer0，`TIMG0` timer1 与 `TIMG1` 未用，示例保留独占定时器 |
| `entropy` | `fill` 一次填充多个缓冲区，返回前关闭本次启用的熵源 | RNG 和 ADC1 |
| `network` | 移交给 `WirelessHost::new`、`sdio::blocking_probe` 或 `extras.sd_card.with_host`；使用后消耗 | 不透明 `WirelessParts` 独占 SDHOST 和 Slot 1 接线 |
| `graphics` | 传入 `slint-backend` 或直接用于 PPA/DMA2D 绘制 | PPA、DMA2D TX0/TX1/RX0 |
| `psram` | 交给 `firmware_common::psram::Psram::new` 后由固件持有，`reserve` 回调供显示与工作区预留 | 独立于 `display` 的原始 PSRAM token；时序由调用方传入，见上文 |
| `display` | `into_panel(|bytes| psram.reserve(bytes))` 消费整组显示资源并返回 `Panel`，先于触控初始化 | DSI、VDMA_CH0、GPIO46 复位、GPIO47 触摸复位（保持高电平）、LEDC、GPIO24 背光；固定选择 ST7102 480×854，字段私有 |
| `touch` | 在 `panel.start` 之后由应用调用 `into_controller()`，返回 `impl touch::Controller` 交给独立异步任务读取 | I2C1（300 kHz，SDA49/SCL48），GPIO50 中断脚保留未配置；字段私有 |
| `extras` | BSP 的[扩展资源组](../crates/board/src/smartarduino/onboard.rs)，含 `tsens`、`camera`、`audio`、`sd_card`、`usb_hs` | TSENS 以未初始化状态传递，由应用通过 esp-hal `TemperatureSensor` 读取默认 -10..80 °C 工厂校准芯片温度（非环境温度）；摄像头控制与 LP I2C、音频（I2C0/I2S0/AHB DMA_CH0）、TF 卡 Slot 0 引脚、USB HS；`board.extras.sd_card.with_host(board.network)` 与无线互斥 |

热函数与 SRAM 链接：

- [`ram-hot`](../crates/ram-hot/src/lib.rs) 的 `#[ram_hot]` 不接受参数。它在裸机上将标记的同步函数放入 `.text.ram_hot` 输入节并禁止内联。优先标记绘制循环等热点入口，让逐像素的小函数内联到调用方。标记不会自动迁移被调函数或数据，不能保证关闭 Flash 读取后仍能安全执行。用法见 [`slint-backend`](../crates/slint-backend/src/surface.rs) 和 [`display` 的 PPA 驱动](../crates/display/src/p4/ppa.rs)。
- release `beat` 由 [`build.rs`](../firmware/espp4-a/build.rs) 在裸机链接参数中加入 [`ram-hot.x`](../firmware/espp4-a/ram-hot.x)：`.ram_hot` 收集 `*(.text.ram_hot .text.ram_hot.*)` 放入 `RWTEXT`（片上 SRAM），不使用 `KEEP` 强制保留未引用的输入节。脚本断言 `.ram_hot` 与 Slint 选择结果非空，并要求 `SIZEOF(.stack) >= 96K`，即至少保留 96 KiB 栈。
- 第三方 Slint 与运行库符号无法逐个注解，仍由链接器选择器放入 `.ram_dependencies`：Slint 核心/软件渲染符号、分配器（`linked_list_allocator`、`embedded_alloc`、`__rust_*alloc`）以及 `esp_hal`/`esp_sync` 同步路径。选择器依赖编译器与 Slint 的符号命名，升级时需复核；该机制不扩大堆，也不改动 PSRAM 帧。

## ESPP4-A 的 IO 与共享资源

`io.take(n)` 使用从 0 开始的逻辑编号。调用成功后得到 `AnyPin`，重复取用或越界会返回 `None`。跨板应用可沿用逻辑编号，外部接线需按各自 BSP 的表调整。

| 逻辑 IO | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPIO | 0 | 1 | 6 | 7 | 8 | 12 | 13 | 20 | 22 | 23 | 51 | 52 |
| JP2 脚位 | 50 | 49 | 44 | 43 | 42 | 38 | 37 | 36 | 34 | 33 | 9 | 8 |

映射依据为[开发板介绍](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/docs/02_开发板介绍.md)和[原理图](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/hardware/ESP32-P4_DevKit_v1.1.pdf)。通用排针集合避开板载功能、外部 JTAG 与启动配置相关引脚。GPIO53 的唤醒用途存在资料差异，GPIO54 的复位极性和时序未确认，两者都不主动驱动。详见[无线硬件资料](wireless.md#硬件事实与来源)。

- TF 卡 Slot 0 和无线 Slot 1 共用唯一的 SDHOST。`board.extras.sd_card.with_host(board.network)` 将控制器交给 TF 卡，消耗同一个 `WirelessParts`，此后无法再用它构造 `WirelessHost` 或做 SDIO 探测，无线与 TF 卡互斥。
- `debug_rx` 仍为阻塞式 UART0 RX（`try_read`），不要改为异步 RX；UART0 中断保留给 `esp-log` 的 TX FIFO 中断续发，不能另装 UART0 中断处理。`console` 默认以及硬件示例保持同步输出；UI 在 `device.rs` 调用 `board::p4::set_buffered_logging(true)` 后，每次 `esp-log` 写入暂存到 512 B 无堆队列，以一次 `flush`（一帧记录）为提交边界，队列空间不足时回滚并丢弃整条新帧，累计丢弃帧数由 `board::smartarduino::dropped_log_frames()` 查询；panic 关闭缓冲，先同步排空已提交帧再直接写日志，不依赖中断。
- [板商配置](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/components/espp4_a_boards/esp32_p4_devkit/board_devices.yaml)中显示和触摸共用 ST7102，触控使用与 ST7123 兼容的协议，参见 [Espressif ESP LCD Touch ST7123 1.0.2 说明](https://components.espressif.com/components/espressif/esp_lcd_touch_st7123/versions/1.0.2/readme)。板商配置的触控时钟为 100 kHz，7 位地址 `0x55`；当前 BSP 的 I2C1 设为 300 kHz，低于 [ST7123 TDDI Interface Protocol V01.11 §5.3.4](https://dl.espressif.com/AE/esp-iot-solution/ST7123+TDDI+Interface+Protocol+V01.11.pdf) 的 400 kHz 上限，ST7102 仅与该协议兼容。`board.display.into_panel(...)` 接管 GPIO47（TDDI 触摸复位，作为共享 enable 在显示会话期间保持高电平）；`board.touch.into_controller()` 必须在 `panel.start` 之后由应用调用，使用 I2C1（SDA49、SCL48）。BSP 选用 [`touch::st7123::St7123`](../crates/touch/src/st7123.rs)，应用通过 [`touch::Controller::read()`](../crates/touch/src/lib.rs) 异步读取 `touch::Report`（状态无更新时直接返回 `Unchanged`），无需解析芯片寄存器。多指以 ST 槽号作为触点 ID；`Report::Contacts` 最多容纳 10 个协议槽，槽数取自芯片只读能力值（1–10）并在首次有效坐标读取后缓存，后续无更新时保留，I2C 错误、复位请求或读取被取消后重新获取；10 是协议上限，不代表硬件实测可同时识别数。面板启动后才启动触控，触控由独立异步任务读取；在线空闲以 16 ms、跟踪（含多指）以 8 ms 为最早轮询间隔，单次读取 25 ms 超时或出错时取消当前手势并 1 s 后重试。固件通过 `render_permit` 让同步绘制与触控读取共用异步互斥锁，避免低频重绘阻塞已经开始的读取。取得互斥锁后才锁定时钟并开始 25 ms 计时。等翻帧、DMA 和事件入队时均不持有绘制互斥锁；同步绘制仍可能延后下一次轮询。不配置 GPIO50，也不依赖中断极性；显示与触控引脚均为 BSP 私有，坐标按面板原生 480×854 竖屏直接使用，不做镜像或交换。相机与显示共用 MIPI 供电。相机当前只提供控制引脚和 LP I2C，尚无 CSI 数据通路。
- `board.graphics` 的 [`Graphics`](../crates/display/src/p4/ppa.rs) 独占 PPA 与 DMA2D TX0 / TX1 / RX0（TX0 背景/复制源、TX1 alpha、RX0 输出），独立于显示的 VDMA。[`Ppa`](../crates/display/src/p4/ppa.rs) 用 `esp-hal` 1.3 的 `Srm` 持有时钟和外设，运行 BLEND 引擎的[固定颜色 FILL](https://github.com/espressif/esp-idf/blob/d56cde364e78001559e8c413416f38018627432e/components/esp_driver_ppa/src/ppa_fill.c)和 A8 掩码 + RGB565 背景/输出的 BLEND，不运行缩放；窗口复制走 DMA2D sibling TX0/RX0 M2M 同坐标 RGB565 窗口，不经过 PPA（参考 [async_color_convert_dma2d.c](https://github.com/espressif/esp-idf/blob/d56cde364e78001559e8c413416f38018627432e/components/esp_driver_dma/src/async_color_convert_dma2d.c)）。仅在首次绘制前（两帧仍空闲）对两帧前 6 行做破坏性探测并清零，依次探测 FILL、BLEND 和复制；Flash 加密或布局（宽至少 76、高至少 6、宽偶数）不满足时不启用。FILL 探测失败不启用加速，BLEND 或复制探测失败（含暂存不足）只停用对应路径并保留其余路径。
  - PPA FILL/BLEND、首帧和小块复制仍同步完成，等待 DMA 停止后才返回。1024–8191 像素的画布到后缓冲窗口走同步 DMA2D；至少 8192 像素（右边界对齐像素对）改用 DMA2D 的 RX0 EOF/错误与 TX0 错误中断等待，经 `embedded_hal_async::delay::DelayNs` 提供 20 ms 超时，等待期间可让出其他任务。数据有效前停止通道、等待 AXI 排空并失效相关 cache（超时 20 ms 或 DMA 报错时同样处理）；1 ms 内无法安全复位则软件复位。失败时回退 CPU：FILL 运行时报错停用整个加速器，BLEND 或复制报错只停用对应路径，未完成的大块复制由 CPU 复制整个窗口。
  - [`Scene`](../crates/slint-backend/src/scene.rs) 在首帧点亮前同步两块扫描缓冲。连续播放时，Slint 用 `ReusedBuffer` 在独立画布上提前画下一帧；等 VDMA 交还后缓冲，才从画布复制最近两次提交的脏区。复制窗口左右扩至画布内的像素对：小于 1024 像素由 CPU 同步复制，1024–8191 像素走同步 DMA2D，至少 8192 像素走 RX0 EOF/错误与 TX0 错误中断等待（经 `DelayNs` 20 ms 超时，等待可让出任务，数据有效前 drain 并 cache invalidate），失败均回退 CPU 复制整个窗口。无画布时等后缓冲可用后再用 `SwappedBuffers` 直接绘制。`Prepared::Copy` 的整段画布到后缓冲复制由 `lock_bus` 冻结当前时钟，不覆盖等后缓冲、连续扫描或帧等待。
  - [Slint 绘制适配](../crates/slint-backend/src/surface.rs)只向内对齐 RGB565 像素对；对齐后宽度至少 32 像素、面积至少 1024 像素才尝试 FILL，边缘余下的单像素交给 CPU。BLEND 用于 A8 字形/alpha 掩码，面积至少 512 像素且不超过暂存容量；背景 RGB565 与 alpha A8 先暂存到独立 PSRAM scratch，DMA 只写暂存区，成功后才把可见区域回写到帧缓冲，失败保留原帧并回退 CPU。FILL 同步以覆盖目标的 128 字节缓存行为单位（480 宽即偶数行对），实际 DMA 只写请求区域。
  - [`RenderCache`](../crates/slint-backend/src/cache.rs) 使用独立于双帧缓冲和全局堆的 PSRAM 预留区：圆角掩码仅支持整数半径 1–24（13824 字节），未裁切的小数坐标圆角按 Slint 1.19 边界取整后复用缓存，32 个字形槽每槽 2048 像素 × 3 字节（A8 + RGB565，共 196608 字节）；内容校验命中直接复制，存储不足只禁用对应缓存。固件在启动期直接向 `psram.reserve` 预留 `Ppa::SCRATCH_BYTES` 12288 + `RenderCache::BYTES` 210432 = 222720 字节工作区，另加固定 819840 字节持久画布；容量不足时先放弃持久画布，若仍不足则不使用工作区，禁用缓存和 BLEND。
  - 默认应用 `beat` 由 [`firmware/espp4-a/src/device.rs`](../firmware/espp4-a/src/device.rs) 创建任务和事件队列实例并调度独立 Embassy UI 任务；[`crates/demo-ui`](../crates/demo-ui/src/lib.rs) 消费触控、按键和监控事件，不持有具体板或队列实例。BOOT 由独立任务按 25 ms 消抖；触控与 BOOT 事件经无堆、容量 16 条的有界队列按序交付 UI 任务，队列满时等待，相邻同指移动可合并但不跨按下、释放、取消和按键。固件约每秒经监控事件提交 CPU、任务 poll 耗时与温度数据，并通过 `SystemMemory` 提供链接 SRAM、SP 栈采样、堆用量与 PSRAM 启动期统计；`App::tick(&EVENTS, view, now_ms)` 消费事件并刷新主页（采样与显示有延迟）。
  - 显示扫描可与 CPU 绘制下一帧重叠；Slint 绘制、PPA FILL/BLEND 与首帧/小块复制仍同步，大块画布复制通过中断等待可让出任务，UI 日志经 512 B 无堆队列由 UART0 TX FIFO 中断续发，不是完全并发。
  - 系统概览主页使用中文标签：负载为启动核采样窗口内总非 WFI 时间占比（含中断等），不是双核占用；`界面`/`触控`/`定时`/`按键`/`采样`分别为 UI、触控、前景定时服务、BOOT 与采样任务每次 poll 的墙钟耗时累计/采样窗口（含打断时的 ISR，不等于总负载）。`SRAM 静态预留` 为链接可用 SRAM 区（不含 cache 与 ROM 预留）扣除栈预留，含全局堆预留，不可与全局堆相加；`栈采样` 读取 SP 瞬时用量，不是高水位。`全局堆` 仍报告全局应用分配器 `HEAP.used()`/上限，包含所有分配器客户端，不代表全部片内 SRAM；`PSRAM 预留` 仍报告启动期成功预留总量/物理总容量，含义见上文 PSRAM 预留规则，不是实时读写量或堆。芯片温度由固件读取 `extras.tsens`，超出 esp-hal TSENS 默认 -10..80 °C 范围或读取失败时由固件过滤为 `None`，界面显示 `--`。
  - ESP32-P4 v3.2 临时 release 固件短测：用 `mcycle` 对照约 15 ms 的系统计时窗口逐档核对频率；另用正式切换路径交错设置 32 档，硬件生效分频回读均符合预期。向事件队列注入 360 帧模拟 BPM 拖动（非真手指）时 CPU 为 400 MHz，拖动中两个完整的 120 次提交窗口为 60.0 和 60.2 次/s，均无超过 25 ms 的后缓冲就绪间隔。释放后 `400 → 220 → 200 MHz`，回到主页后降至 90 MHz，未观察到扫描错误。这不是面板刷新率、长稳或功耗测试，正式固件不含注入逻辑。
  - 早先在 100 MHz 下刻意在真实 I2C 读取开始时触发主页重绘 9 次，读取耗时 316–331 µs、无超时；早先 200/400 MHz 下的 FILL、BLEND、同步 DMA2D 记录也只代表当时的配置。预热后 `BLEND 0 masks` 本身不表示加速失效；软件回退和探测失败以 `probe failed`、`disabling` 日志为准；启动自检不替代全屏逐像素比对。
- [`display`](../crates/display/src/lib.rs) 是无堆 RGB565 显示库：根模块定义 `Profile`、`Mask`、`Accelerator`，[`st7102::PORTRAIT_480X854`](../crates/display/src/st7102.rs) 是板商 4.96 寸 ST7102 配置（480×854 RGB565 竖屏、2 × 440 Mbps、目标像素时钟 36 MHz），[`p4::{Panel, Display, Ppa}`](../crates/display/src/p4/mod.rs) 实现 ESP32-P4 显示与光栅加速。BSP 的 `board.display.into_panel(...)` 固定选择 `st7102::PORTRAIT_480X854`，接管 DSI、VDMA_CH0、GPIO46 复位、GPIO47 触摸复位（作为共享 enable 保持高电平）和 GPIO24 背光；`Panel::new` 只通过调用方传入的一次预留回调取得两帧内存（2 × 819840 字节），不使用堆；`Panel`、`Display`、`Ppa` 与 Slint 的延时/超时使用 `embedded_hal_async::delay::DelayNs`。PSRAM token 所有权与预留规则见上文；Slint 应用的工作区和画布由固件在启动期直接向 `psram.reserve` 预留。
  - `Panel::start` 复位并初始化面板，确认 VDMA 开始读帧后等待两次 VSYNC；`slint-backend` 在 `lock_bus` 内调用它，冻结启动期间的当前时钟。第一次可能是已挂起的事件，第二次才能确认扫描仍在进行。此后才按初始占空比点亮背光，释放 `Display` 时先关闭背光。
  - `display::p4::Backlight` 独占 LEDC，使用定时器 0 / 通道 0，40 MHz XTAL 二分频、12 位计数，约 4.88 kHz。GPIO24（LCD_SW）直连 [LP3321](https://www.lowpowersemi.com/Product-detail/9-LP3321) 的高有效 EN。`Display::set_brightness` 设置 0–100% 占空比，不改动帧缓冲；主页限制最低 5%，避免误触全黑。
  - `Display::next_frame` 消费 `Display` 并等待上次切换完成才返回 `Frame`；`Frame::commit` 提交换帧并归还 `Display`，`Frame::skip` 跳过提交也归还 `Display`，避免遗忘等待中的 future 后复用仍在 DMA 的帧资源。不再绘制时，可用 `Display::wait_for_commit` 单独确认最后一次切换。
  - `Display::take_errors` 读取主机状态和桥接器欠载标志，只显式清除后者，不清除 HAL 的 VSYNC 标志。`CommitTimeout` 和 `VsyncTimeout` 都携带 `Option<ScanErrors>` 快照，见[显示验证](../README.md#验证-st7102-显示)。
- BSP 为显示分配 `VDMA_CH0`，为 I2S 音频分配 AHB `DMA_CH0`。这两项是软件选择。`P4DevKit::map` 只初始化 UART-DEBUG 和 BOOT，其余资源（包括显示、触控、音频和无线）以未配置状态移交；构造和字段访问不会启动它们或 DMA。

## 加入另一块 P4 板

1. 按板卡型号和版本核对原理图、调试接口、启动电平、Flash 布局和网络模块固件。主机工具仍按当前板的 16 MiB factory 布局检查，换板前需单独确认兼容性。
2. 在 `crates/board/src/<厂商>/` 实现该板型模块并实现 [`Model::map(peripherals) -> Board<Self>`](../crates/board/src/lib.rs)；用关联类型声明各资源。无屏或无触控时，对应类型可以用 `()`；需要它们的应用再约束 `M::Display: Display`、`M::Touch: Touch`。可复用 [`board-core::p4`](../crates/board-core/src/p4.rs) 的 GPIO 按钮/状态灯、UART 接收、熵源和运行时资源；仅需通用能力的库依赖 `board-core`，不要依赖 `board` 或具体板型。可参考 [`crates/board/tests/parts.rs`](../crates/board/tests/parts.rs) 的模拟板型与能力组合。
3. 参照 [ESPP4-A 清单](../firmware/espp4-a/Cargo.toml) 创建固件包和目标，并按[板型与应用声明](#板型与应用声明)配置 `[package.metadata.board]` 或 `[[package.metadata.board]]`，声明板名、可见 `targets`、别名和可选默认应用。目标名应避免跨包重名（推荐 `firmware-<板名>`、`<板名>-<示例名>`）；同包跨板复用同一 ELF 仅在接线、BSP 假设和运行行为确实兼容时采用。在 `firmware/*` 下新增包或在现有包新增目标并声明元数据后，无需修改 `justfile` 或脚本。
4. 在入口用 `Board::<M>::new` 组装具体 `Model` 和应用；共享的 BOOT 监视、运行时入口和 `Wifi` 放在 [`firmware-common`](../crates/firmware-common/src/lib.rs)；调频策略在独立的 [`power-management`](../crates/power-management/src/lib.rs)，P4 时钟适配见其 `p4` 模块。显示尺寸和输入能力匹配时可复用 [`crates/demo-ui`](../crates/demo-ui/src/lib.rs) 的 480×854 固定布局界面与事件消费，板启动、采样、任务/队列及堆策略仍由新固件提供。`sdio_probe` 和 `aic8800_*` 保持绑定 ESPP4-A。按实际协议为 C6 实现启动、配网和连接。若固件能传递以太网帧，就为已连接的链路实现 `network::Device` 和 `network::Session`，交给 [`Wifi::run`](wireless.md#使用-wifirun)。若 C6 固件只开放套接字或 AT 命令，须先确定 IP 栈运行在哪一侧，当前帧接口无法直接复用。

`Session::finish` 在运行器返回后把原始链路错误交给适配器清理。AIC8800 在对端断开、连接丢失或传输故障后跳过断开命令，其他情况仍尝试断开。取消整个 future 时须丢弃链路。

`cargo test --locked -p board -p board-core --target host-tuple` 在主机上用两种模拟板型和多组显示/触控能力组合检查 `Board` 资源所有权、可选 LED、独占取引脚，以及 `Display`/`Touch` 的延迟初始化边界（见 [`tests/parts.rs`](../crates/board/tests/parts.rs)）；`just test` 也可传入过滤器。实板接线、极性与启动时序仍需在对应板卡上验证。
