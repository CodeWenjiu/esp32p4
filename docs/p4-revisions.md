# Spotpear Mini：ESP32-P4 v1.3 兼容性调查

**这块 v1.3 实板不能运行当前 v3.x 的 `spotpear-mini-monitor`，但可以运行同一包内 v1.3 专用的 `mini-v1` 应用。** 原生 USB 串行接口已与 ROM 通信；`espflash 4.7.0 board-info`、`just p4 devices --port <端口> --identify` 和独立的 `esptool 5.6.0 --no-stub read-mac` 都报告 v1.3。Flash 为 32 MiB（RDID `c84019`），PSRAM 为 32 MiB（AP HEX）。当前同一 ELF 的 `mini-v1` 使用 96 KiB SRAM 窗口（`0x4ff10000..0x4ff28000`），boot/worker 栈 16/4 KiB，静态载荷上限 76 KiB（96 KiB 扣除 20 KiB 栈），`mini-ext` 只是同一 bin 的别名；Flash 入口允许第二个映射承载无线代码，espflash 大载荷可跨入口拆段。仅 Flash 应用且经 USB 显式触发启用无线诊断，plain `mini-v1` 的 `probe` 仍是原只读布局核对，RAM 路径只跑旧自检。旧记录中的 64 KiB 布局（两栈各 4 KiB、载荷上限 56 KiB）及 66,176 B PSRAM 预留仅作历史数据。此前双核 `mini-v1` 的 63 字节 `b2=` 心跳、共享定时器 40 Hz 动画和每秒 43 个 SYSTIMER 中断仍为旧自检实测；主机核对 `core1=ok` 以及 `sram` 行的 `rmt=ok`。Flash 更新通过 rev1 RAM stub 写入 factory 应用，写后核对其他区域未变。尚未验证断电冷启动、v3 监控固件的 `defmt`、JTAG 调试或成功联网；不存在的 SSID 一次性配网收到 `Disconnected`，不能视为联网成功。其他同名板需单独识别 revision。

## 为什么不能只改最低版本

