# ESP32-P4 板级资源

当前有 [`board::smartarduino::P4DevKit`](../crates/bsp/board/src/smartarduino/mod.rs)（ESPP4-A，16 MiB Flash）和 [`board::spotpear::Mini`](../crates/bsp/board/src/spotpear.rs)（Spotpear ESP32-P4 Mini，32 MiB Flash、32 MiB PSRAM）两个 BSP 实现，通过 `Model::map` 组合板级资源。与接线无关的 P4 启动、调频和采样服务在 [`crates/platform/p4-system`](../crates/platform/p4-system/src/lib.rs)（包 `p4-system`），其 [`runtime`](../crates/platform/p4-system/src/runtime.rs) 提供 v3 HAL 定时器与执行器入口；两代共享的无 HAL Embassy 执行器在 [`p4-runtime::executor`](../crates/platform/p4-runtime/src/executor.rs)（v3 只用启动核）。早期 v1.3 的 PAC 驱动、时钟、中断、计时、片上自检、PSRAM 初始化、AXI DMA 与可选第二核启动在 [`crates/platform/p4-v1`](../crates/platform/p4-v1/)；无面板依赖的 RGB565 布局、`Mask`/`Accelerator` 与 v3 HAL 的 PPA/DMA2D 操作在 [`crates/platform/p4-graphics`](../crates/platform/p4-graphics/)。监控示例分别位于 [`firmware/espp4-a/examples/monitor.rs`](../firmware/espp4-a/examples/monitor.rs)（`p4-monitor`）和 [`firmware/spotpear-mini/examples/monitor.rs`](../firmware/spotpear-mini/examples/monitor.rs)（Mini 默认 `spotpear-mini-monitor`），别名均为 `system`，共用 [`firmware_common::monitor::run(system, soc, board::dropped_log_frames)`](../crates/support/firmware-common/src/monitor.rs)。共享采样类型 `SystemMemory`、`Sample`、`TaskLoad` 定义在 [`p4-runtime::telemetry`](../crates/platform/p4-runtime/src/telemetry.rs)，`board-core` 以 `metrics` 重导出，`take_p4_soc!` 定义在 [`board-core/src/p4.rs`](../crates/bsp/board-core/src/p4.rs)，由 `board-core` 导出。固件包 [`firmware/espp4-a`](../firmware/espp4-a/Cargo.toml) 的 [`src/device.rs`](../firmware/espp4-a/src/device.rs) 通过 `System::init`/`System::run` 与 `Board::<P4DevKit>::new` 直接构造，硬件示例也在该包 `examples/`；`take_p4_soc!` 只移出 `Soc` 令牌，`P4DevKit::map` 与独立示例共用，其余 HAL 外设仍可留给调用方。默认应用的 UI 与事件消费库在 [`crates/ui/demo-ui`](../crates/ui/demo-ui/src/lib.rs)，不持有具体板。Mini 除 `mini-ext` 的扫描/配网路径探测及上版 `ui` 已确认的屏幕/触控外，其余板载设备未实测；`ui` 无线入口尚未实板连网验证，Wi-Fi 与 BLE 的共存也未实板验证，ESP32-C6 固件不改写，成功联网未验证，协议仍受实测限制。设备端协处理器协议核心位于独立无堆 `no_std` 库 [`crates/connectivity/coprocessor`](../crates/connectivity/coprocessor/src/lib.rs)（`coprocessor`）和 [`firmware/coprocessor`](../firmware/coprocessor/src/lib.rs)（`firmware-coprocessor`），后者不生成镜像也不声明板型；其单板验证是 `firmware/espp4-a` 的 `coprocessor` 示例。固件包只依赖对应硬件所需的 BSP 与共享库：`Model`、`Board<M>`、通用能力接口与 P4 公共驱动（含 `Soc` 与 SDIO Slot1 资源契约 `board_core::p4::SdioSlot1`）在 [`board-core`](../crates/bsp/board-core/src/lib.rs)，仅需能力的库或无屏板型可只依赖 `board-core`；[`board`](../crates/bsp/board/src/lib.rs) 重导出这些接口与 `p4` 并定义 `Display`、`Touch`，不依赖 `p4-wifi` 或 `wireless`。[`p4-wifi`](../crates/connectivity/p4-wifi/src/lib.rs) 只通过 `SdioSlot1` 使用板型保留的 SDHOST 与 GPIO14–19 资源，GPIO54 留在板型且不驱动。

`just p4 boards` 从 Cargo 元数据列出可选板型、描述和贡献包。`just p4 build espp4-a` 构建默认应用 `beat`，`just p4 check espp4-a wifi` 构建并检查无线示例，不打开串口。协处理器示例经 UART0 以原始请求、defmt 事件和响应验证[启动、服务协商、状态和数据包](coprocessor.md)，不是 AIC/C6 镜像；默认不访问无线芯片，`--survey` 仅接管已经运行的普通 Wi-Fi 固件，做一次被动信道统计；本地检查用 `just p4 check espp4-a coprocessor --release`，先 `just p4 flash espp4-a coprocessor --release` 更新，再用 `just p4 coprocessor espp4-a --release` 校验镜像后复位联测（不烧录、无需按键），`just p4 flash espp4-a --release` 恢复默认 UI。`just p4 flash espp4-a wifi` 会更新应用：板名选择镜像，串口自动选择并校验[本机设备绑定](../README.md#物理设备与本机绑定)，无法自动选择时用 `--port` 或 `ESPFLASH_PORT` 指定；烧录前须[确认版本并备份](../README.md#安全前置确认版本备份和分区兼容)。监控示例用 `just p4 check espp4-a system` 检查 ESPP4-A 本地镜像，Mini 用 `just p4 check spotpear-mini --release` 检查默认 `spotpear-mini-monitor`；两者经 `Board::<...>::new` 后共用 `firmware_common::monitor::run(system, soc, board::dropped_log_frames)`，不启用屏幕、触控或无线，也不依赖堆。Mini 默认 `system` 仅面向 v3.x，v1.3 须显式选 `mini-v1`（或同 bin 别名 `mini-ext`）或独立 Flash-only bin `ui`（`spotpear-mini-ui`，`just p4 check spotpear-mini ui --release` 离线检查）。

## 板型与应用声明

板型由工作区成员包的 Cargo 元数据声明，不从 `firmware/` 目录名或 `default-members` 推断；没有 `package.metadata.board` 的成员包不会进入板型清单，例如 `firmware/coprocessor` 是纯设备端库，不生成镜像也不声明板型。

- 单板继续使用 `[package.metadata.board]` 表；一个包声明多个板型时使用 `[[package.metadata.board]]` 表数组。板型按 `name` 合并：一个板型可跨多个包，一个包也可贡献多个板型；同一包不能重复声明同一板型。
- 可执行目标来自包内 `bin` 和 `example`（`crate_types` 含 `bin`）。`targets` 可选，缺省暴露该包全部可执行目标；显式给出时必须是非空子集，选择器写作 `bin:<目标名>` 或 `example:<目标名>`。
- `default` 可选，缺省回落到包的 Cargo `default-run`（即 `bin:<名称>`），两者都没有则无默认。整个板型最多有一个有效默认应用，各包非空 `description` 不得互相冲突。`default` 和别名都必须指向对应贡献的可见目标。
- 可选 `flash_mib` 为 `16` 或 `32`，`console` 为 `"uart"` 或 `"usb-serial-jtag"`；同一板型多包贡献必须一致，冲突拒绝；整板缺省为 `16` 和 `"uart"`。主机工具据此严格匹配 Flash 容量并按板型选择串口自动匹配（CH340X 或 `303a:1001`）。
- `aliases` 的值必须是对应贡献可见的 `bin:<目标名>` 或 `example:<目标名>`；键在整块板内唯一，不能是保留名 `firmware` 或包含 `:`。解析应用时，`firmware` 选择板默认；否则带 `:` 的选择器先精确匹配；无 `:` 时先查 `aliases`，未命中再按 `example:<选择器>` 解析。若最终是 `example:` 形式且未命中，还会尝试补成 `example:<板名>-<名称>`，因此目标名的 `<板名>-` 前缀可省略。
- 命令解析出应用后，以其所属包决定 cargo `-p`，因此多包板型无需额外选包。不同包不能贡献同名可执行目标（即使分属不同板型）；同一包的同一目标可被多个板型复用，但仅在该 ELF 的接线、BSP 外设/引脚假设、协议和运行行为对目标板都确实兼容时才安全，否则应拆分或改用不同目标名。
- 可选 `tests` 为可见可执行目标声明 `just p4 test` 验收条件；键必须是该板型可见的完整选择器（`bin:`/`example:`），不能用别名。每个条件只能是 `pass` 加非零 `timeout_ms`（精确 defmt 消息数组，需全部命中，顺序不限，出现错误优先判失败），或非零 `irqs_per_second`（Mini 的 `b2=` 严格心跳验收，含 RMT、双核与 DMA）。

`just p4 boards` 显示合并后的板型和包清单；主机工具（crate `p4`）由 `just p4` 直接调用，读取同一份元数据并通过 `cargo build --message-format=json-render-diagnostics` 定位 ELF；它消费 `firmware-common` 的 host 部分（含 `flash_layout`），不再依赖 `board`。在 `firmware/*` 下新增包或在现有包新增目标并声明元数据后，无需修改 `justfile` 或脚本。顶层 `just build` 和 `just check` 只面向全工程；单板构建与检查用 `just p4 build espp4-a [应用]`、`just p4 check espp4-a [应用]`；复位验收用 `just p4 test <板型> [应用] [--release]`，该命令不烧录，见下文。`just p4 check --elf PATH` 不指定板型时使用 16 MiB 默认参数；已有 Mini ELF 请用 `just p4 check spotpear-mini --elf PATH` 按 32 MiB 检查。

以下 TOML 仅为元数据格式示意，名称和目标均为占位，不代表对应板卡已支持；真实板卡仍须先完成硬件确认与 BSP。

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

验收元数据示例（键为完整可见选择器，不能用别名）：

```toml
[package.metadata.board.tests."example:espp4-a-math"]
pass = ["math: done"]
timeout_ms = 6000

[package.metadata.board.tests."bin:spotpear-mini-v1"]
irqs_per_second = 43
```

`just p4 test <板型> [应用] [--release]` 只用工作区构建。命令会先复位进入 ROM 核对设备与已装应用镜像，通过后才进入验收，不写 Flash、不创建绑定。Mini v1.3 根据[本机绑定](../README.md#物理设备与本机绑定)选择原生 USB 端口，未绑定时须显式指定。`run`/`probe` 的 `--expect` 须显式配合 `--capture-ms`。此前实板验证的是固件（SRAM/Flash 路径、`b2` 心跳、RMT、双核与 DMA），不是该命令本身。

## 取用资源

入口只调用一次 `esp_hal::init`：使用 `p4-system` 时由 `p4_system::System::init(config)` 内部调用并取得 `(System, Peripherals)`，低层示例也可直接调用；随后把外设交给 `Board::<M>::new(peripherals)`（或独立示例用 `take_p4_soc!(p)` 只取 `Soc`）。`board_core::Model` 只有 `Peripherals`、`Soc` 与 `map(p) -> Board<Self>`，`Board<M>` 分为 `soc` 与 `devices`，`Model` 自身即实际设备结构；推荐解构 `let Board { soc, devices } = ...` 后把各字段移交给不同任务。板型 `M` 与 `M::map` 在编译期确定。`System::init` 不选择引脚、不启动执行器或共享定时器，也不初始化 TSENS。固件元数据中的板型名（如 `espp4-a`、`spotpear-mini`）只用于选择镜像和绑定设备，不会在运行时切换接线。

### 动态调频

`p4_system::System::init(p4_system::Config)` 是 P4 v3.x 启动核的公共入口：它以 [`p4_system::clock`](../crates/platform/p4-system/src/clock.rs) 的 `boot_clocks()` 调用 `esp_hal::init`，并按 `Config::power` 取得带策略的 `Power` 单例。默认 `p4_system::Config::default()` 为动态调频（`PowerPolicy::Dynamic`）；`p4_system::Config { power: PowerPolicy::Fixed(speed) }` 在交出请求句柄或开始总线事务前切到固定频率，之后忽略负载和最低主频请求（高于固定值的请求也不会升频）。默认应用 `beat` 在 [`device.rs`](../firmware/espp4-a/src/device.rs) 使用 `System::init(Default::default())`；其他示例沿用各自 `esp_hal::init` 配置。CPU 以 200 MHz 启动，CPLL 和 MPLL 固定在 400 MHz。对目标频率 `10 × n MHz`（`n = 9..=40`），CPU 分频比为 `40/n`，用商和余数写入整数及分数分频字段。例如 230 MHz 使用 `1 + 17/23` 分频，不需重锁 PLL。

| CPU 主频 | MEM 相对 CPU | SYS 相对 MEM | APB 相对 SYS |
| --- | --- | --- | --- |
| 90–100 MHz | /1 | /1 | /1 |
| 110–200 MHz | /1 | /1 | /2 |
| 210–400 MHz | /2 | /1 | /2 |

[切换顺序](../crates/platform/power-management/src/plan.rs)遵循 ESP32-P4 TRM §12.3.1：跨区间时先到相应的 100 或 200 MHz 整数档，再单独锁存 APB 或 MEM 分频。即使按分数分频的最短周期计算，MEM 和 SYS 也不超过 200 MHz，APB 不超过 100 MHz。PSRAM 固定为 80 MHz（`p4_system::PSRAM_TIMING`，低于 HAL 默认的 250 MHz）。选择 90 MHz 下限，为 AXI 平均频率留出 10 MHz 余量，避免在线重配 PSRAM。调频不改电压和显示时钟；其他示例沿用各自配置。

`esp-hal` 1.3 只缓存整数分频，分数档下 HAL 报告的 CPU 和总线频率是上界，不是平均值。应用用 `p4_system::clock::cpu_mhz()` 直接读取硬件生效分频；每次锁存分数档后，在退出时钟树锁前修正 ROM 的每微秒周期数。只有启动 HP hart 的前台路径修改这些分频；APB 频率会随档位变化，接入依赖总线时钟的外设时，需要重新核对时序，不能按固定 100 MHz 配置。

启动核上的协作任务通过 [`PowerManager`](../crates/platform/power-management/src/manager.rs)（`beat` 从 `System::run` 的 `Context::power` 取得）共享时钟，不从中断或其他核调用：

- `power.request_min_cpu(speed)` 返回请求句柄，`set_min` 调整下限，丢弃句柄即撤销请求。管理器取所有有效请求的最高值；动态策略下升频立即生效（总线被锁时除外），固定策略忽略最低请求。降低或撤销请求不会强制降频。`is_satisfied()` 在固定频率低于请求时为 `false`。
- `power.lock_bus()` 冻结当前 CPU/MEM/SYS/APB 分频，不指定频率，也不互斥访问外设。锁可嵌套，最后一个锁释放时只处理仍有效的升频请求。若操作必须达到指定主频，应先请求并用 `is_satisfied()` 确认，再锁定时钟。
- `beat` 在面板启动、画布与 Strip 复制（含异步 DMA2D 收尾）和 I²C 触控读取期间持有时钟锁。日常等待后缓冲和连续扫描不持有此锁。

以下是此前动态调频路径的 ESP32-P4 v3.2 临时 release 固件短测，不是 `p4-system` 整合后的新增实测：首次 UI 更新前连续自唤醒 550 ms（WFI 累计增量为 0），CPU 从 90 经 150、250 升至 400 MHz，空闲后回到 90 MHz。嵌套锁期间请求 230 和 400 MHz，撤销后者再解锁，主频从 90 直接升至 230 MHz。模拟 BPM 拖动时 360 次采样均为 400 MHz，释放后回到播放的 200 MHz，返回主页后降至 90 MHz。正式固件不含测试负载或模拟输入。

### 系统服务与最小示例

[`p4-system`](../crates/platform/p4-system/src/lib.rs) 仅针对 ESP32-P4 启动核，不依赖 `board`、具体引脚或堆。`System::init(config)` 只做 HAL 初始化、安装 `Power` 策略并返回 `(System, Peripherals)`；它不选择引脚、不初始化 TSENS，也不启动 Embassy 或共享定时器。只有把 `RuntimeParts` 交给 `System::run(parts, |ctx| ...)` 后，才通过 [`p4_system::runtime`](../crates/platform/p4-system/src/runtime.rs) 启动单核执行器，并先用 `TIMG0` timer0 经 `runtime::start_time` 启动共享时间服务；随后执行回调，回调返回后才轮询任务。动态策略在每次轮询和 WFI 返回后调用 `power.service()`，固定策略不装该钩子。`Context` 提供 `spawner`、`power`、`alarm_time`（定时服务自身的 `TaskTime`），以及留给独立截止时间的 `timer1`、`timg1`。`p4_system::time` 等外部系统接口不变；两代共享的无 HAL `p4-runtime` 位于 [`crates/platform/p4-runtime/src/lib.rs`](../crates/platform/p4-runtime/src/lib.rs)，提供按 `Hart` 隔离的执行器（[`executor.rs`](../crates/platform/p4-runtime/src/executor.rs)）、`TaskTime`/`stack_usage`（[`metrics.rs`](../crates/platform/p4-runtime/src/metrics.rs)）、`SystemMemory`/`TaskLoad`/`Sample`（[`telemetry.rs`](../crates/platform/p4-runtime/src/telemetry.rs)）、`dma` 与 PSRAM 预留（[`psram.rs`](../crates/platform/p4-runtime/src/psram.rs)）。v3 只运行启动核；v1.3 Mini 可选经 `Startup::start_worker()` 取得 `SendSpawner`，boot/worker 栈为 16/4 KiB，worker 使用独立 CLIC/执行器，两核共享时间队列与启动核的单个 SYSTIMER comparator，通过双向 IPI 唤醒，仅启动核操控 DMA、USB 和动态调频。

`Context::monitor(tasks)` 按传入的 `&'static TaskTime` 构造 `Monitor<N>`，传 `[]` 得到不统计任务负载的 `Monitor<0>`；`Monitor` 自身没有后台采样任务。`snapshot()` 立即采样，`next_second()` 等到下一个运行时间整秒再采样；不调用 `Monitor` 就不产生样本，也不读取任务计数或温度。`enable_temperature(tsens)` 仅在应用显式调用时初始化 TSENS，失败或读数超出默认 -10..80 °C 范围时采样中的温度为 `None`。CPU 占比与任务负载使用同一窗口，首样本和无效间隔为 `None`；`p4_system::memory()` 返回链接 SRAM 容量与 SP 瞬时栈采样的 `SystemMemory`，未持有的堆/PSRAM 字段为 0，由对应固件覆盖。共享的 `SystemMemory`、`TaskLoad<const N>`（每千单位墙钟的 poll 耗时）、`Sample<const N>` 定义在 [`p4-runtime::telemetry`](../crates/platform/p4-runtime/src/telemetry.rs)，`board-core` 以 `metrics` 重导出，`p4-system` 重导出它们；`demo-ui` 生产依赖 `p4-runtime::telemetry`，将 `Sample`/`TaskLoad` 固定为 6 项并重导出 `SystemMemory`。

监控示例不再使用独立固件包：ESPP4-A 的 `example:p4-monitor`（[`firmware/espp4-a/examples/monitor.rs`](../firmware/espp4-a/examples/monitor.rs)，`Board::<P4DevKit>::new`）和 Spotpear Mini 默认的 `example:spotpear-mini-monitor`（[`firmware/spotpear-mini/examples/monitor.rs`](../firmware/spotpear-mini/examples/monitor.rs)，`Board::<Mini>::new`，启动记录 PSRAM），别名均为 `system`，目标名称与默认不变。板型入口初始化后调用共用 [`firmware_common::monitor::run(system, soc, board::dropped_log_frames)`](../crates/support/firmware-common/src/monitor.rs)：通过 `Flash::new` 读取容量（不写 Flash），在 `System::run` 内创建 `Monitor`，可选启用 `soc.tsens`，每秒用 `next_second()` 输出采样与日志丢弃帧数。监控示例不启用显示、触控或无线驱动，也不依赖堆；ESPP4-A 经 UART0 TX GPIO37 输出，Mini 经 GPIO24/25 原生 USB Serial/JTAG 输出（作 defmt 串口，不占用 JTAG 通道，无 probe-rs 调试验证）。简要骨架：

```rust
use board::{Board, smartarduino::P4DevKit};
use p4_system::System;

let (system, p) = System::init(Default::default());
let Board { soc, .. } = Board::<P4DevKit>::new(p);
firmware_common::monitor::run(system, soc, board::dropped_log_frames);
```

完整的板型入口见 [`monitor.rs`](../firmware/espp4-a/examples/monitor.rs) 与 [`firmware/spotpear-mini/examples/monitor.rs`](../firmware/spotpear-mini/examples/monitor.rs)，共享入口和 `report` 任务见 [`firmware-common/src/monitor.rs`](../crates/support/firmware-common/src/monitor.rs)。完成[安全前置](../README.md#安全前置确认版本备份和分区兼容)后可用 `just p4 run espp4-a system --release --capture-ms 5200` 复测，再用 `just p4 run espp4-a --release` 恢复默认 UI；Mini 默认监控只在符合安全前置的 v3.x 上使用 `just p4 run spotpear-mini --release`，已识别的 v1.3 样板不适用。ESPP4-A（P4 v3.2）短测中，系统从 200 MHz 降至 90 MHz，持续按秒报告温度、负载、SRAM 和栈用量。该结果不代表其他板型已验证。

### 外设和任务

只用按键的函数接收 `impl Button` 即可。需要具体参数类型的 Embassy 任务可用 `board::smartarduino::Boot`，不用写出 GPIO 实现；`DebugRx`、`WirelessParts`、`TouchParts` 同理，独立的能力 trait 继续保留。

PSRAM 由固件独占管理：先以 [`Psram::new(devices.psram, timing)`](../crates/support/firmware-common/src/psram.rs)（仍为 v3 HAL 封装，预留算法与测试在 [`p4-runtime`](../crates/platform/p4-runtime/src/psram.rs)）消费独立于显示资源的原始 token（`beat` 传 `p4_system::PSRAM_TIMING`，显示示例传 `Default::default()`），再以一次 `devices.display.into_panel(|bytes| psram.reserve(bytes))` 消费整组显示资源并取得 `Panel`。`Panel::new` 在这次回调中一次取得两帧内存（2 × 819840 字节），`Panel` 拥有帧；`Psram` 仍由固件持有，供其后预留工作区/画布与类型化槽位。默认 `beat` 的 `p4_wifi::sdio::RxBuffer` 与 `network::Buffers` 通过 `reserve_slot` 从 PSRAM 独立预留，不占全局堆；`radio::Resources` 另以 `reserve(max(BUNDLE_SIZE, mux::WORKSPACE_BYTES))` 预留单一 workspace 142336 字节（`BUNDLE_SIZE = 105700`，`mux::WORKSPACE_BYTES = 2 × (3×512 + 112×512 + 12×1024) = 142336`），冷启动接收 bundle 后复用为两虚拟端口缓冲，不复制第二份。另由 `reserve_future` 在 PSRAM 预留 32 KiB，供 BLE 客户端的异步状态使用，容量和对齐在编译期检查，退出或取消时原地析构；任务头和 SDIO 驱动仍在 SRAM。上述预留均不占堆。触控导入 `board::Touch` 后使用 `devices.touch.into_controller()`；本板共用复位，只能在 `panel.start` 之后由应用调用并交给独立异步任务读取。

[`Psram::reserve`](../crates/platform/p4-runtime/src/psram.rs) 在启动期从剩余后缀切出连续区间，每个预留按 128 B 对齐：对齐填充和向上取整到 128 B 的部分都计入 `reserved_bytes()`；只清零请求的字节，填充与尾部保持未初始化，预留不回收，预留之间不共享缓存行。失败时不消耗后缀，可降级重试更小的请求。`reserve_slot<T>` 复用同一规则，要求类型对齐不超过 128 B，返回待 `write` 初始化的 `MaybeUninit<T>`。`reserved_bytes()` 是 HAL 返回的物理容量减去剩余可用区，包含 HAL 已占、对齐填充和所有成功预留，失败重试不计；它不是实时读写量或堆。

默认应用的职责划分：

- 固件（[`main.rs`](../firmware/espp4-a/src/main.rs)、[`device.rs`](../firmware/espp4-a/src/device.rs)、[`radio.rs`](../firmware/espp4-a/src/radio.rs)、[`wifi.rs`](../firmware/espp4-a/src/wifi.rs)、[`ble.rs`](../firmware/espp4-a/src/ble.rs)、[`ble_boot.rs`](../firmware/espp4-a/src/ble_boot.rs)）：负责板装配、任务/队列、堆/PSRAM 预留和链接策略；启动、时钟和采样使用 `p4-system`，`device.rs` 以 `System::init(Default::default())` 和 `system.run(soc.runtime, ...)` 接入（先解构 `Board { soc, devices }`）。进入执行器前同步创建 `p4_wifi::sdio::WirelessHost` 并校验内嵌 Wi-Fi U02C，同时从 PSRAM 预留 `RxBuffer`、`network::Buffers` 与单一 142336 字节 radio workspace；`radio::task` 在 UI 首帧后 5 秒内按先打开的 Wi-Fi/蓝牙应用或 `just p4 ble ... --app ui`/串口显式请求选择启动路径（有可解封记忆且未被先选时 5 秒后默认自动扫描并重连 Wi-Fi 一次，否则一直等首次点击）。仅当同一 SDIO 会话经 HCI 确认是兼容组合固件（包括显式授权 bundle 冷启动）时，`mux::run` 以两个虚拟端口并发运行 Wi-Fi 与 BLE，物理传输逐一串行；普通 Wi-Fi 固件或空闲链路只走 Wi-Fi 单路径并提示未启用 BLE，诊断与独立 `ble` 示例仍独占 SDHOST。默认 UI 的蓝牙应用复用 `bluetooth::interactive`，不内嵌或下载蓝牙补丁；冷启动 bundle 在 workspace 中接收后复用，不复制第二份。当前板普通 Wi-Fi 固件未启用 HCI，不构成实板双无线验证。向 `App::new` 传入 `Config { chip, core_id, brightness, memory }`（`brightness` 来自持久化恢复）和 `Monitor::snapshot()` 得到的首个 `Sample`。BOOT 映射为 `Event::Button`，由 UI 按页面处理：主页打开 Pulse（返回主页）、Pulse 切换播放/暂停、应用列表返回主页、Wi-Fi 面板返回（详情先回候选列表）、蓝牙面板返回（只收起，不主动断线）；超量程温度过滤为 `None`。UI 任务在 `app.tick` 后更新最低主频请求：有效触控、滑动惯性动画或 Pulse 多指编辑 400 MHz，Pulse 播放 200 MHz，否则不额外限制。
- [`p4-system`](../crates/platform/p4-system/src/lib.rs)（包 `p4-system`）：上述 P4 启动、[策略时钟](../crates/platform/p4-system/src/clock.rs)、按需采样，以及 [`runtime`](../crates/platform/p4-system/src/runtime.rs)（v3 HAL 定时器、`run`/`run_with_idle_hook`/`run_with_hook`、`start_time`、`Timers`、`OneShot` 与 [`runtime/alarm.rs`](../crates/platform/p4-system/src/runtime/alarm.rs)），供 `beat` 与两个监控示例复用；不依赖具体板型、引脚或堆。两代共享的执行器核心与 `TaskTime`/`stack_usage`、PSRAM 预留算法及测试在 `p4-runtime`，`p4_system::time` 等外部系统接口不变。
- [`power-management`](../crates/platform/power-management/src/lib.rs)：按启动核的非 WFI 时间和任务请求选档，管理时钟锁；[分频计划与锁存顺序](../crates/platform/power-management/src/plan.rs)仍在原处且与 HAL 无关，共享库不依赖 HAL、执行器、应用或具体板型。P4 时钟驱动在 [`p4_system::clock`](../crates/platform/p4-system/src/clock.rs)。
- [`crates/ui/demo-ui`](../crates/ui/demo-ui/src/lib.rs)（包 `demo-ui`）：Slint 节奏应用库，编译 `.slint` 并内嵌 DejaVu Sans 与 `SLINT_FONT_PATH` 的界面字形子集（字体许可见 [`SourceHanSansSC-OFL.txt`](../crates/ui/demo-ui/SourceHanSansSC-OFL.txt)），实现系统概览主页、应用列表、Pulse、Wi-Fi 面板、蓝牙 BLE 面板、节拍与触控/按键/监控事件消费，并提供主机测试；Wi-Fi 与蓝牙面板只通过请求回调提交操作，不持有无线资源。生产依赖 `slint-window`（窗口、软件双缓冲与输入）和 `p4-runtime::telemetry`，测试使用 `slint-backend` 与 `display`；不持有具体板，不初始化硬件、不调度任务，也不注册堆；主页、应用列表、Pulse 与 Wi-Fi/蓝牙 BLE 面板支持 480×800 和 480×854（无线面板底部锚定到较短窗口），不做任意尺寸自适应。应用库放在 `crates/` 是为了脱离具体板做主机测试并被其他固件/板型复用。
- [`slint-window`](../crates/ui/slint-window/src/lib.rs)：不依赖 HAL 的 `no_std` Slint 窗口库（`platform`、`input`），提供 `Ui`/`Offscreen`、软件双缓冲绘制、指针输入与 `Update`/`Slide`/`Overlay` 渲染策略；由应用提供时钟、分配器与事件策略。Mini 的 UI 详见[实板兼容性调查](p4-revisions.md)。
- [`slint-backend`](../crates/ui/slint-backend/src/lib.rs)：RGB565 Slint 渲染与裸机后端（`scene`、`slide`、`cache`、`surface`、`strip`），重导出 `slint-window` 的 `Ui`、`Offscreen`、`Update`、`Slide`，保留 PPA/Scene/Strip 与 ESPP4-A 后端；接收固件传入的 `Panel`、`Graphics`、工作区与 `embedded_hal_async::delay::DelayNs` 定时器；UI 由固件作为独立 Embassy 任务调度，只有该任务操作 Slint，按键与 `touch::Controller` 由应用持有；不依赖具体 BSP、应用、`firmware-common` 或 `power-management`，不注册全局分配器（Slint 仍需应用堆）；`display` 与 `touch` 不依赖 Slint。固件向 `p4::run` 的 `lock_bus` 参数传 `|| power.lock_bus()`，固定时钟时传 `|| ()`。

裸机异步入口在 v3 上使用 [`p4_system::runtime`](../crates/platform/p4-system/src/runtime.rs)，其底层是两代共享无 HAL 的 [`p4-runtime` 执行器](../crates/platform/p4-runtime/src/executor.rs)：按 `Hart` 隔离 `raw::Executor`、前景轮询和 WFI 计时，平台导出 `__pender` 并注入睡前准备与等待函数；v3 只运行启动核。v1.3 Mini 可选经 `Startup::start_worker()` 取得 `SendSpawner` 启动 worker：boot/worker 栈为 16/4 KiB，两核各有独立 CLIC 和执行器，共享 Embassy 时间队列与启动核上的单个 SYSTIMER comparator，通过双向 IPI 唤醒；仅启动核操控 DMA、USB 和动态调频。v1.3 的 PAC 驱动、时钟、中断、计时、片上自检和 PSRAM 初始化在 [`p4-v1`](../crates/platform/p4-v1/)，固件保留启动、任务和 USB 诊断协议。v3 的 `runtime::run`/`run_with_idle_hook`/`run_with_hook` 向 `init` 提供 `Spawner` 与 `Timers`，任务只在 `init` 返回后由单个启动核的前台循环用 Embassy `raw::Executor` 协作轮询。唤醒只设置原子 pending 标志，主循环仅屏蔽 MIE 复查 pending 后执行 `WFI`，并累计空闲微秒；不使用 SWI2，中断处理也不轮询执行器。`System::run` 在动态策略下通过 `run_with_hook` 在每次轮询完成和 `WFI` 返回后调用 `power.service()`；即使任务连续自唤醒也能调频，调频本身不增加任务或定时器。`p4_system::time`、`TaskTime` 等外部系统接口不变。

`soc.runtime`（`RuntimeParts`）交出 `TIMG0`、`TIMG1`。`System::run(parts, ...)` 消费它后才启动执行器，并调用 `p4_system::runtime::start_time(spawner, timers.timer0)` 启动单个前台定时服务任务（timer0 按 Embassy 集成任务队列的最早截止时间唤醒，`Delay`/`Timer` 共享该时间驱动），再把 `Context::timer1` 与 `timg1` 留给需要独立截止时间的应用；默认 `beat` 中 `TIMG0` timer1 与 `TIMG1` 未用。默认 `beat` 的 `radio` 任务（Wi-Fi/BLE 共用）也经共享 `Delay` 提供 SDIO 定时；SDIO 驱动接收 `embedded_hal_async::delay::DelayNs` 的延时与超时，直接使用 `p4_system::runtime` 的显示、`aic8800_probe`、`aic8800_boot` 等示例通过 `timers.into_one_shots()` 保留独占 one-shot 定时器。`async_probe` 用 timer1 的独立中断验证共享队列插入更早截止时间和取消后的重新等待，心跳和 BOOT 消抖共享 timer0。任务在主循环中协作运行，勿在其中直接执行阻塞式 SDIO 探测或长计算，`sdio_probe` 仍同步运行。默认 `beat`、两个监控示例与 11 个异步示例共用该运行时（包括 `ble_virtual`、`combo_virtual`、`coprocessor`，以及诊断/独立示例 `hci_probe`、`ble`、`bt_preflight` 和 `bt_rom`；无线诊断与独立 `ble` 示例仍独占 SDHOST，`coprocessor` 在执行器启动前独占本地 SDHOST，仅在显式协商并收到调查请求后选择 Slot 1），`sdio_probe` 维持同步。`bt_preflight` 启动后自动执行一次，无需按 BOOT；已实板通过新枚举预检，但这不证明真正断电冷启动。

```rust
use board::{Board, Button, Io, smartarduino::P4DevKit};

let (system, peripherals) = p4_system::System::init(Default::default());
let Board { soc, mut devices } = Board::<P4DevKit>::new(peripherals);
let pin = devices.io.take(0);
let pressed = devices.boot.is_pressed();
system.run(soc.runtime, |ctx| {
    // 按需把 pin、devices 的其他字段和 soc.tsens 等资源移交给任务。
});
```

`devices` 即 `P4DevKit`，其中 `boot`、`debug_rx`、`network`、`touch` 的具体类型分别为 `board::smartarduino::{Boot, DebugRx, WirelessParts, TouchParts}`；`P4DevKit` 没有 `led` 字段（绿色 LED1 直接接 3.3 V 电源）。

| 字段 | 用法 | ESPP4-A DevKit v1.1 |
| --- | --- | --- |
| `soc` | `board_core::p4::Soc`，含 `runtime`、`entropy`、`tsens`、`sha`、`flash`：`runtime` 移交给 `p4_system::runtime::run*`（或经 `System::run`），`entropy.fill` 一次填充多个缓冲区，`tsens`/`sha`/`flash` 按需移交 | `runtime` 为 `TIMG0`、`TIMG1`；默认 `beat` 经 `System::run` 用 timer0 共享前台定时服务，`radio` 任务共用同一 `Delay`，`TIMG0` timer1 与 `TIMG1` 未用；`entropy` 为 RNG 和 ADC1；`tsens` 按需交给 `Monitor::enable_temperature`（内部 `DieTemperature`）或 `board::p4::DieTemperature::new`，仅返回默认 -10..80 °C 范围内的芯片温度（非环境温度）；`sha` 交给 `radio`/Wi-Fi 凭据资源持有，`flash` 交给设置日志 |
| `devices.boot` | `is_pressed()`、`wait_for_press().await`、`wait_for_release().await`，消抖由调用方负责 | GPIO35，上拉，低电平有效 |
| `devices.debug_rx` | `Console::try_read` 立即读取可用字节 | UART0 RX（阻塞模式），TX 已移交给 `esp-log`；UART0 中断保留给 TX FIFO 续发 |
| `devices.io` | 按逻辑编号独占取走未配置的引脚 | JP2 排针，见下表 |
| `devices.network` | 提供 `board_core::p4::SdioSlot1` 契约，移交给 `p4_wifi::sdio::WirelessHost::new`（默认 `beat` 的 `radio::Resources::new` 启动期同步创建）、`p4_wifi::sdio::blocking_probe` 或 `devices.extras.sd_card.with_host`；使用后消耗 | 独占 SDHOST 和 Slot 1 接线（D0–D3 GPIO14–17、CLK GPIO18、CMD GPIO19）；GPIO54 留在板型且不驱动；经 HCI 确认组合固件由 `radio::task` 内 `mux` 以两个虚拟端口共用该 SDIO（物理传输串行），其他路径单 Wi-Fi，诊断独占；`radio::task` 启动请求前不发送无线命令 |
| `devices.graphics` | 经 `p4-graphics` 传入 `slint-backend` 或直接用于 PPA/DMA2D 绘制 | PPA、DMA2D TX0/TX1/RX0 |
| `devices.psram` | 交给 `firmware_common::psram::Psram::new` 后由固件持有，`reserve` 回调供显示与工作区预留 | 独立于 `display` 的原始 PSRAM token；时序由调用方传入，见上文 |
| `devices.display` | `into_panel(|bytes| psram.reserve(bytes))` 消费整组显示资源并返回 `Panel`，先于触控初始化 | DSI、VDMA_CH0、GPIO46 复位、GPIO47 触摸复位（保持高电平）、LEDC、GPIO24 背光；固定选择 ST7102 480×854，字段私有 |
| `devices.touch` | 在 `panel.start` 之后由应用调用 `into_controller()`，返回 `impl touch::Controller` 交给独立异步任务读取 | I2C1（300 kHz，SDA49/SCL48），GPIO50 中断脚保留未配置；字段私有 |
| `devices.extras` | BSP 的[扩展资源组](../crates/bsp/board/src/smartarduino/onboard.rs)，含 `camera`、`audio`、`sd_card`、`usb_hs`（`flash`、`sha`、`tsens` 已移入 `soc`） | 摄像头控制与 LP I2C、音频（I2C0/I2S0/AHB DMA_CH0）、TF 卡 Slot 0 引脚、USB HS；`devices.extras.sd_card.with_host(devices.network)` 与无线互斥 |

热函数与 SRAM 链接：

- [`ram-hot`](../crates/support/ram-hot/src/lib.rs) 的 `#[ram_hot]` 不接受参数。它在裸机上将标记的同步函数放入 `.text.ram_hot` 输入节并禁止内联。优先标记绘制循环等热点入口，让逐像素的小函数内联到调用方。标记不会自动迁移被调函数或数据，不能保证关闭 Flash 读取后仍能安全执行。用法见 [`slint-backend`](../crates/ui/slint-backend/src/surface.rs) 和 [`p4-graphics` 的 PPA/DMA2D 驱动](../crates/platform/p4-graphics/)。
- release `beat` 由 [`build.rs`](../firmware/espp4-a/build.rs) 在裸机链接参数中加入 [`ram-hot.x`](../firmware/espp4-a/ram-hot.x)：`.ram_hot` 收集 `*(.text.ram_hot .text.ram_hot.*)` 放入 `RWTEXT`（片上 SRAM），不使用 `KEEP` 强制保留未引用的输入节。脚本断言 `.ram_hot` 与 Slint 选择结果非空，并要求 `SIZEOF(.stack) >= 96K`，即至少保留 96 KiB 栈。
- 第三方 Slint 与运行库符号无法逐个注解，仍由链接器选择器放入 `.ram_dependencies`：Slint 核心/软件渲染符号、分配器（`linked_list_allocator`、`embedded_alloc`、`__rust_*alloc`）以及 `esp_hal`/`esp_sync` 同步路径。选择器依赖编译器与 Slint 的符号命名，升级时需复核；该机制不扩大堆，也不改动 PSRAM 帧。

### 亮度设置持久化

默认应用 `beat` 的设置由 [`crates/support/settings`](../crates/support/settings/src/lib.rs) 的无堆日志保存，含亮度与可选的已记住 Wi-Fi 凭据；Flash 布局常量见 [`firmware_common::flash_layout`](../crates/support/firmware-common/src/flash_layout.rs)。在 16 MiB 默认布局中，它独占 factory（`0x10000`，长 `0xfa0000`）之后未分区的 `0xfb0000..0xfc0000`（64 KiB），不修改分区表，也不占用 NVS；`p4` 仅在分区表匹配该布局时接受镜像。更换分区布局、整片擦除或对该区执行其他写入前须先备份。Spotpear Mini 不写设置区。

启动时只读扫描，不格式化；分区布局不符、启用 Flash 加密或遇到陌生数据时禁止写入。每条记录固定 64 字节，兼容 v1（仅亮度，5–100%，默认 60%）与 v2（亮度加 40 字节 AES-256-KW 封装的 PMK），不保存 SSID、明文密码或明文 PMK。首帧前恢复亮度，拖动时立即生效；变化稳定 2 秒后再保存，相同值不重复写入；凭据行为见[无线参考](wireless.md#默认应用-beat-的-wi-fi-卡片)。

凭据封装由 `soc.sha` 交给固件的 SHA token 和 [`Vault`](../firmware/espp4-a/src/credentials.rs) 完成，只使用 P4 ROM 和 KEY5 现有读写保护：检查 KEY5 用途为 `HMAC_UP` 且读/写保护已设，以域标记、设备基础 MAC 和原始 SSID 经 ROM HMAC 派生 AES-256-KW 包装密钥，不改 eFuse。用途/保护不符或初始化自检失败时禁用凭据存储，不自动重连，仅允许手动连接且不写凭据；未启用安全启动时无法防恶意固件或回滚。

[保存任务](../firmware/espp4-a/src/persistence.rs) 在单核执行器上避开触控、显示拷贝和 SDIO 传输。Flash 操作本身同步，每次只追加一条 64 字节记录或回收一个非活动区的 4 KiB 扇区。两个 32 KiB 区轮换，写入带 CRC 的正文并读回验证后才写提交字。忘记网络与覆盖都追加新记录，不立即物理擦除 Flash；物理擦除仅用于回收非活动区扇区。掉电时未提交的记录不生效，下次启动恢复最近的有效记录；写入失败后本次运行停止保存。

## ESPP4-A 的 IO 与共享资源

`io.take(n)` 使用从 0 开始的逻辑编号。调用成功后得到 `AnyPin`，重复取用或越界会返回 `None`。跨板应用可沿用逻辑编号，外部接线需按各自 BSP 的表调整。

| 逻辑 IO | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 | 11 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPIO | 0 | 1 | 6 | 7 | 8 | 12 | 13 | 20 | 22 | 23 | 51 | 52 |
| JP2 脚位 | 50 | 49 | 44 | 43 | 42 | 38 | 37 | 36 | 34 | 33 | 9 | 8 |

映射依据为[开发板介绍](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/docs/02_开发板介绍.md)和[原理图](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/hardware/ESP32-P4_DevKit_v1.1.pdf)。通用排针集合避开板载功能、外部 JTAG 与启动配置相关引脚。GPIO53 的唤醒用途存在资料差异，GPIO54 的复位极性和时序未确认，两者都不主动驱动。详见[无线硬件资料](wireless.md#硬件事实与来源)。

- TF 卡 Slot 0 和无线 Slot 1 共用唯一的 SDHOST。默认 `beat` 在启动期同步创建 `p4_wifi::sdio::WirelessHost` 接管 `devices.network`（`SdioSlot1` 契约中的 Slot 1）；经 HCI 确认的兼容组合固件由 `radio::task` 内 `mux` 在同一会话上用两个虚拟端口并发运行 Wi-Fi 与 BLE（物理传输逐一串行，不建立第二个 SDHOST），当前普通 Wi-Fi 固件未启用 HCI，只走单 Wi-Fi 路径；诊断与独立 `ble` 示例仍独占 SDHOST。`devices.extras.sd_card.with_host(devices.network)` 将控制器交给 TF 卡，消耗同一资源，此后无法再构造 `WirelessHost` 或做 SDIO 探测，无线与 TF 卡互斥。GPIO54 留在板型且不驱动。
- [`crates/connectivity/bluetooth`](../crates/connectivity/bluetooth/src/lib.rs) 是无堆 `no_std` BLE 中心主机库（Trouble host 0.8 + `bt-hci` `ExternalController`），只负责 HCI 传输桥接、扫描、连接、GAP 读取与断开；不持有 SDIO、引脚或执行器。默认 UI 蓝牙应用与 [`espp4-a-ble`](../firmware/espp4-a/examples/ble.rs) 共用 `ble_boot`；仅经 HCI 确认的兼容组合固件才由 `radio::task` 经 `mux` 与 Wi-Fi 并发（物理传输逐一串行）。默认 UI 不下载或内嵌蓝牙补丁，`just p4 ble espp4-a [--peer ...]` 及 `--app ui --release` 只复位并发送校验请求，不烧录；热接管只尝试已运行且空闲的兼容 SDIO combo，当前普通 Wi-Fi 固件未启用 HCI，不支持该路径；冷启动需授权 bundle 与已确认基址，且仅支持 `Scan`、不支持 `--peer`。尚无实板射频或实板双无线验证，主机 Bumble 联测通过；命令、扫描限制和错误回退见[无线模块参考](wireless.md#ble-中心设备)。
- [`ble_virtual`](../firmware/espp4-a/examples/ble_virtual.rs)（别名 `ble-virtual`）把 BLE 主机栈放在 P4，并经 UART0 实时转发 H4 到电脑 Bumble 内存链路；不使用 SDHOST、AIC、系统蓝牙或射频，也不依赖组合固件。先用 `just p4 flash espp4-a ble-virtual` 更新应用，再用 `uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a` 复位运行（不烧录）。P4 v3.2 已跑通虚拟扫描、连接、GATT 设备名读取和断开，不代表 AIC 射频可用；见[无线模块参考](wireless.md)。
- [`combo_virtual`](../firmware/espp4-a/examples/combo_virtual.rs)（别名 `combo-virtual`）只接管普通 Wi-Fi 热态（实板被动 Wi-Fi 扫描 + 电脑 Bumble 虚拟 BLE，经生产 `mux` 并发），不能当成板载 BLE 射频。先用 `just p4 flash espp4-a combo-virtual --release` 更新应用，再以 `--app combo-virtual --release` 运行 `ble-virtual` 命令复位（不烧录）；细节见[实板 Wi-Fi 与虚拟 BLE 并发](wireless.md#实板-wi-fi-与虚拟-ble-并发)。
- `devices.debug_rx` 仍为阻塞式 UART0 RX（`try_read`），不要改为异步 RX；UART0 中断保留给 `esp-log` 的 TX FIFO 中断续发，不能另装 UART0 中断处理。默认以及硬件示例保持同步输出；UI 在 `device.rs` 调用 `board::p4::set_buffered_logging(true)` 后，每次 `esp-log` 写入暂存到 512 B 无堆队列，以一次 `flush`（一帧记录）为提交边界，队列空间不足时回滚并丢弃整条新帧，累计丢弃帧数由 `board::dropped_log_frames()` 查询；panic 关闭缓冲，先同步排空已提交帧再直接写日志，不依赖中断。
- [板商配置](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/components/espp4_a_boards/esp32_p4_devkit/board_devices.yaml)中显示和触摸共用 ST7102，触控使用与 ST7123 兼容的协议，参见 [Espressif ESP LCD Touch ST7123 1.0.2 说明](https://components.espressif.com/components/espressif/esp_lcd_touch_st7123/versions/1.0.2/readme)。板商配置的触控时钟为 100 kHz，7 位地址 `0x55`；当前 BSP 的 I2C1 设为 300 kHz，低于 [ST7123 TDDI Interface Protocol V01.11 §5.3.4](https://dl.espressif.com/AE/esp-iot-solution/ST7123+TDDI+Interface+Protocol+V01.11.pdf) 的 400 kHz 上限，ST7102 仅与该协议兼容。`devices.display.into_panel(...)` 接管 GPIO47（TDDI 触摸复位，作为共享 enable 在显示会话期间保持高电平）；`devices.touch.into_controller()` 必须在 `panel.start` 之后由应用调用，使用 I2C1（SDA49、SCL48）。BSP 选用 [`touch::st7123::St7123`](../crates/drivers/touch/src/st7123.rs)，应用通过 [`touch::Controller::read()`](../crates/drivers/touch/src/lib.rs) 异步读取 `touch::Report`（状态无更新时直接返回 `Unchanged`），无需解析芯片寄存器。多指以 ST 槽号作为触点 ID；`Report::Contacts` 最多容纳 10 个协议槽，槽数取自芯片只读能力值（1–10）并在首次有效坐标读取后缓存，后续无更新时保留，I2C 错误、复位请求或读取被取消后重新获取；10 是协议上限，不代表硬件实测可同时识别数。面板启动后才启动触控，触控由独立异步任务读取；在线空闲以 16 ms、跟踪（含多指）以 8 ms 为最早轮询间隔，单次读取 25 ms 超时或出错时取消当前手势并 1 s 后重试。固件通过 `render_permit` 让同步绘制与触控读取共用异步互斥锁，避免低频重绘阻塞已经开始的读取。取得互斥锁后才锁定时钟并开始 25 ms 计时。等翻帧、DMA 和事件入队时均不持有绘制互斥锁；同步绘制仍可能延后下一次轮询。不配置 GPIO50，也不依赖中断极性；显示与触控引脚均为 BSP 私有，坐标按面板原生 480×854 竖屏直接使用，不做镜像或交换。相机与显示共用 MIPI 供电。相机当前只提供控制引脚和 LP I2C，尚无 CSI 数据通路。
- 无屏应用可直接传入 `p4_graphics::Probe { layout, buffers: [source, destination] }`，两个缓冲区都是完整的 RGB565 图像，布局用 `Layout::new(width, height)` 校验。`Ppa::new` 会改写探测用的前 6 行。异步复制接管源和目标（可直接用两个独占的 `&'static mut [u16]`），直至传输完成或取消时排空通道。`display` 适配 `&mut Panel` 和 `Frame`，Slint 不必自己管理这些转换。这里的 DMA2D 是矩形复制，不是任意字节的 GDMA。
- `devices.graphics` 的 [`Graphics` / `Ppa`](../crates/platform/p4-graphics/src/ppa.rs) 由 `p4-graphics` 提供，独占 PPA 与 DMA2D TX0 / TX1 / RX0（TX0 背景/复制源、TX1 alpha、RX0 输出），独立于显示的 VDMA。它们基于 v3 HAL（`esp-hal` 1.3）的 `Srm` 持有时钟和外设，运行 BLEND 引擎的[固定颜色 FILL](https://github.com/espressif/esp-idf/blob/d56cde364e78001559e8c413416f38018627432e/components/esp_driver_ppa/src/ppa_fill.c)和 A8 掩码 + RGB565 背景/输出的 BLEND，不运行缩放；窗口复制走 DMA2D sibling TX0/RX0 M2M 的同 stride RGB565 窗口，不经过 PPA（参考 [async_color_convert_dma2d.c](https://github.com/espressif/esp-idf/blob/d56cde364e78001559e8c413416f38018627432e/components/esp_driver_dma/src/async_color_convert_dma2d.c)）；源横纵起点均可与目标不同（横起点按像素对对齐，例如切页快照或高于面板的滚动 Strip），输入与输出仍保持同宽同 stride，并按 128 字节缓存行波段准备描述符、写回源并失效目标 cache。仅在首次绘制前（两帧仍空闲）对两帧前 6 行做破坏性探测并清零，依次探测 FILL、BLEND 和复制；Flash 加密或布局（宽至少 76、高至少 6、宽偶数）不满足时不启用。FILL 探测失败不启用加速，BLEND 或复制探测失败（含暂存不足）只停用对应路径并保留其余路径。
  - PPA FILL/BLEND、首帧和小块复制仍同步完成，等待 DMA 停止后才返回。1024–8191 像素的画布到后缓冲窗口走同步 DMA2D；至少 8192 像素（右边界对齐像素对）改用 DMA2D 的 RX0 EOF/错误与 TX0 错误中断等待，经 `embedded_hal_async::delay::DelayNs` 提供 20 ms 超时，等待期间可让出其他任务。数据有效前停止通道、等待 AXI 排空并失效相关 cache（超时 20 ms 或 DMA 报错时同样处理）；1 ms 内无法安全复位则软件复位。失败时回退 CPU：FILL 运行时报错停用整个加速器，BLEND 或复制报错只停用对应路径，未完成的大块复制由 CPU 复制整个窗口。
  - [`Scene`](../crates/ui/slint-backend/src/scene.rs) 在首帧点亮前同步两块扫描缓冲。连续播放时，Slint 用 `ReusedBuffer` 在独立画布上提前画下一帧；等 VDMA 交还后缓冲，才从画布复制最近两次提交的脏区。复制窗口左右扩至画布内的像素对：小于 1024 像素由 CPU 同步复制，1024–8191 像素走同步 DMA2D，至少 8192 像素走 RX0 EOF/错误与 TX0 错误中断等待（经 `DelayNs` 20 ms 超时，等待可让出任务，数据有效前 drain 并 cache invalidate），失败均回退 CPU 复制整个窗口。无画布时等后缓冲可用后再用 `SwappedBuffers` 直接绘制；仅 Strip 变化时也重放上一帧 Slint 脏区。切页滑入后调用 `Scene::invalidate_scanout` 触发双帧恢复：接下来的两次实际提交各整帧复制最新场景（中间跳过的空闲帧不消耗次数）。`Prepared::Copy` 的画布到后缓冲复制和后续 Strip 合成由 `lock_bus` 冻结当前时钟，不覆盖等后缓冲、连续扫描或帧等待。
  - [`Strip`](../crates/ui/slint-backend/src/strip.rs) 是与主窗口同 stride 的通用 RGB565 不透明叠加缓存，存储独立于双帧和持久画布；应用通过 `show` 在视口完整落在缓存与窗口内时只重画失效 tile 并记录变化，`hide` 或滚动/内容变化经 `take_changed` 让仅叠加层变化的帧也重放主场景脏区，显示时在主场景复制后由 `Ppa::copy_rect_to_frame` 按不同横纵源偏移走 DMA2D 中断等待或回退 CPU 覆盖视口。Wi-Fi 面板的 [`ListCache`](../crates/ui/demo-ui/src/wifi.rs) 用 `slint-window` 的 `Offscreen<NetworkTile>` 按 89 像素行高把新暴露卡片画入 Strip，缓存命中直接复用，按下状态只使对应行失效；面板未打开/未就绪/已选中、行数不足或超过 24、或 Strip 放不下时隐藏缓存。应用列表与主页、打开或返回应用时约 220 ms 横向滑入：复用非活跃 Strip 保存离场页快照，按经过时间缓动逐帧以两段全宽横切片合成前后两页；无持久画布、Strip 放不下整帧或正在显示、出现覆盖层或新导航请求时不播放并取消动画。滑动中的新触摸被取消并抑制到释放，避免按下与松开落在不同页面造成误点。
  - [Slint 绘制适配](../crates/ui/slint-backend/src/surface.rs)只向内对齐 RGB565 像素对；对齐后宽度至少 32 像素、面积至少 1024 像素才尝试 FILL，边缘余下的单像素交给 CPU。BLEND 用于 A8 字形/alpha 掩码，面积至少 512 像素且不超过暂存容量；背景 RGB565 与 alpha A8 先暂存到独立 PSRAM scratch，DMA 只写暂存区，成功后才把可见区域回写到帧缓冲，失败保留原帧并回退 CPU。FILL 同步以覆盖目标的 128 字节缓存行为单位（480 宽即偶数行对），实际 DMA 只写请求区域。
  - [`RenderCache`](../crates/ui/slint-backend/src/cache.rs) 使用独立于双帧缓冲和全局堆的 PSRAM 预留区：圆角掩码仅支持整数半径 1–24（13824 字节），未裁切的小数坐标圆角按 Slint 1.19 边界取整后复用缓存，32 个字形槽每槽 2048 像素 × 3 字节（A8 + RGB565，共 196608 字节）；内容校验命中直接复制，存储不足只禁用对应缓存。固件在启动期向 `psram.reserve` 为 `Resources.workspace` 按降级顺序尝试：完整布局为 `RASTER_BYTES` 222720 字节（`Ppa::SCRATCH_BYTES` 12288 + `RenderCache::BYTES` 210432）+ 819840 字节持久画布 + `demo_ui::App::STRIP_BYTES` 2050560 字节（24 × 89 × 480 × 2）；空间不足时先放弃 Strip，只保留光栅工作区与持久画布；再不足则只保留 `RASTER_BYTES`；仍不足则传入空切片。`slint-backend` 按长度拆分存储：画布不足一帧时改用 `SwappedBuffers` 直接绘制，工作区不足时截断或禁用对应缓存与 BLEND，Strip 空间不足时 `Strip::fits` 失败并由应用隐藏缓存。链接脚本的 96 KiB 栈下限保持不变。
  - 默认应用 `beat` 由 [`firmware/espp4-a/src/device.rs`](../firmware/espp4-a/src/device.rs) 创建任务和事件队列实例并调度独立 Embassy UI 与 `radio` 任务（Wi-Fi/BLE 共用，经 HCI 确认组合固件时由 `mux` 提供两个虚拟端口）；[`crates/ui/demo-ui`](../crates/ui/demo-ui/src/lib.rs) 消费触控、按键、监控与无线事件，不持有具体板或队列实例。BOOT 由独立任务按 25 ms 消抖；触控与 BOOT 事件经无堆、容量 16 条的有界队列按序交付 UI 任务，队列满时等待，相邻同指移动可合并但不跨按下、释放、取消和按键。`device.rs` 用 `ctx.monitor([...])` 创建 `Monitor<6>`，`snapshot()` 作为首样本交给 `App::new`；`monitor` 任务仅在 `next_second()` 后发送 `Event::Sample`，`Monitor` 自身无后台采样任务，温度仅在 `enable_temperature` 成功后按采样读取。`SystemMemory` 由 `p4_system::memory()` 提供 SRAM/SP 栈采样，并由固件覆盖堆与 PSRAM 启动统计；共享类型在 `p4-runtime::telemetry`（`board-core` 以 `metrics` 重导出），`demo-ui` 直接依赖 `p4-runtime::telemetry`，将 `Sample`/`TaskLoad` 固定为 6 项并重导出 `SystemMemory`。`App::tick(&EVENTS, view, now_ms)` 消费事件并刷新主页（采样与显示有延迟），再由 `App::paint_strip` 按需准备列表缓存。
  - 显示扫描可与 CPU 绘制下一帧重叠；Slint 绘制、PPA FILL/BLEND 与首帧/小块复制仍同步，大块画布复制通过中断等待可让出任务，UI 日志经 512 B 无堆队列由 UART0 TX FIFO 中断续发，不是完全并发。`delay_ms == 0` 或存在活跃动画时，成功提交后立即进入下一轮等待 VDMA 交还后缓冲，动画节奏跟随扫描翻帧；否则等待事件或定时器。
  - 系统概览主页使用中文标签：负载为启动核采样窗口内总非 WFI 时间占比（含中断等），不是双核占用；`界面`/`触控`/`定时`/`按键`/`采样`/`无线`分别为 UI、触控、前景定时服务、BOOT、采样和 `radio` 任务每次 poll 的墙钟耗时累计/采样窗口（含打断时的 ISR，不等于总负载）。`SRAM 静态预留` 为链接可用 SRAM 区（不含 cache 与 ROM 预留）扣除栈预留，含全局堆预留，不可与全局堆相加；`栈采样` 读取 SP 瞬时用量，不是高水位。`全局堆` 仍报告全局应用分配器 `HEAP.used()`/上限，包含所有分配器客户端，不代表全部片内 SRAM；`PSRAM 预留` 仍报告启动期成功预留总量/物理总容量，含义见上文 PSRAM 预留规则，不是实时读写量或堆。固件把 `soc.tsens` 按需交给 `Monitor::enable_temperature`（内部为 `board::p4::DieTemperature`）；只在采样时读取，读数超出默认 -10..80 °C 范围或无效时 `celsius` 为 `None`，界面显示 `--`。
  - 以下是此前 UI/DFS 路径的 ESP32-P4 v3.2 临时 release 固件短测：用 `mcycle` 对照约 15 ms 的系统计时窗口逐档核对频率；另用正式切换路径交错设置 32 档，硬件生效分频回读均符合预期。向事件队列注入 360 帧模拟 BPM 拖动（非真手指）时 CPU 为 400 MHz，拖动中两个完整的 120 次提交窗口为 60.0 和 60.2 次/s，均无超过 25 ms 的后缓冲就绪间隔。释放后 `400 → 220 → 200 MHz`，回到主页后降至 90 MHz，未观察到扫描错误。这不是面板刷新率、长稳或功耗测试，正式固件不含注入逻辑。
  - 早先在 100 MHz 下刻意在真实 I2C 读取开始时触发主页重绘 9 次，读取耗时 316–331 µs、无超时；早先 200/400 MHz 下的 FILL、BLEND、同步 DMA2D 记录也只代表当时的配置。预热后 `BLEND 0 masks` 本身不表示加速失效；软件回退和探测失败以 `probe failed`、`disabling` 日志为准；启动自检不替代全屏逐像素比对。
- [`crates/platform/p4-graphics/`](../crates/platform/p4-graphics/) 是无面板依赖的 RGB565 图形库：提供布局、暂存、`Mask`/`Accelerator` 接口，以及 v3 HAL 的 PPA/DMA2D 操作（`Graphics`/`Ppa`），不依赖 `display`、板级 BSP、执行器或 Slint；不用于 Mini v1.3 路径，也不代表早期芯片支持 DMA2D。
- [`display`](../crates/drivers/display/src/lib.rs) 只负责面板与帧缓冲适配并保留显示相关 API：根模块定义 `Profile`/`Command`/`Timing`，[`st7102::PORTRAIT_480X854`](../crates/drivers/display/src/st7102.rs) 是板商 4.96 寸 ST7102 配置（480×854 RGB565 竖屏、2 × 440 Mbps、目标像素时钟 36 MHz），[`p4::{Panel, Display, Frame, Backlight}`](../crates/drivers/display/src/p4/mod.rs) 负责 DSI/VDMA 扫描输出与背光；RGB565 布局、`Mask`/`Accelerator` 与 PPA/DMA2D 操作在 `p4-graphics`。BSP 的 `devices.display.into_panel(...)` 固定选择 `st7102::PORTRAIT_480X854`，接管 DSI、VDMA_CH0、GPIO46 复位、GPIO47 触摸复位（作为共享 enable 保持高电平）和 GPIO24 背光；`Panel::new` 只通过调用方传入的一次预留回调取得两帧内存（2 × 819840 字节），不使用堆；`Panel`、`Display` 与 Slint 的延时/超时使用 `embedded_hal_async::delay::DelayNs`。PSRAM token 所有权与预留规则见上文；Slint 应用的光栅工作区、持久画布与可选 Strip 由固件在启动期直接向 `psram.reserve` 预留，空间不足时按上文顺序降级。
  - `Panel::start` 复位并初始化面板。ST7102 的初始化序列只写，不请求 DCS 写 ACK：实板曾在请求 ACK 时出现 `DPHY_ERRORS_2` 并阻塞后续命令。逐包异步检查命令和写载荷 FIFO 排空，超时返回带命令、FIFO、PHY 和主机状态的 `CommandTimeout`；排空本身不证明面板收到命令。确认 VDMA 开始读帧后等待两次 VSYNC；`slint-backend` 在 `lock_bus` 内调用它，冻结启动期间的当前时钟。第一次可能是已挂起的事件，第二次才能确认扫描仍在进行。此后才按初始占空比点亮背光，释放 `Display` 时先关闭背光。
  - `display::p4::Backlight` 独占 LEDC，使用定时器 0 / 通道 0，40 MHz XTAL 二分频、12 位计数，约 4.88 kHz。GPIO24（LCD_SW）直连 [LP3321](https://www.lowpowersemi.com/Product-detail/9-LP3321) 的高有效 EN。`Display::set_brightness` 设置 0–100% 占空比，不改动帧缓冲；主页范围为 5–100%（默认 60%），最小 5% 避免误触全黑；变化稳定 2 秒后持久化，见[亮度设置持久化](#亮度设置持久化)。
  - `Display::next_frame` 消费 `Display` 并等待上次切换完成才返回 `Frame`；`Frame::commit` 提交换帧并归还 `Display`，`Frame::skip` 跳过提交也归还 `Display`，避免遗忘等待中的 future 后复用仍在 DMA 的帧资源。不再绘制时，可用 `Display::wait_for_commit` 单独确认最后一次切换。
  - `Display::take_errors` 读取主机状态和桥接器欠载标志，只显式清除后者，不清除 HAL 的 VSYNC 标志。`CommitTimeout` 和 `VsyncTimeout` 都携带 `Option<ScanErrors>` 快照，见[显示验证](../README.md#验证-st7102-显示)。
- BSP 为显示分配 `VDMA_CH0`，为 I2S 音频分配 AHB `DMA_CH0`。这两项是软件选择。`P4DevKit::map` 只初始化 UART-DEBUG 和 BOOT，其余资源（包括显示、触控、音频和无线）以未配置状态移交；构造和字段访问不会启动它们或 DMA。

## Spotpear Mini 的资源与限制

**已识别的 Mini 样板为 v1.3，默认 `system` 只面向 v3.x；v1.3 须显式选 `mini-v1`（或同 bin 别名 `mini-ext`）或独立 Flash-only bin `ui`（`spotpear-mini-ui`）。** [`firmware/spotpear-mini`](../firmware/spotpear-mini/Cargo.toml) 提供上述目标，启动方式和时钟驱动不同。`mini-ext` 是 `mini-v1` 同一 bin 的别名；`ui` 是仅从 Flash XIP 运行的独立 bin，`just p4 check spotpear-mini ui --release` 离线检查。v1.3 的 PAC 驱动、时钟、中断、计时、片上自检、PSRAM 初始化与可选 worker 启动在 [`crates/platform/p4-v1`](../crates/platform/p4-v1/)，固件保留启动、任务和 USB 诊断协议：

| 芯片 | 入口 | 定时与日志 |
|---|---|---|
| v1.3 | [`mini-v1`](../firmware/spotpear-mini/src/v1/boot.rs)（别名 `mini-ext`），同一 ELF 支持 SRAM 和 Flash 布局，可选双核 worker | [`p4-v1`](../crates/platform/p4-v1/) 的 SYSTIMER、CLIC/IPI、[片上温度、动态调频、PSRAM 与启动/任务诊断](p4-revisions.md#mini-v1-采样字段)、USB 文本，不链接 v3 HAL；无线诊断仅 Flash + USB 显式触发 |
| v1.3 | [`ui`](../firmware/spotpear-mini/src/ui_main.rs)（独立 Flash-only bin `spotpear-mini-ui`，别名 `ui`），仅 Flash XIP | 同上（`p4-v1`），Slint UI 经 EXT 屏与触控；Wi-Fi/BLE 仅在首次 UI 请求时接线 GPIO14–19，共用单个 SDIO 所有者，WPA2 PBKDF2 用第二核 worker |
| v3.x | [`system`](../firmware/spotpear-mini/examples/monitor.rs)，板型默认示例 | HAL TIMG、USB `defmt`，启动时检查 PSRAM |

`just p4 check spotpear-mini mini-v1 --release` 离线检查同一 ELF 的 factory 应用与 SRAM 载荷（96 KiB 窗口，boot/worker 栈 16/4 KiB，静态载荷上限 76 KiB）；`just p4 check spotpear-mini ui --release` 离线检查独立 Flash-only UI bin。布局、启动路径与实板验证见[实板记录](p4-revisions.md#双核-sram-下载与-flash-启动实测)。v1.3 的 `mini-v1`、`mini-ext` 和 `ui` 设备操作要求工作区构建，不能用 `--elf`。已有本机绑定时工具自动定位唯一匹配的原生 USB 端口，匹配不到或匹配不唯一时停止。未绑定时须用 `--port` 或 `ESPFLASH_PORT` 指定端口，指定端口仍会核对已有绑定。`test` 先复位进入 ROM 核对设备与已装镜像，通过后按元数据 `irqs_per_second = 43` 验收，不写 Flash、不建绑定；`ram` 同样严格验收并尝试复位恢复；`run` 烧录并仅监视，默认采集 10 s 原始 USB 文本（`--capture-ms`/`--expect` 可覆盖，`--expect` 须显式配合 `--capture-ms`）。`flash`/`run` 仍要求原厂布局、完整 32 MiB 备份和 rev1 RAM stub；`check`/`flash`/`run` 均拒绝 `--flash-mode rom`。plain `mini-v1` 的 `probe` 保持原只读布局核对，`mini-ext` 的 `probe`/`net` 会校验绑定和已装镜像，仅 Flash + USB 显式触发 Slot 1 GPIO14–19 探测（不驱动 GPIO54），RAM 只跑旧自检；实测详见[mini-ext](p4-revisions.md#mini-ext-实测)。`ui` 默认不占用 GPIO14–19，仅在首次 UI 无线请求时接上 Slot 1 并建立 EXT 会话，仍不驱动 GPIO54。

[`board::spotpear::Mini`](../crates/bsp/board/src/spotpear.rs) 对应 Spotpear ESP32-P4 Mini（32 MiB Flash、32 MiB PSRAM），字段为 `boot`、`debug_rx`、`psram`、`rgb_data`、`rmt`、`rmt_tx`、`sdhost`、`usb_hs` 与 `p3`，不假定接有显示、触控或无线模块。

- `boot`：GPIO35，上拉，低电平有效。
- `debug_rx`：GPIO24/25 原生 USB Serial/JTAG 的串行接收半部，实现 `Console::try_read`。发送半部通过 512 B 无堆队列和 USB 包发送完成中断输出 `defmt`，不等待主机打开端口；队列满时丢弃整条新日志，并在监控中报告累计丢帧数。即使 panic 也不阻塞等待 USB，因此最后一条日志可能不完整。对 v3.x HAL 应用，未绑定时主机仅在唯一 USB 串口为 `303a:1001` 时自动选择。
- `rgb_data`/`rmt`/`rmt_tx`：v3 BSP 仅预留 GPIO10 和 RMT TX0。v1.3 `mini-v1` 的 Core 0（启动核）用 RMT TX0 的 40 MHz 晶振时钟驱动板载 WS2812B，并在共享定时器上运行 40 Hz 动画任务；Core 1 原有每秒节拍经 `system` 校验后才允许动画。正常时 4 s 呼吸并循环青绿、冰蓝、淡紫渐变，运行时按住 BOOT 平滑融入暖色、松开恢复；节拍超时或序号异常常红。灯珠锁存最后一种颜色，RMT 发送完成只证明外设执行了波形，不能回读颜色；这不是看门狗。详见[复用 v1.3 平台](p4-revisions.md#复用-v13-平台)。
- `p3`：扩展排针 P3 引脚 3–12，按物理顺序为 GPIO7、8、14–19、6、54；GPIO7/8 与 P2 共用。P3 是扩展排针，不是板载 SDIO 设备；只有 `mini-ext` 诊断或 `ui` 首次无线请求才占用 GPIO14–19，GPIO54 不驱动。
- `psram`：32 MiB 原始 PSRAM token；默认监控示例启动时记录 PSRAM 容量与预留。Mini 不写设置区。

### Mini 的板载 JTAG

Type-C 上的 JTAG 和串行日志是同一 USB 设备的不同接口，不需要把 GPIO2–5 另接调试器。需确认实板允许内置 JTAG，且主机具备 USB 访问权限。使用乐鑫版 [OpenOCD 的内置适配器配置](https://github.com/espressif/openocd-esp32/blob/master/tcl/board/esp32p4-builtin.cfg) 和支持 RISC-V 的 GDB，**连接调试器可能暂停 CPU**。以下假设板上已运行相同发布版镜像、只接一块调试目标；不执行 `load`、复位或烧录：

```sh
# 终端 1
openocd -f board/esp32p4-builtin.cfg
# 终端 2，使用与板上程序完全一致的 ELF
gdb target/riscv32imafc-unknown-none-elf/release/examples/spotpear-mini-monitor
```

在 GDB 中用 `target extended-remote localhost:3333` 连接，暂停后用 `bt` 查看调用栈，`continue` 恢复运行，`detach` 断开。`just p4 monitor spotpear-mini --release` 仅以 USB 纯文本监听串行日志，不主动复位，不启动调试器。当前仅离线检查 ELF 符号，未验证实板 JTAG。

## 加入另一块 P4 板

1. 按板卡型号和版本核对原理图、调试接口、启动电平、Flash 布局、网络模块固件和芯片 revision。主机 `p4` 工具要求 ESP32-P4 revision ≥ v3.0（当前面向 v3.x），按板型元数据的 `console` 辅助选择串口，严格匹配 `flash_mib`（16 或 32）和 espflash 4.7 默认 factory 分区布局；两种容量下 factory 上限均为 `0xfa0000`。工具只更新已部署的 factory 应用，不负责首次部署，不安装引导程序或写分区表，也不支持安全启动、安全下载或 Flash 加密；换板前需单独确认兼容性。
2. 在 `crates/bsp/board/src/<厂商>/` 实现带 BSP 的板型模块，或仅依赖 `board-core` 在本地实现 [`Model`](../crates/bsp/board-core/src/lib.rs)；`Model` 自身即实际设备结构，`map(peripherals) -> Board<Self>` 返回 `Board { soc, devices }`。不存在的设备直接不放入结构，不需要用 `()` 占位；需要屏幕或触控的应用可对具体设备类型约束 `Display` 或 `Touch`，网络资源可转换为 `SdioSlot1`。在 `Model::map` 中用 `board_core::take_p4_soc!(p)` 取出 `Soc`（只移走 `TIMG0/TIMG1`、`RNG/ADC1`、`TSENS`、`FLASH`、`SHA`，其余 HAL 外设仍可分配）；也可复用 [`board_core::p4`](../crates/bsp/board-core/src/p4.rs) 的 `Soc`、GPIO 按钮/状态灯、UART 接收和 `SdioSlot1` 资源契约，能力 trait 继续保留。无屏板型只依赖 `board-core` 即可实现 `Model`；不定义 `Model` 的固件也可直接用 `take_p4_soc!(p)` 取 `Soc`。可参考 [`crates/bsp/board/src/spotpear.rs`](../crates/bsp/board/src/spotpear.rs)（无屏 Mini BSP）和 [`crates/bsp/board/tests/parts.rs`](../crates/bsp/board/tests/parts.rs) 的模拟板型与能力组合。
3. 参照 [ESPP4-A 清单](../firmware/espp4-a/Cargo.toml) 创建固件包和目标，并按[板型与应用声明](#板型与应用声明)配置 `[package.metadata.board]` 或 `[[package.metadata.board]]`，声明板名、可见 `targets`、别名、可选默认应用及可选 `flash_mib`/`console`。目标名应避免跨包重名（推荐 `firmware-<板名>`、`<板名>-<示例名>`）；同包跨板复用同一 ELF 仅在接线、BSP 假设和运行行为确实兼容时采用。在 `firmware/*` 下新增包或在现有包新增目标并声明元数据后，无需修改 `justfile` 或脚本。
4. 在入口用 `System::init(Default::default())`（默认动态调频；固定时钟用 `p4_system::Config { power: PowerPolicy::Fixed(speed) }`）取得 `(System, Peripherals)`，不再另调 `esp_hal::init`；再用 `let Board { soc, devices } = Board::<M>::new(peripherals);` 组装具体 `Model` 和应用并按需移交 `devices` 字段，或在不使用 `Board` 时用 `take_p4_soc!(p)` 只取 `Soc`。把 `soc.runtime`（`RuntimeParts`）交给 `System::run` 后才启动 Embassy 和共享 timer0；`Context::monitor(tasks)` 按需采样，`enable_temperature` 才初始化 TSENS。没有屏幕、触控、无线或堆的固件可采用 [`firmware/espp4-a/examples/monitor.rs`](../firmware/espp4-a/examples/monitor.rs) / [`firmware/spotpear-mini/examples/monitor.rs`](../firmware/spotpear-mini/examples/monitor.rs) 的监控模式：ESPP4-A 经 UART0 TX GPIO37，Mini 经 GPIO24/25 USB Serial/JTAG 并记录 PSRAM；两者调用 `firmware_common::monitor::run(system, soc, board::dropped_log_frames)`。共享的 BOOT 监视、`Psram`、监控入口与 `flash_layout` 放在 [`firmware-common`](../crates/support/firmware-common/src/lib.rs)，v3 运行时入口使用 [`p4_system::runtime`](../crates/platform/p4-system/src/runtime.rs)，两代共享的无 HAL 执行器为 [`p4-runtime::executor`](../crates/platform/p4-runtime/src/executor.rs)（v3 只用启动核，v1.3 Mini 可选 `Startup::start_worker` worker），无面板依赖的 RGB565 布局、`Mask`/`Accelerator` 与 v3 HAL PPA/DMA2D 操作在 [`p4-graphics`](../crates/platform/p4-graphics/)，早期芯片专用驱动在 [`p4-v1`](../crates/platform/p4-v1/)，`Wifi` 与 `aic8800::SessionAdapter` 在 [`p4-wifi`](../crates/connectivity/p4-wifi/src/lib.rs)；调频策略在独立的 [`power-management`](../crates/platform/power-management/src/lib.rs)（[分频计划](../crates/platform/power-management/src/plan.rs)仍在原处，P4 时钟驱动见 [`p4_system::clock`](../crates/platform/p4-system/src/clock.rs)），通用启动、策略时钟与采样在 [`p4-system`](../crates/platform/p4-system/src/lib.rs)。显示尺寸和输入能力匹配时可复用 [`crates/ui/demo-ui`](../crates/ui/demo-ui/src/lib.rs) 的主页、应用列表、Pulse 与无线面板界面和事件消费（支持 480×800 和 480×854，无线面板底部随窗口高度锚定），板启动、任务/队列及堆策略仍由新固件提供。`sdio_probe` 和 `aic8800_*` 保持绑定 ESPP4-A。按实际协议为 C6 实现启动、配网和连接。若固件能传递以太网帧，就为已连接的链路实现 `network::Device` 和 `network::Session`，交给 [`Wifi::run`](wireless.md#使用-wifirun)。若 C6 固件只开放套接字或 AT 命令，须先确定 IP 栈运行在哪一侧，当前帧接口无法直接复用。

`Session::finish` 在运行器返回后把原始链路错误交给适配器清理。[`SessionAdapter`](../crates/connectivity/p4-wifi/src/aic8800.rs) 位于 `p4_wifi::aic8800`，AIC8800 在对端断开、连接丢失或传输故障后跳过断开命令，其他情况仍尝试断开。取消整个 future 时须丢弃链路。

`cargo test --locked -p board -p board-core --target host-tuple` 在主机上用纯排针板、基础板和两组显示/触控组合检查 `Board` 的 `soc`/`devices` 拆分、资源所有权、独占取引脚，以及 `Display`/`Touch` 的延迟初始化边界（见 [`tests/parts.rs`](../crates/bsp/board/tests/parts.rs)）；`just test` 也可传入过滤器。实板接线、极性与启动时序仍需在对应板卡上验证。