[esp-hal 1.3.0](https://github.com/esp-rs/esp-hal/blob/esp-hal-v1.3.0/esp-metadata/devices/esp32p4/soc.toml) 明确不支持 v3.0 以下的 P4。乐鑫也将 [0.x/1.x 和 3.x 分开构建](https://github.com/espressif/esp-idf/blob/master/components/esp_hw_support/port/esp32p4/Kconfig.hw_support)，旧版镜像的最高 revision 为 199。`espflash` 4.7 的 `image_format/idf.rs` 有 `esp32p4-v0` 和 `esp32p4-v3` 两种引导程序，选对引导程序并不会修正应用里的指令、栈和 ROM 地址。

仓库不设全仓统一的芯片版本要求，是否可用按具体固件与板卡的兼容性判断，不能从板型名或 Flash 容量推断 revision。以下是对 `just p4 check spotpear-mini --release`（当前 v3 HAL 默认监控镜像）生成的 ELF 做的静态检查。地址和数量仅对应这次构建，不能拿来做二进制替换。

| 路径 | 当前镜像 | v1.3 需要的行为 |
|---|---|---|
| 临界区与中断 | `esp_hal::init` 的反汇编中有 `csrrw …,0x347,…`；中断入口读 `0xfb1` | 阈值通过内存映射寄存器设置，写后读回再开中断；`mintstatus` 为 `0x346`。需同时审计 `esp-sync` 和 HAL，不能只改中断入口。 |
| ROM 算术 | `Monitor::snapshot`、定时器等共 25 处调用 `0x4fc00838`，按 ECO5 解析为 `__udivdi3` | 该地址为 `__subvdi3`，早期 `__udivdi3` 位于 `0x4fc00844`。即使成功打印，时间和负载计算也可能错误。 |
| ROM 数据 | `esp_hal::init` 写 `syscall_table_ptr` 到 `0x4ffbffe4`，`Flash::new` 读 `rom_spiflash_legacy_data` 于 `0x4ffbffe8` | 旧地址为 `0x4ff3ffe4`、`0x4ff3ffe8`。`esp-rom-sys` 0.1.6 默认包含 `eco5` 链接脚本，`additional.ld` 也有独立地址，需整体核对。 |
| SRAM 和缓存 | `.trap` 起于 `0x4ff40000`，`_stack_start_cpu0 = 0x4ffadfc0` | 早期布局低段从 `0x4ff00000` 开始，常规应用低段上界 `0x4ff2bbd0`；高段从 `0x4ff40000` 开始，大小 `512 KiB − L2 缓存大小`。例如 256 KiB 缓存时上界是 `0x4ff80000`，当前栈顶超过此界。实际缓存配置未读取。 |
| 时钟 | [`p4_system::clock`](../crates/platform/p4-system/src/clock.rs) 使用 400 MHz CPLL 分频计划，启动 200 MHz；Mini 还会初始化 PSRAM | 乐鑫早期 CPLL 路径使用 90/180/360 MHz，MPLL 也有独立配置。不能照搬 400 MHz 分频表或仅将应用策略设为固定频率；v1.3 的时钟与 PSRAM 初始化归 `p4-v1`。 |

依据：[CLIC 定义](https://github.com/espressif/esp-idf/blob/master/components/soc/esp32p4/include/soc/interrupt_reg.h)、[阈值访问顺序](https://github.com/espressif/esp-idf/blob/master/components/riscv/include/esp_private/interrupt_clic.h)、[ROM 脚本选择](https://github.com/espressif/esp-idf/blob/master/components/esp_rom/CMakeLists.txt)与[早期 libgcc 表](https://github.com/espressif/esp-idf/blob/master/components/esp_rom/esp32p4/ld/esp32p4.rom.eco0_4.libgcc.ld)、[SRAM 布局](https://github.com/espressif/esp-idf/blob/master/components/esp_system/ld/esp32p4/memory.ld.in)、[时钟配置](https://github.com/espressif/esp-idf/blob/master/components/esp_hw_support/port/esp32p4/rtc_clk.c)。ESP-IDF 仅作为硬件参考，不是固件依赖。

## 双核 SRAM 下载与 Flash 启动实测

[`firmware/spotpear-mini`](../firmware/spotpear-mini/Cargo.toml)（包 `firmware-spotpear-mini`）提供 `spotpear-mini-v1`（别名 `mini-v1`、`mini-ext`）。[启动与任务入口](../firmware/spotpear-mini/src/v1/boot.rs)复用无 HAL 的 [`p4-runtime` 每 hart 执行器](../crates/platform/p4-runtime/src/executor.rs)，固件保留启动、[任务](../firmware/spotpear-mini/src/v1/tasks.rs)与 [USB 诊断协议](../firmware/spotpear-mini/src/v1/usb.rs)；v1.3 的 `esp32p4` PAC 驱动、GPIO/RMT TX0、时钟、早期 CLIC 中断与临界区、SYSTIMER 计时、片上自检、PSRAM 初始化和 ECO1 AXI DMA 内存拷贝由 [`crates/platform/p4-v1`](../crates/platform/p4-v1/) 承载，不链接 v3 HAL。调用 `Startup::start_worker()` 可启动第二核并取得 `SendSpawner`：boot/worker 栈为 16/4 KiB，两核各有独立 CLIC 和执行器，共享 Embassy 时间队列与启动核上的单个 SYSTIMER comparator，通过双向 IPI 唤醒；仅启动核操控 DMA、USB 和动态调频。[链接脚本](../firmware/spotpear-mini/mini.x)使用 `0x4ff10000..0x4ff28000` 的 96 KiB 低 SRAM 窗口，boot/worker 栈为 16/4 KiB（`_stack_start_cpu0`/`_stack_end_cpu0` 与 `_stack_start_cpu1`/`_stack_end_cpu1`），静态载荷上限 76 KiB（96 KiB 窗口扣除 20 KiB 栈）；另保留应用描述符和 Flash 入口两个映射，Flash 入口仍直接跳入 SRAM，第二个 Flash 映射还承载显式触发的无线代码。旧 64 KiB 窗口、两栈各 4 KiB 与 56 KiB 上限为旧布局记录。

同一 ELF 支持从 SRAM 运行或经原厂引导程序从 Flash 启动：

```sh
just p4 check spotpear-mini mini-v1 --release
# 会复位；需明确复位许可；先复位进 ROM 核对设备与已装镜像，通过后才验收，不写 Flash、不建绑定
just p4 test spotpear-mini mini-v1 --release --port /dev/ttyACM0
# 会复位并从 SRAM 运行；同上显式端口，严格验收并尝试复位恢复
just p4 ram spotpear-mini mini-v1 --release --port /dev/ttyACM0
# 会复位并写入 Flash；同样须显式指定已核实的原生 USB Serial/JTAG 端口，仅监视不自动验收
just p4 run spotpear-mini mini-v1 --release --port /dev/ttyACM0
```

- `just p4 check spotpear-mini mini-v1 --release` 离线检查并打包同一 ELF 的 factory 应用和 SRAM 载荷（不是 32 MiB 镜像）：校验入口 `0x40010020`、应用描述符与 Flash 入口两个映射段及填充、96 KiB SRAM 窗口（boot/worker 栈 16/4 KiB，静态载荷上限 76 KiB）、revision 103（min/max 均为 103）应用头以及校验和与 SHA-256；第二个 Flash 映射可含无线代码，espflash 大载荷允许跨入口拆段。该命令不访问设备，离线证据不能当作启动验证。
- `b2=` release 镜像从 SRAM 下载和 USB 复位后由原厂引导程序从 Flash 启动，均通过连续 10 个 1 s 区间校验：每秒 43 个 SYSTIMER 中断，63 字节 `b2=` 短包，`sram` 行含 `rmt=ok`，90 MHz 下启动核非 WFI 时间约 0.27%；动态调频档位为 90/180/360 MHz，主频由 `PowerManager` 按启动核负载调整。`just p4 test` 以元数据 `irqs_per_second = 43` 对 `b2=` 做同样的严格验收（含 RMT、双核与 DMA）。
- [主机工具](../tools/p4/src/ram.rs)在 SRAM 模式下通过 ROM 下载已验证的载荷并复核身份，再从 `0x4ff10000` 执行。测试结束后尝试复位回 Flash，不加载 stub、不写入 Flash。

`mini-v1`（含别名 `mini-ext`）设备命令只接受工作区构建与显式指定（或 `ESPFLASH_PORT`）的原生 USB 端口，不支持 `--elf`。`test` 需明确复位许可：先复位进入 ROM 核对设备与已装应用镜像，通过后才进入验收，不写 Flash、不创建绑定；验收按元数据 `irqs_per_second = 43`，由 [`heartbeat.rs`](../tools/p4/src/diagnostics/heartbeat.rs) 严格核对连续 10 个 1 s 区间及 `p4-sys` 自检回执：首个心跳后收到 `core1=ok`（要求 ticks 与两侧 IPI 计数均 ≥3），`dma=1` 时还须收到 `dma=ok irq=5`，`sram` 行须含 `rmt=ok`。`flash`/`run` 更新 factory 应用；`run` 烧录并监视但不再自动验收，默认采集 10 s 原始 USB 文本（`--capture-ms`/`--expect` 可覆盖，`--expect` 须显式配合 `--capture-ms`）。`flash` 复位后不监视。`monitor` 只听 USB 纯文本且不主动复位；`ram` 也做上述严格验收并尝试复位恢复。`probe`、`monitor`、`ram`、`test` 不写入 Flash；`mini-v1` 的 `probe`、`ram`、`test` 不创建绑定，写入前才建立绑定。

`mini_v1.rs` 在写入前核对 P4 v1.3、安全状态、40 MHz 晶振、32 MiB Flash、ROM MAC 与原生 USB 序列号及已有本机绑定，并检查完整原厂引导程序（`0x2000..0x8000`）和分区表（`0x8000..0x9000`）的 MD5（`probe`/`test` 预检走 ROM，`flash`/`run` 经 rev1 RAM stub）。`mini-v1` 的 `check`/`flash`/`run` 只接受 `--flash-mode auto` 或 `stub`，拒绝 `rom`；早期 ROM 对高 16 MiB 的读回会绕回低窗口，只有 rev1 RAM stub 才能核验全部 32 MiB。

[`mini_v1_update.rs`](../tools/p4/src/flash/mini_v1_update.rs) 要求 `.p4flash/` 中已有经 SHA-256 校验的 32 MiB 备份（`mini-<USB 序列号去冒号>-original/` 下的 `flash.bin` 与 `flash.sha256`），并按备份计算替换应用后的完整 factory MD5。写入前要求 factory 摘要匹配原始备份、本次目标镜像或同一备份的上次验证回执，分区外的内容须与备份一致；写入时仅覆盖应用所在扇区并用 `0xff` 填充到扇区边界，不修改 factory 尾部；写入后重新核对整个 factory 的 MD5，并核对其他 Flash 区域读回摘要与备份一致，再写入回执文件。原厂引导程序、分区表和用户数据不在写入范围内。

本板 32 MiB 原始备份和 SHA-256 已核对。更新前整个 `factory`（`0x10000..0xf10000`，15 MiB）的 MD5 为 `a670d16057cf85c08689a0764162e54c`；首次实板烧录后的 `factory` MD5 为 `46186ac3d498287726febb638be4750e`（重构前的构建，不是后续版本的固定值）。当时只写 `0x10000..0x21000` 的 17 个扇区，其他区域全部读回摘要均未变化。

## mini-v1 采样字段

旧自检每秒发送一个 63 字节的 USB 文本短包（含 CRLF），双核动态模式使用 `b2=`；以下为旧数据记录。`ram` 严格验收在连续有效的第二条起额外显示主机计算的 `busy`；`monitor` 与 `run` 只显示原文，重新连接时首包可能是断开前的缓存。以下为旧 `d2=` 日志示例：

```text
p4-v1 APP us=0004095270 i=0000000012 w=0999795 d2=090 C=+33.9 busy=0.0205%
p4-sys dfs=90/180/360 psram=32MiB/pages b=66176 mhz=80 dma=1
p4-sys sram=49260/65536 sp=944/4096 peak=1224
p4-sys jedec=c84019 flash=32MiB sha256_us=14
p4-sys reset=0x17 wdt=true adc_rng=ok aes=128/256
p4-sys dma=ok irq=5
p4-sys core1=ok ticks=6 ipi=13/7
p4-sys poll_us=35/46 drop=0
```

- `RAM` / `APP` 表示启动路径。`us` 是 SYSTIMER 微秒低 32 位，`i` 是定时中断累计次数（双核动态模式每秒 43 次，其中 40 Hz 动画任务占 40 次），`w` 是本区间启动核 WFI 微秒数，`b2` 是双核动态模式下的当前主频（90/180/360 MHz，随动态调频变化）。`busy` 是启动核非 WFI 时间占比，即 `(Δus − w) / Δus`，不是双核利用率。主机仍可解析单核 `d`/旧版 `irq/idle/MHz` 回执。
- 每秒另发一条 `p4-sys`，上例为 Flash（`APP`）路径的一轮七条诊断；`ram` 路径将 `psram` 报为 `32MiB/full`，并在 `poll_us` 后多一条 `psram_ms`（共八条）。`dfs` 是启动测频结果，旧示例中 `b=66176` 是当时的 PSRAM 预留字节数（512 B 为 `FutureSlot<512>`，65,664 B 为一次性 DMA 探测缓冲），仅为历史值；当前含无线诊断的 Flash 路径共预留 110,080 B PSRAM。`mhz=80` 是配置的 PSRAM 标称时钟，`dma=1` 表示镜像包含并启用 AXI DMA 自检（主机据此要求收到 `dma=ok`）。`sram` 为静态链接占用量与本镜像的低 SRAM 窗口（旧示例分母 65,536 B 对应旧 64 KiB 窗口；当前为 96 KiB，含 boot/worker 16/4 KiB 栈，分子不含栈），不是芯片全部 SRAM；`sp`/`peak` 为启动核 16 KiB 栈的瞬时用量与估算峰值，worker 4 KiB 栈独立。
- `core1=ok` 中 `ticks` 是第二核任务的累计节拍，`ipi` 是启动核/第二核分别接收的软件中断数，不要求与节拍一一对应。第二核约在每秒的 250 ms 处唤醒启动核的诊断任务，后者必须在 500 ms 上报截止前收到连续节拍，否则报告 `fail=core1:tick`。第二核原有节拍经 `system` 校验后才允许 40 Hz 动画，节拍超时或序号异常则常红；RMT 发送失败报告 `fail=rmt:...`。此空闲自检还要求第二核每个完整周期至少有 900 ms 在 WFI；移植到忙碌应用时不要复用这条空闲阈值。调频策略仍取启动核负载。
- `reset` 为启动核 ROM 复位原因（`0x17` 表示 USB 串口复位），`wdt` 为继承的 LP 看门狗启用状态。`poll_us` 是上一采样区间两个启动核任务各自的轮询微秒数。`drop` 是 USB 发送丢弃累计数，主机断开时不阻塞任务；重连时计数累加且程序不重启，`us`/`i` 继续递增。
- `sha256_us` 包含对标准测试向量进行硬件 SHA-256 运算和比对的耗时；AES-128/256 各做一次标准向量加解密。`adc_rng=ok` 只表示在启动期确认了 ADC1 转换完成且取样有变化，不证明熵质量；采样结束后释放 ADC、恢复模拟寄存器，再初始化温度计。主机在验收时收到 `p4-sys fail=...` 或 `p4-v1 fault` 会报错。对于 `b2=` 双核心跳，必须在首个心跳之后收到与启动路径匹配的 DFS/PSRAM、Flash/SHA、ADC/AES 三组自检结果，以及 `core1=ok`（`ticks` 与 `boot/worker` 两侧 IPI 计数均 ≥3，示例 `ticks=6 ipi=13/7`）；`dfs` 行带 `mhz=80 dma=1` 时还包括 `p4-sys dma=ok irq=5`，并须核对 `sram` 行的 `rmt=ok`。仅有心跳不能通过。主机仍可解析单核 `d=`/旧式回执。
- [PSRAM 初始化](../crates/platform/p4-v1/src/psram.rs)使用独立的 320 MHz MPLL。MSPI2/3 先以 20 MHz 识别器件、配置固定延迟并写入 128 字节参考数据，再切到 80 MHz。按乐鑫 `mspi_timing_by_dqs.c` 的顺序扫描 4 个 DQS 相位和 31 个延迟点，每个候选延迟最多回读 100 轮。[校准](../crates/platform/p4-v1/src/tuning.rs)只接受至少两个连续稳定点，失败不向应用提供 PSRAM。`mhz=80` 是通过配置回读和校准的标称频率，不是外部仪器测量值。
- 启动时检查 512 个 64 KiB 页的首尾及缓存写回。Flash 启动仅做分页检查（`32MiB/pages`），不执行整片写读。`ram` 在 90、180、360 MHz 三个 CPU 档位分别用不同模式逐字写满 32 MiB、按页写回并失效缓存后回读（`32MiB/full`），失败则报 `fail=psram:...` 并不向应用提供 PSRAM。本板 release 实测 `psram_ms=2639/1617/1218`，包含生成和校验数据，并非纯带宽。测试改写的是易失性 PSRAM，在应用预留前完成。
- [`dma_probe`](../firmware/spotpear-mini/src/v1/dma_probe.rs) 在首个 `p4-sys` 前运行一次。先确认复制进入 `Pending` 并持有总线锁，取消后检查锁已释放。随后复用通道，校验 16 KiB PSRAM→PSRAM（两批，检查源、目的及相邻保护行），再做各 128 B 的 SRAM→SRAM、SRAM→PSRAM、PSRAM→SRAM。取消不计入中断统计，后四次复制合计必须恰好 5 次中断。成功打印 `dma=ok irq=5`，失败打印 `fail=dma:<reason>`。没有注入超时或总线错误。
- [ECO1 分频顺序](../crates/platform/p4-v1/src/clock_plan.rs)在 90 与 360 MHz 间经 180 MHz 过渡。按乐鑫 `clk_utils.c` 中的 AXI 约束，每次锁存后 MEM/AXI 均不低于 80 MHz，避免 PSRAM FIFO 溢出。当前 AXI 最低 90 MHz、最高 180 MHz，不能在这个分频计划下直接启用固定 200 MHz PSRAM。
- [LP_TSENS](../crates/platform/p4-v1/src/sensor.rs)使用 −10～80 °C 量程，借用启动测频的 1 ms 等待稳定。`C` 为应用 v1.3 eFuse 校准后的芯片温度，`U` 为校准不可读或全零时的未校准估值，`C=-----` 表示初始化失败或读数无效。BLK10 位 96 起的 9 位为符号加幅值，只读，不使用 v3 的 10 位格式。显示到 0.1 °C 不代表绝对精度。
- 本板 SRAM 路径实测芯片温度约 30.8 °C，未用外部温标校验；显示到 0.1 °C 不代表绝对精度。`just test` 包含 [ECO1 温度换算](../crates/platform/p4-v1/src/temperature.rs)和 [USB 短包编码](../firmware/spotpear-mini/src/telemetry.rs)的主机测试。

## 复用 v1.3 平台

在低 SRAM 的启动入口安装早期 CLIC 向量，将 `p4_v1::TIMER_LINE` 指向 `__p4_v1_timer`，紧随其后的向量依次指向 `__p4_v1_dma` 和 `__p4_v1_ipi`。`Startup::init` 在启动核执行一次，须在第二核停泊、外设和 PSRAM 独占且中断关闭时调用；若启用双核，还须预留两个 FROM_CPU 源、两套中断矩阵、独立栈和 worker ROM 入口/向量。按需探测 32 MiB HEX PSRAM、采样 ADC 或运行片上自检，随后可调用 `Startup::start_worker()` 启动第二核并取得 `SendSpawner`（失败不可重试），再 `finish(Some(parts.tsens))` 接管时钟并开启测温（不测温传 `None`）。`System::run` 安装启动核中断路由并进入启动核执行器；worker 使用独立 CLIC/执行器和 4 KiB 栈，在 `System::run` 的 `init` 回调中登记任务。两核共享 Embassy 时间队列与启动核上的单个 SYSTIMER comparator，worker 调整截止时间通过 IPI 通知启动核；仅启动核操控 DMA、USB 和动态调频。不能在这个镜像中再链接 v3 HAL。

`mini-v1` 的 Core 0（启动核）用 [RMT TX0](../crates/platform/p4-v1/src/rmt.rs) 的 40 MHz 晶振时钟驱动 GPIO10 上的 [WS2812B](../crates/drivers/led/src/lib.rs)，并在共享定时器上运行 40 Hz 动画任务（与监控、诊断上报和 worker 节拍合计严格每秒 43 个 SYSTIMER 中断）。Core 1 原有每秒节拍经 `system` 校验后才允许动画：正常时 4 s 呼吸并循环青绿、冰蓝、淡紫渐变，运行时按住 BOOT 平滑融入暖色、松开恢复，节拍超时或序号异常则常红。灯珠锁存最后一种颜色，因此要看颜色变化；BOOT 只读电平，不处理短按；这不是看门狗。RMT 发送完成只证明外设执行了波形，不能回读灯珠颜色。

Mini 的 PPA/DMA2D 尚未验证。对比乐鑫 `hw_ver1` 与 `hw_ver3` 的 `ppa_struct.h`，v1 的中断 bit 3 为保留位，v3 才定义 `blend_param_cfg_err`；`blend_tx_size` 的旧版说明也仅涉及固定颜色填充。不能照搬 v3 的错误检查和混合配置。

[`p4_v1::dma`](../crates/platform/p4-v1/src/dma.rs) 另外提供 ECO1 AXI GDMA pair 0 的内存到内存异步 `Dma::copy`，独立于 PPA/DMA2D。它只接受内部 SRAM（`0x4ff0_0000..0x4ffc_0000`）或已映射 32 MiB HEX PSRAM（`0x4800_0000..0x4a00_0000`）中的静态缓冲：源、目的等长且非空，地址和长度均按 128 B 对齐，调用方须保证两块不重叠且不得传入栈借用。每批最多使用 4 对 RX/TX 描述符，传输上限为 `4 × (4096 − 128) = 15,872` B，描述符链位于单条 128 B 缓存行内；启动前写回源、目的和描述符缓存，完成后失效目的和描述符缓存。整次拷贝持有总线时钟锁。

每批启动前登记唤醒器。独立中断入口屏蔽中断源、累加计数，保留原始状态供通道持有者检查。启动核执行器在睡眠前处理完成事件，与 Embassy 共用 SYSTIMER，单批超时 20 ms。完成、出错、超时或取消时，驱动先停止通道，等总线事务结束再复位通道。若总线无法排空则停止运行，不归还缓冲。

`Dma::copy` 正常返回时即使结果为 `Err` 也会交还两个缓冲。直接丢弃未完成的 future 会失去缓冲句柄；对已启动的 future 使用 `mem::forget` 还会永久占用描述符和总线锁。当前只有一对通道，不提供散聚、循环或外设传输。

## 只读探测原厂 Flash（v1.3 实测通过）

```sh
# 会复位；须显式指定已核实的原生 USB Serial/JTAG 端口
just p4 probe spotpear-mini mini-v1 --release --port /dev/ttyACM0
```

[`probe`](../tools/p4/src/flash/mini_v1.rs) 对 plain `mini-v1` 仍保持原功能：通过 ROM 检查 P4 v1.3、安全状态、40 MHz 晶振、32 MiB Flash 和 MAC（与 USB 序列号及已有绑定比对）。原厂引导程序和分区表按完整区域的 MD5 比对，不匹配即停止；应用可替换，因此只输出整个 `factory` 分区的 MD5，需另与备份或上次更新回执比对。命令不写 Flash、不加载 stub、不创建绑定，不支持无线诊断；复位后可配合 `--capture-ms` 采集 USB 文本（`--expect` 须同时给出 `--capture-ms`），`monitor` 也可只听 USB 纯文本而不主动复位。`mini-ext` 走同一 ELF，但 `probe`/`net` 会校验已有绑定与已装镜像，且仅 Flash 应用经 USB 显式触发无线诊断，见下节。

**只读指不写 Flash。** 从运行中的 `mini-v1` 经 USB 复位进入 ROM 时，实测 `LP_WDT.CONFIG0 = 0xc007ee00`（看门狗已启用）。原先探测约 10 秒后 USB 断开并重新枚举，主机报 `Broken pipe`，而 ROM 计算整个 factory 的 MD5 需要约 23 秒。现在核对设备身份和安全状态后，`probe` 通过 espflash 暂停下载模式下的 LP_WDT，再读取摘要；成功后复位，预检失败时也尝试复位。实板复测已读到更新后的完整摘要，并从 Flash 重新启动。此操作不改变应用的喂狗逻辑。

本板 32 MiB 备份的 SHA-256 已核对，实板引导程序（`0x2000..0x8000`）、分区表（`0x8000..0x9000`）和更新前的整个 `factory`（`0x10000..0xf10000`，15 MiB，MD5 `a670d16057cf85c08689a0764162e54c`）均与备份一致；更新后 `factory` MD5 为 `46186ac3d498287726febb638be4750e`（只针对本次构建）。NVS（`0x9000..0xf000`）和 PHY（`0xf000..0x10000`）不在 `probe` 的比对范围内，`flash`/`run` 会结合备份核对包括这些区域在内的其他 Flash 摘要。

**物理容量不等于镜像头配置。** 原厂引导程序和原应用头均为 DIO、40 MHz、16 MiB，允许 revision 0–199。新应用沿用这一镜像头配置，仅允许 revision 103。实板启动日志显示 ROM 以 DIO 加载引导程序，随后原厂引导程序切到 QIO、40 MHz，仍使用 16 MiB 窗口，从 `0x10000` 加载应用。

## `ui`：EXT 4 寸屏（4-DSI-TOUCH-A）

`just p4 check spotpear-mini ui --release` 只在主机检查镜像。`ui` 是单独的 v1.3 Flash 应用，**不是** `mini-v1` 的运行时选项，不支持 RAM 启动；烧录会替换 P4 当前的 factory 应用，按上文先核对备份和板卡并获得许可。默认不占用 SDIO 引脚也不同 C6 通信，只有首次在 UI 请求无线（打开 Wi-Fi 或蓝牙 BLE 页面/扫描）时才接上 GPIO14–19 并建立 EXT 会话；仍不配置 GPIO54。

按屏背标签选择 [Waveshare 4-DSI-TOUCH-A](https://docs.waveshare.com/4-DSI-TOUCH-A)（ST7701S，480×800，RGB565），对应 Spotpear 示例 `CONFIG_BSP_LCD_TYPE_480_800_4_INCH_A`。`4.3-DSI-TOUCH-A` 共用时序和背光协议，但退出休眠顺序、面板参数及延时不同，不可混用初始化表。

断电检查接线：MIPI 排线接 EXT ⑦ `Display`（P2），不是 ⑤ `Camera`；红黑供电线接 EXT ⑩（P30，5V/GND）和屏幕电源口，不要带电插拔。用 22Pin 0.5 mm 异面白排线时，面对屏背、电源座在左、排线向下，屏幕端金属触点朝观察者、蓝色补强片朝屏背；EXT 端按连接器弹片与 Pin1 核对，避免只凭颜色套用。屏幕端方向参考 [Waveshare User-Guide-Rpi](https://docs.waveshare.com/4-DSI-TOUCH-A/User-Guide-Rpi)，该参考仅用于屏幕端。

GPIO7/8 为 SDA/SCL，100 kHz；`0x45` 是适配板电源/背光 MCU，不是触控或面板 ID。P4 的 VO3 只给 D-PHY 提供 2.5 V，不给背光供电。PHY 配置时钟与 PLL 参考共用 20 MHz，M/N = 50/2，双通道各 500 Mbps；DPI 为 240/8 = 30 MHz，576×870 总时序，约 59.9 Hz。

[`ui`](../firmware/spotpear-mini/src/ui_main.rs) 复用 `demo-ui` 的系统概览、应用列表、Pulse / 08 与 Wi-Fi/蓝牙 BLE 面板。UI 任务在启动核运行，另启动第二核 worker 在 WPA2 配网时派生 PBKDF2 PMK（worker 或无线预留不可用时不启用无线页面）。静态数据和栈限制在低位 SRAM 的 `0x4ff10000..0x4ff28000`，避免跨入 ROM 数据区。PSRAM 分别预留两个帧缓冲（共 1,536,000 字节）、Slint 的 128 KiB 有界堆，以及无线任务和网络缓冲槽位。`slint-window` 以 `SwappedBuffers` 直接软件绘制 RGB565，有重绘才提交，并等待 VDMA 交还下一块缓冲。此路径不用 v3 HAL、PPA 或页面快照动画。主页每秒由独立任务采样；UI、触控/背光、BOOT/灯珠与无线（首次请求后）均计入负载栏，仅定时栏没有独立任务而为 0。

- 主页右滑或点底部横条切换应用列表，点 Pulse / 08 进入节拍页，点 Wi-Fi 或蓝牙 BLE 打开对应面板。BOOT 在主页打开 Pulse，在 Pulse 中切换播放/暂停，在应用列表返回主页；板载 RGB 灯保留呼吸动画。
- [面板任务](../firmware/spotpear-mini/src/ui_input.rs) 独占 I²C0，按 `0x5D` 的产品 ID 识别 GT911，原生竖屏坐标，空闲/跟踪时分别等待 16/8 ms 再读。读取失败取消手势，1 秒后重试。背光滑块通过 `0x45` 的 `0x96` 调节至 5–100%，重启默认 60%，不写 Flash。
- 无线请求由 `indicator` 任务在首次需要时把 Slot 1 接到 GPIO14–19，随后单个 [`ui_radio`](../firmware/spotpear-mini/src/ui_radio.rs) 任务独占 EXT，并作为 SDIO Slot 1 的唯一所有者串行访问。蓝牙 BLE 只做被动扫描（不发起连接）；Wi-Fi 面向 2.4 GHz，支持开放网络或 WPA2-PSK（8–63 个字符），密码与 PMK 仅驻留 RAM，不写 Flash、不保存网络；WPA2 的 PBKDF2 由第二核 worker 计算。DHCP 期间和 Wi-Fi 已连接期间仍可发起 BLE 被动扫描并继续收发；正在扫描 AP 或关联时 BLE 请求排队等待。GPIO54 不驱动。

实板记录：纠正排线方向后，厂商彩条固件测得 `0x45`、`0x5D` 应答。上版 Rust `ui` 的四笔上电和背光写入均成功，首秒完成 59 帧 DMA 传输、启动后 12 秒内未记录扫描错误，用户已确认其 Slint 屏幕和触摸正常。本版新增的 UI 无线（Wi-Fi/BLE 页面）尚未在实板实际连网或验证，Wi-Fi 与 BLE 的共存行为（包括 DHCP 期间和已连接时扫描 BLE）也未做实板验证；帧计数不替代显示验证。

## mini-ext 实测

`mini-ext` 是 `spotpear-mini-v1` 同一 bin 的别名，不新增 ELF，固件实现见 [`v1/radio`](../firmware/spotpear-mini/src/v1/radio/mod.rs)。plain `mini-v1` 的 `probe` 仍是原只读布局核对；`mini-ext` 的无线路径仅在 Flash 应用且经 USB 显式触发时启动，RAM 路径只跑旧自检，GPIO54 不驱动。以下为实板实测结果，不代表未列出的能力：

```sh
just p4 probe spotpear-mini mini-ext --release --port /dev/ttyACM0
just p4 net spotpear-mini 'SSID' --app mini-ext --release --port /dev/ttyACM0
```

- `probe` 校验本机绑定与已装镜像，经 Slot 1 GPIO14–19 识别到 `0092:6666`（2 个 I/O function，数据通道使用 function 1），CCCR `0x32`，以 4-bit、4 MHz、IDMAC 通信；收到 Hosted-MCU 2.12.9、caps `0x0d`。传输和 RPC 参考[官方 ESP-Hosted-MCU v2.12.12](https://github.com/espressif/esp-hosted-mcu/tree/v2.12.12)。实测 BLE 被动扫描 63 条广播报告（按报告计数，未按设备去重）、Wi-Fi 扫描 12 个 AP；这些是报告/记录数，不是设备数，也不代表联网或 GATT。
- `net` 在关联成功后执行单轮 DHCP + DNS/HTTP/NTP/网关自检；面向 2.4 GHz WPA2，密码在本地终端交互输入，主机推导 PMK。PMK 与密码同样敏感，USB 和 SDIO 传输未加密，只在可信连接上使用。C6 使用 RAM 配置，不刷写其固件。实测用不存在的 SSID 一次性配网后收到 `Disconnected` 并结束，未验证成功联网，不承诺未验证内容。
- Flash 路径共预留 110,080 B PSRAM，其中无线任务和网络缓冲占 43,904 B；RAM 自检仍预留 66,176 B。

## 后续移植顺序

1. **运行时边界。** 已在 SRAM 和 Flash 两条路径验证动态调频下的 SYSTIMER 中断、WFI 唤醒和逐核 Embassy 调度（每秒 43 个 SYSTIMER 中断、63 字节 `b2=` 心跳、`core1=ok ticks=6 ipi=13/7`）；`p4-runtime` 提供按 `Hart` 隔离的无 HAL 执行器，v1.3 的 PAC 驱动、时钟、中断、计时、片上自检、PSRAM 初始化、ECO1 AXI GDMA 内存拷贝和可选 `Startup::start_worker()` 由 [`p4-v1`](../crates/platform/p4-v1/) 承载：boot/worker 栈为 16/4 KiB，两核各有独立 CLIC 和执行器，共享时间队列与启动核的单个 SYSTIMER comparator，通过双向 IPI 唤醒，仅启动核操控 DMA、USB 和动态调频；固件保留启动、任务和 USB 诊断协议。无面板依赖的 RGB565 布局、`Mask`/`Accelerator` 与 v3 HAL 的 PPA/DMA2D 操作在 [`p4-graphics`](../crates/platform/p4-graphics/)，`display` 仅适配 `Panel`/`Frame` 并保留显示相关 API。Mini v1.3 的 DMA2D 未验证，不声明支持；AXI GDMA 仅用于上述 SRAM/PSRAM 对齐内存拷贝。下一步在保留早期阈值与 ROM 差异的前提下核对会触及临界区的 HAL/`esp-sync` 等价路径，继续验证嵌套临界区、长时间 USB 背压和更多定时任务。比对乐鑫 `hw_ver1`、`hw_ver3` 的 USB Serial/JTAG 和 TIMG 寄存器宏未发现差异，优先复用相关逻辑，但仍需验证时钟门控和中断路由。社区 [PR #5695](https://github.com/esp-rs/esp-hal/pull/5695) 报告 v1.0 上已跑通类似功能，但未合并，且没有解决这里的 ROM 和链接布局问题。
2. **冷启动与长期运行。** 断电再上电和长期负载仍需独立验证。按[官方勘误](https://docs.espressif.com/projects/esp-chip-errata/en/latest/esp32p4/02-errata-summary/index.html)核对 v1.3 列，尤其是 APM-560、RMT-176/897；不可把 v3.0 专属的 MSPI 条目套到 v1.3。
3. **按固件兼容性验收写入路径。** 仓库没有全仓统一版本门槛：默认 `system` 监控仍限 v3.x，v3 应用继续保留 [`p4` 的 v3.0 烧录门槛](../tools/p4/src/flash/image.rs)，而 v1.3 的 `mini-v1` 使用独立写入路径。`mini-v1` 的 `flash`/`run` 要求工作区构建（不支持 `--elf`）、显式原生 USB 端口、经 SHA-256 校验的 32 MiB 备份、原厂引导程序和分区表 MD5，以及 rev1 RAM stub 的整片读回；仅写入经核验的应用所在扇区，并在写入前后核对 factory 与其他区域摘要，不修改原厂引导程序、分区表及用户数据。未来若开放更多早期芯片烧录，须独立验收：早期产物同时限定上下界，并校验实际 ELF、芯片和引导布局的对应关系，包括手动 `--elf` 路径。不能根据板名或 Flash 容量推断 revision，也不能只做最低版本比较让早期镜像误刷到 v3.x。
