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

同一 ELF 支持从 SRAM 运行或经原厂引导程序从 Flash 启动。以下示例假定已在本机绑定 Mini v1.3。

**端口选择**适用于 `mini-v1`、`mini-ext`、`ui` 的设备命令和 `mini-profile`、`mini-course`。工具根据 `.p4flash/spotpear-mini.toml` 自动选择唯一匹配的原生 USB Serial/JTAG 端口，匹配不到或匹配不唯一时停止。可先用 `just p4 devices` 查看候选，再指定 `--port /dev/ttyACM0`（替换为实际端口）或设置 `ESPFLASH_PORT`，原有身份校验仍然生效。首次未绑定时须显式指定端口，普通 `flash`/`run` 会在写入前建立绑定。`--local-setup`、`mini-ext` 的 `probe`/`net`、`mini-profile` 和 `mini-course` 始终要求已有绑定。

```sh
just p4 check spotpear-mini mini-v1 --release
# 先复位进 ROM 核对设备与已装镜像，通过后才验收，不写 Flash、不建绑定
just p4 test spotpear-mini mini-v1 --release
# 会复位并从 SRAM 运行，严格验收并尝试复位恢复
just p4 ram spotpear-mini mini-v1 --release
# 会复位并写入 Flash，启动后仅监视，不自动验收
just p4 run spotpear-mini mini-v1 --release
```

- `just p4 check spotpear-mini mini-v1 --release` 离线检查并打包同一 ELF 的 factory 应用和 SRAM 载荷（不是 32 MiB 镜像）：校验入口 `0x40010020`、应用描述符与 Flash 入口两个映射段及填充、96 KiB SRAM 窗口（boot/worker 栈 16/4 KiB，静态载荷上限 76 KiB）、revision 103（min/max 均为 103）应用头以及校验和与 SHA-256；第二个 Flash 映射可含无线代码，espflash 大载荷允许跨入口拆段。该命令不访问设备，离线证据不能当作启动验证。
- `b2=` release 镜像从 SRAM 下载和 USB 复位后由原厂引导程序从 Flash 启动，均通过连续 10 个 1 s 区间校验：每秒 43 个 SYSTIMER 中断，63 字节 `b2=` 短包，`sram` 行含 `rmt=ok`，90 MHz 下启动核非 WFI 时间约 0.27%；动态调频档位为 90/180/360 MHz，主频由 `PowerManager` 按启动核负载调整。`just p4 test` 以元数据 `irqs_per_second = 43` 对 `b2=` 做同样的严格验收（含 RMT、双核与 DMA）。
- [主机工具](../tools/p4/src/ram.rs)在 SRAM 模式下通过 ROM 下载已验证的载荷并复核身份，再从 `0x4ff10000` 执行。测试结束后尝试复位回 Flash，不加载 stub、不写入 Flash。

`mini-v1`（含别名 `mini-ext`）设备命令只接受工作区构建，不支持 `--elf`。`test` 先复位进入 ROM 核对设备与已装应用镜像，通过后才进入验收，不写 Flash、不创建绑定；验收按元数据 `irqs_per_second = 43`，由 [`heartbeat.rs`](../tools/p4/src/diagnostics/heartbeat.rs) 严格核对连续 10 个 1 s 区间及 `p4-sys` 自检回执：首个心跳后收到 `core1=ok`（要求 ticks 与两侧 IPI 计数均 ≥3），`dma=1` 时还须收到 `dma=ok irq=5`，`sram` 行须含 `rmt=ok`。`flash`/`run` 更新 factory 应用；`run` 烧录并监视但不再自动验收，默认采集 10 s 原始 USB 文本（`--capture-ms`/`--expect` 可覆盖，`--expect` 须显式配合 `--capture-ms`）。`flash` 复位后不监视。`monitor` 只听 USB 纯文本且不主动复位；`ram` 也做上述严格验收并尝试复位恢复。`probe`、`monitor`、`ram`、`test` 不写入 Flash；`mini-v1` 的 `probe`、`ram`、`test` 不创建绑定，写入前才建立绑定。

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
# 会复位。此例尚未绑定，需按实际端口替换 /dev/ttyACM0。已有绑定时可省略 --port 及其值。
just p4 probe spotpear-mini mini-v1 --release --port /dev/ttyACM0
```

[`probe`](../tools/p4/src/flash/mini_v1.rs) 对 plain `mini-v1` 仍保持原功能：通过 ROM 检查 P4 v1.3、安全状态、40 MHz 晶振、32 MiB Flash 和 MAC（与 USB 序列号及已有绑定比对）。原厂引导程序和分区表按完整区域的 MD5 比对，不匹配即停止；应用可替换，因此只输出整个 `factory` 分区的 MD5，需另与备份或上次更新回执比对。命令不写 Flash、不加载 stub、不创建绑定，不支持无线诊断；复位后可配合 `--capture-ms` 采集 USB 文本（`--expect` 须同时给出 `--capture-ms`），`monitor` 也可只听 USB 纯文本而不主动复位。`mini-ext` 走同一 ELF，但 `probe`/`net` 会校验已有绑定与已装镜像，且仅 Flash 应用经 USB 显式触发无线诊断，见下节。

**只读指不写 Flash。** 从运行中的 `mini-v1` 经 USB 复位进入 ROM 时，实测 `LP_WDT.CONFIG0 = 0xc007ee00`（看门狗已启用）。原先探测约 10 秒后 USB 断开并重新枚举，主机报 `Broken pipe`，而 ROM 计算整个 factory 的 MD5 需要约 23 秒。现在核对设备身份和安全状态后，`probe` 通过 espflash 暂停下载模式下的 LP_WDT，再读取摘要；成功后复位，预检失败时也尝试复位。实板复测已读到更新后的完整摘要，并从 Flash 重新启动。此操作不改变应用的喂狗逻辑。

本板 32 MiB 备份的 SHA-256 已核对，实板引导程序（`0x2000..0x8000`）、分区表（`0x8000..0x9000`）和更新前的整个 `factory`（`0x10000..0xf10000`，15 MiB，MD5 `a670d16057cf85c08689a0764162e54c`）均与备份一致；更新后 `factory` MD5 为 `46186ac3d498287726febb638be4750e`（只针对本次构建）。NVS（`0x9000..0xf000`）和 PHY（`0xf000..0x10000`）不在 `probe` 的比对范围内，`flash`/`run` 会结合备份核对包括这些区域在内的其他 Flash 摘要。

**物理容量不等于镜像头配置。** 原厂引导程序和原应用头均为 DIO、40 MHz、16 MiB，允许 revision 0–199。新应用沿用这一镜像头配置，仅允许 revision 103。实板启动日志显示 ROM 以 DIO 加载引导程序，随后原厂引导程序切到 QIO、40 MHz，仍使用 16 MiB 窗口，从 `0x10000` 加载应用。

## `ui`：EXT 4 寸屏（4-DSI-TOUCH-A）

`just p4 check spotpear-mini ui --release` 只在主机检查镜像。`ui` 是单独的 v1.3 Flash 应用，不支持 RAM 启动。烧录会替换 P4 当前的 factory 应用，按上文先核对备份和板卡。默认镜像在首次打开 Wi-Fi 或蓝牙 BLE 页面时才接上 GPIO14–19 并建立 EXT 会话。带有效开机网络配置的镜像会在开机时启动无线。两种模式均不配置 GPIO54。

按屏背标签选择 [Waveshare 4-DSI-TOUCH-A](https://docs.waveshare.com/4-DSI-TOUCH-A)（ST7701S，480×800，RGB565），对应 Spotpear 示例 `CONFIG_BSP_LCD_TYPE_480_800_4_INCH_A`。`4.3-DSI-TOUCH-A` 共用时序和背光协议，但退出休眠顺序、面板参数及延时不同，不可混用初始化表。

断电检查接线：MIPI 排线接 EXT ⑦ `Display`（P2），不是 ⑤ `Camera`；红黑供电线接 EXT ⑩（P30，5V/GND）和屏幕电源口，不要带电插拔。用 22Pin 0.5 mm 异面白排线时，面对屏背、电源座在左、排线向下，屏幕端金属触点朝观察者、蓝色补强片朝屏背；EXT 端按连接器弹片与 Pin1 核对，避免只凭颜色套用。屏幕端方向参考 [Waveshare User-Guide-Rpi](https://docs.waveshare.com/4-DSI-TOUCH-A/User-Guide-Rpi)，该参考仅用于屏幕端。

GPIO7/8 为 SDA/SCL，100 kHz；`0x45` 是适配板电源/背光 MCU，不是触控或面板 ID。P4 的 VO3 只给 D-PHY 提供 2.5 V，不给背光供电。PHY 配置时钟与 PLL 参考共用 20 MHz，M/N = 50/2，双通道各 500 Mbps；DPI 为 240/8 = 30 MHz，576×870 总时序，约 59.9 Hz。

[`ui`](../firmware/spotpear-mini/src/ui_main.rs) 复用 `demo-ui` 的系统概览、应用列表、Pulse / 08、Wi-Fi 和蓝牙 BLE 面板，另有独立的“课程签到”应用。UI 任务在启动核运行，另启动第二核 worker 在 WPA2 配网时派生 PBKDF2 PMK（worker 或无线预留不可用时不启用无线页面）。静态数据和栈限制在低位 SRAM 的 `0x4ff10000..0x4ff28000`，避免跨入 ROM 数据区。PSRAM 分别预留两个帧缓冲（共 1,536,000 字节）、Slint 的 256 KiB 有界堆，以及无线任务和网络缓冲槽位。`slint-window` 以 `SwappedBuffers` 直接软件绘制 RGB565，有重绘才提交，并等待 VDMA 交还下一块缓冲。此路径不用 v3 HAL、PPA 或页面快照动画。主页每秒由独立任务采样；UI、触控/背光、BOOT/灯珠与无线（首次请求后）均计入负载栏，仅定时栏没有独立任务而为 0。

- 主页右滑或点底部横条切换应用列表，点 Pulse / 08 进入节拍页，点 Wi-Fi 或蓝牙 BLE 打开对应面板。BOOT 在主页打开 Pulse，在 Pulse 中切换播放/暂停，在应用列表返回主页；板载 RGB 灯保留呼吸动画。
- [面板任务](../firmware/spotpear-mini/src/ui_input.rs) 独占 I²C0，按 `0x5D` 的产品 ID 识别 GT911，原生竖屏坐标，空闲/跟踪时分别等待 16/8 ms 再读。读取失败取消手势，1 秒后重试。背光滑块通过 `0x45` 的 `0x96` 调节至 5–100%，重启默认 60%，不写 Flash。
- 无线请求由 `indicator` 任务在首次需要时把 Slot 1 接到 GPIO14–19，随后单个 [`ui_radio`](../firmware/spotpear-mini/src/ui_radio.rs) 任务独占 EXT，并作为 SDIO Slot 1 的唯一所有者串行访问。蓝牙 BLE 只做被动扫描（不发起连接）；Wi-Fi 面向 2.4 GHz，支持开放网络或 WPA2-PSK（8–63 个字符），运行时不向 P4 或 C6 的 Flash 保存网络，跨重启恢复使用下文的封装配置；WPA2 的 PBKDF2 由第二核 worker 计算。DHCP 期间和 Wi-Fi 已连接期间仍可发起 BLE 被动扫描并继续收发；正在扫描 AP 或关联时 BLE 请求排队等待。GPIO54 不驱动。

纠正排线方向后，厂商彩条固件测得 `0x45`、`0x5D` 应答。上版 Rust `ui` 的四笔上电和背光写入均成功，首秒完成 59 帧 DMA 传输、启动后 12 秒内未记录扫描错误，用户已确认其 Slint 屏幕和触摸正常。实板已通过触屏配网和本机配置两种方式连入 WPA2 并取得 IPv4 地址。Wi-Fi 与 BLE 共存行为尚未做实板验证。

通过 USB 单独复位 P4 后，实测多次出现**无线初始化超时**。串口出现 `ext cccr=32 fbr=0 width=4` 和 `ext error=Timeout`，未出现 `ext C6 caps=`，表示已识别 SDIO 卡，但未收到 ESP-Hosted 初始化消息。新版[无线初始化](../firmware/spotpear-mini/src/radio/mod.rs)等待 INIT 超时后会暂停数据通道，最多读走 32 个已就绪的旧包，再打开通道请求 INIT。仍须校验 C6 身份和协议。

本机升级后的实测中，三次 `ext INIT timeout; reopening data path` 都未能恢复通信。连续三轮失败后，无线任务退出，Wi-Fi 页显示“无线异常，请断电重启”。此时应断开 Mini 和 EXT 的全部供电，等几秒后重新上电。保留屏幕排线与供电线连接，无需重新烧录或录入账号。

#### 检查 EXT 收包

旧版在一次冷启动中成功校时，随后串口先报 `course Login Handshake`，之后反复出现 `course DNS Timeout` 和 `course Login Connect`。这个组合说明备用地址也没有建立新的 TCP 连接。只凭屏幕上的域名解析错误无法判定 DNS 服务器故障。

[接收器](../crates/connectivity/wireless/src/hosted/rx.rs)在首个有中断的启动帧上记录 C6 的累计字节数。后续用 20 位 `PKT_LEN` 差值判断有多少数据待取，按最多 1536 字节的 DMA 块读取。每次向上层交付一帧，保留同批未处理的数据。参见乐鑫的[发送模式说明](https://docs.espressif.com/projects/esp-idf/en/stable/esp32c6/api-reference/peripherals/sdio_slave.html)和 [ESP-Hosted 主机驱动](https://github.com/espressif/esp-hosted-mcu/blob/v2.12.12/host/drivers/transport/sdio/sdio_drv.c)。

连网时可用 `just p4 monitor spotpear-mini ui --release --capture-ms 90000` 只读监听。日志中的 `stream=1` 表示 C6 在 INIT 中声明了流模式，`max-batch` 是启动帧之后观测到的最大一批字节数。超过 1536 表示一次通知的待取数据已超出旧版单包缓冲。课程请求失败时的 `rx` 和 `tx` 分别统计本次请求期间整个网卡收发的以太网帧数，包含 DNS 和 ARP，不能直接当作 TLS 读写量。

### Mini 开机联网与校时

使用 Spotpear Mini v1.3、EXT 和 `ui`。第一次在触屏上连入 WPA2-PSK，拿到 DHCP 地址后才替换记住的网络。短时断线按 1、2、4、8、16、32、60 秒退避，之后每 60 秒重试，连续在线满 60 秒后重置退避。自动扫描逐条检查 C6 返回的热点，选择可解封凭据且信号最强的候选。手动列表显示最多 24 个网络，用户选网或输入密码期间暂停自动重连。开放网络不记忆、不自动连接。

**仅本次上电使用**时，无需主机参与。手动断开会暂停重连，手动连回 WPA2 成功后恢复。点“本次忘记”会清除本次运行记住的凭据，不影响当前连接和固件内的配置。

**跨断电使用**时，需要把配置随 `ui` 更新到同一块板。Mini 更新工具会核对整片 Flash，固件运行时不改分区内容。操作前先核对 v1.3 版本、原生 USB 端口、原固件与数据的完整备份和本机绑定。烧录会复位并替换 factory 应用。

以下导出流程适用于已有受保护 `HMAC_UP` 密钥的 KEY5。若 KEY5 用途为 0、未设置读写保护且无错误，可以直接在烧录时完成[本机配置](#本机配置)，跳过导出流程。

1. 先装好本版 `ui`，在屏幕上连入 WPA2 并取得 IPv4 地址。关闭其他串口监听程序，在可信电脑上运行以下命令，看到提示后在板上点“导出配置”。

   ```sh
   just p4 mini-profile
   ```

   默认监听 60 秒，核对 USB 序列号和已有绑定，不主动复位、不核对 ROM MAC。收到完整记录后在 `.p4flash/mini-wifi.profile` 创建仅当前用户可读写的文件。已有同名文件时会拒绝覆盖，可先将旧文件移至安全位置。屏幕显示“USB 已发送”只代表包已交给 USB，保存结果以主机输出为准。

   **已联网却没有导出按钮**时，若 Wi-Fi 页显示“仅本次上电记住，无法导出”，且“课程签到”应用显示“设备密钥不可用”，可直接退出监听。此时没有可导出的配置包，重新输入 Wi-Fi 密码也无法启用账号录入。

   需要区分芯片配置和固件自检问题时，先关闭串口监听，再运行 `just p4 mini-key-status`。该命令会中断当前网络，按已有绑定核对原生 USB、ROM MAC 和 v1.3 版本，仅检查 KEY5 的用途、读写保护及不可纠正错误标志，之后复位回正常启动。它不读取密钥内容、不写 eFuse、不改 Flash。USB 导出要求 `purpose=8`、`read_protected=true`、`write_protected=true`、`data_error=false`。这些标志都符合要求时，仍需检查固件的 HMAC 自检与配置封装。判定依据见乐鑫的 [eFuse 位表](https://github.com/espressif/esp-idf/blob/v5.5.4/components/efuse/esp32p4/esp_efuse_table.csv) 和 [v1 寄存器定义](https://github.com/espressif/esp-idf/blob/v5.5.4/components/soc/esp32p4/register/hw_ver1/soc/efuse_reg.h)。

   若点选加密热点后在显示键盘前重启，请在系统概览检查全局堆上限。旧版 128 KiB 堆在热点列表较长时可能无法分配连续的渲染缓冲。新版上限为 256 KiB。导出时若收到固件的 `PANIC` 或 `FAULT` 报告，工具会提前结束等待。需要诊断时请退出导出命令，运行 `just p4 monitor spotpear-mini ui --release --capture-ms 60000` 后再点选热点。诊断期间不要导出配置或录入账号。

2. 如需课程签到，在这一步之前按[下节](#mini-课程签到)同时导出账号配置，两份配置可合并为一次固件更新。仅需开机联网时，在仓库根目录显式选择配置，先离线检查镜像。环境变量的值是相对于仓库根目录的路径，也可用绝对路径。

   ```sh
   export P4_MINI_WIFI_PROFILE=.p4flash/mini-wifi.profile
   just p4 check spotpear-mini ui --release
   ```

3. 确认备份和板卡后，在同一环境执行 `just p4 flash spotpear-mini ui --release`。后续更新也需设置该变量才会保留开机网络。需要取消时，执行 `unset P4_MINI_WIFI_PROFILE`，再构建并更新无配置镜像。移走主机文件不会改变板上已安装的镜像。

[`p4-v1` 的 HMAC 接口](../crates/platform/p4-v1/src/hmac.rs) 仅使用已设置读写保护、用途为 `HMAC_UP` 的 KEY5，不编程 eFuse。实现参考 Espressif 的 [P4 ROM 符号](https://github.com/espressif/esp-idf/blob/v5.5.4/components/esp_rom/esp32p4/ld/esp32p4.rom.ld)和 [eFuse 位表](https://github.com/espressif/esp-idf/blob/v5.5.4/components/efuse/esp32p4/esp_efuse_table.csv)。板端按设备 MAC、用途和原始 SSID 派生密钥，用 AES-256-KW 封装 PMK。导出记录不含明文密码、明文 PMK 或 SSID。仍应妥善保管配置和镜像。在默认镜像中，若没有可用的受保护密钥或自检失败，只能在本次上电期间记住网络，页面不提供导出按钮。请勿为启用此功能写入 KEY5。

取得 WPA2 地址后，固件通过 DNS 和 UDP 123 查询 [Cloudflare](https://developers.cloudflare.com/time-services/ntp/usage/) 的 `time.cloudflare.com`，失败时改用[阿里云](https://help.aliyun.com/zh/ecs/user-guide/alibaba-cloud-ntp-server/)的公网域名 `ntp.aliyun.com`。每个域名最多尝试两个不同的 IPv4 地址，同一轮不重复请求相同地址。遇到服务器拒绝请求时跳过该域名。成功后每小时更新，整轮失败后等一分钟重试。Wi-Fi 页显示 UTC+8，本次采样满六小时失效。NTP 没有身份认证，HTTPS 仍会验证证书链、主机名和时间。

若持续显示“等待网络校时”，可用 `just p4 monitor spotpear-mini ui --release --capture-ms 90000` 只读监听，期间无需断开 Wi-Fi。新版每约 10 秒输出一次 `ui`、`frames` 和 `ntp`。正常显示时 `ui=on` 且帧计数持续增加。若 `ui=off`，显示任务未运行，屏幕可能停在最后一帧，无线和课程任务仍可独立运行。`ntp=ok` 表示有可用时间，`dns-failed` 表示域名解析失败，`no-reply` 表示发出校时请求后未收到回复。校时失败时还会记录单次请求的错误。课程任务会记录登录、课表查询及签到的结果，不输出账号、密码或课程 ID。SDIO 身份不匹配、持续的总线故障等仍会停止无线任务。

### Mini 课程签到

仅适用于带 EXT 的 Spotpear Mini v1.3 和 `ui` 应用，需 2.4 GHz WPA2-PSK 网络。**嵌入账号配置后，固件会在校时成功后自动登录，并在课程窗口内自动提交签到。** 默认镜像不含账号。请仅在允许使用该方式的课程中使用。

从系统概览向右滑动或点底部短条，打开“应用列表 → 课程签到”。页面显示 UTC+8 日期和时间、已确认节数、上次课表同步时间及最近的服务状态。当天课程按开始时间排序，上下滑动可查看其余课程。点一节课查看课程名、教师、上课时间、时长、倒计时和签到说明。点左箭头所在的返回按钮或按 BOOT 逐级返回。关闭页面后，后台任务继续运行。

只有成功查询当日课表且没有排期时才会显示“今日无课”。断网后保留当天最近一次课表并标记离线，跨日或时钟失效时隐藏旧课表。课程结束但未取得确认时显示“未确认”，可向学校系统核实。课程名和教师名由接口提供，分别最多显示 96 和 48 个 UTF-8 字节。动态字库覆盖 GB2312 汉字和常用符号，缺字显示为“□”。课表只保存在内存中，串口不会输出课名或教师。

两种配置方式都可以在 `Course password` 提示处直接按回车，沿用原签到脚本的 UCAS 初始密码。改过密码的账号请填写当前密码。首次配网需要 Wi-Fi 密码。同板更新时可在[本机配置](#本机配置)模式下沿用网络和账号。

#### 排查登录失败

Wi-Fi 页面出现本地时间，说明已取得有效校时样本。旧版的“登录失败，稍后重试”也可能由连接超时或回包格式异常引起。先在电脑的可信终端检查，无需插入 USB、复位或重新烧录。

```sh
just p4 mini-course-check
just p4 mini-course-check --login
```

第一条只读取课程服务的时间。第二条隐藏输入学号和密码，向 `iclass.ucas.edu.cn:8181` 发送一次登录请求，解析返回的会话后立即丢弃。

要验证服务是否接受新会话，直接运行 `just p4 mini-course-check --schedule` 即可，无需先运行 `--login`。它登录一次，随后按 UTC+8 的当天日期读取一次课表。显示 `iClass login + schedule OK (host HTTPS)` 表示课表查询和解析也已成功，包括当天无课的情况。检查使用电脑的 DNS 和 TCP、Mini 的证书校验、HTTP 和课程协议代码。不读取板上配置，不保存账号，不打印课表，不提交签到。

- `iClass login OK (host HTTPS)` 表示电脑上本次输入的账号已通过登录验证。仍需单独确认板上配置和无线链路。
- `iClass login rejected` 表示登录接口返回非成功状态，尚未发出课表请求。`iClass login OK, schedule check failed` 表示登录回包已通过检查，后续课表请求或解析失败。工具只显示短数字 `STATUS`、`ERRCODE` 和能从提示中识别的固定错误类别，不显示服务返回的原文。仅凭非零状态不能判定是密码错误。
- 若出现拒绝，请先暂停其他设备上的自动登录，避免多个客户端同时重试。若提示账号锁定或需要额外验证，请通过学校官方入口处理。板上固件在登录被拒或登录回包格式异常后会等 15 分钟再尝试。手动反复复位会重置这个等待时间。
- `invalid iClass login response (...)` 表示收到了 HTTP 成功响应，但登录回包不符合预期。括号内只列字段名或格式类别，例如 `result.sessionId missing or null`。连接或 HTTP 出错时，工具会报告失败阶段。排查时只分享检查结果，不提供账号、密码、会话或原始回包。

“课程签到”应用区分域名解析、连接、超时、HTTP、登录拒绝和响应格式异常。串口会在等待重试期间重复报告错误类别，便于开机后再连接监听。每约 10 秒的状态行中，`course=ok` 表示最近一次课表查询成功或签到已确认，`course=err` 表示课程任务报告了错误，`course=wait` 表示等待、请求中或尚未配置。确认具体签到结果请查看“课程签到”应用或 `course confirmed` 日志。

Mini 每次请求优先使用 DHCP 提供的 DNS。解析最多占本次请求时限的四分之一，且不超过 2.5 秒。若没有 DNS、没有可用的 IPv4 应答或解析超时，串口会输出 `course DNS … fallback`，随后尝试[备用地址](../firmware/spotpear-mini/src/course.rs) `124.16.75.106`。该地址来自本地路由器的 A 记录，已在同一 Wi-Fi 下通过主机 TLS 1.2 证书验证，服务迁移时可能失效。备用地址仅用于建立 TCP 连接，SNI、证书校验和 HTTP Host 仍使用 `iclass.ucas.edu.cn`。断网或租约变化会取消当前请求。备用路径不会重发已提交的表单。

#### 本机配置

仅适用于[已绑定](../README.md#物理设备与本机绑定)的 Mini，且 KEY5 须同时满足 `purpose=0`、`read_protected=false`、`write_protected=false`、`data_error=false`。此模式须显式选择，不写 eFuse，不能与下文的 KEY5 配置文件混用。

**能物理读取完整 Flash 的人可以恢复 Wi-Fi 连接凭据和课程账号密码。** 软件密钥随配置一起写入板上 Flash。请妥善保管板卡及其备份，使用可信电脑和直连 USB 线。先核对目标板，确认已完整备份原固件和数据后，在仓库的 `nix develop` 环境中执行以下命令。烧录会替换 factory 应用并复位。

```sh
unset P4_MINI_WIFI_PROFILE P4_MINI_COURSE_PROFILE
just p4 flash spotpear-mini ui --release --local-setup
```

在交互终端依次输入 Wi-Fi 的 SSID、WPA2 密码、课程账号和密码。输入均不回显，无需额外解锁口令。烧录时，主机在内存中将配置装入应用镜像，不生成配置文件，也不把凭据写入构建出的 ELF。

重新上电后，Mini 会自动联网、校时并运行签到任务。Wi-Fi 页显示“本机配置，更新时可保留网络”。此时不支持通过 USB 导出网络或录入课程账号，无需运行 `mini-profile` 或 `mini-course`。要停用，保持上面的环境变量未设置，烧录不带 `--local-setup` 的默认镜像。

更新同一块板的固件时，加上 `--keep-setup` 可以沿用完整配置，无需输入 Wi-Fi 或课程账号信息。

```sh
just p4 run spotpear-mini ui --release --local-setup --keep-setup --capture-ms 90000
```

若要更换课程账号或密码，将 `--keep-setup` 换成 `--keep-wifi`，按提示录入新账号和密码。若要更换 Wi-Fi 或重新生成软件密钥，去掉保留选项，仅用 `--local-setup` 重新录入全部配置。

两种保留选项都要求使用可信电脑和直连 USB。工具核对绑定、芯片、KEY5 和上次烧录校验记录后，通过 USB 将原配置槽读入主机内存。槽内包含软件密钥，请保护好电脑和连接。工具验证配置所属设备及完整性，保留原密钥和 Wi-Fi 密文，按所选模式沿用或替换课程账号，不解开旧凭据，不生成配置文件。缺失校验记录、换板或配置异常时会停止写入。

#### 使用受保护的 KEY5 配置

1. 进入仓库的 `nix develop` 环境。先用 `just p4 check spotpear-mini ui --release` 检查默认镜像。若板上还没有本版 UI，须先确认目标设备、v1.3 芯片版本和完整原厂备份，再用 `just p4 flash spotpear-mini ui --release` 安装。若尚未绑定，此次烧录须加 `--port /dev/ttyACM0`（替换为实际端口）。之后的命令通过[本机绑定](../README.md#物理设备与本机绑定)自动定位板卡。
2. 在触屏上连入 WPA2，取得 IPv4 地址。按[开机联网与校时](#mini-开机联网与校时)中的步骤，用 `just p4 mini-profile` 和“导出配置”保存开机网络。两次导出之间无需重新烧录。若设备没有受保护的 KEY5 或自检失败，将无法通过 USB 配置账号。不要写入 eFuse。
3. 关闭占用串口的监视程序，使用可信电脑和直连 USB 线执行以下命令。终端隐藏输入账号和密码，账号最长 64 字节，密码最长 96 字节。等终端提示后，再打开“应用列表 → 课程签到”，点一次“配置账号”。

   ```sh
   just p4 mini-course
   ```

   主机核对本机绑定和 USB 序列号，不主动复位，不读 ROM MAC。只有收到屏幕操作触发的就绪包后才会发出凭据。**首次录入时 USB 上传输明文**，不要通过远程串口、录制工具或不可信设备配置。板上用独立于 Wi-Fi 的设备密钥封装账号密码，主机只写入 `.p4flash/mini-course.profile`，权限为 `0600`，不覆盖已有文件。以主机保存成功提示为准。当前已装镜像的账号不会被这次录入改变。

4. 在仓库根目录选择两份密文，先离线检查镜像，确认备份后再烧录。烧录会更新 factory 应用并复位。

   ```sh
   export P4_MINI_WIFI_PROFILE=.p4flash/mini-wifi.profile
   export P4_MINI_COURSE_PROFILE=.p4flash/mini-course.profile
   just p4 check spotpear-mini ui --release
   just p4 flash spotpear-mini ui --release
   ```

   开机后可拔掉与电脑的数据连接，仍需持续供电。在“课程签到”应用查看登录、逐节课表、已确认数或错误状态。只嵌入账号时，每次开机需手动连入 WPA2。要停用签到，执行 `unset P4_MINI_COURSE_PROFILE` 后重新构建并更新镜像。需要更换账号时先安全移走旧配置，再录入并更新。保护好密文和构建产物，它们可在原板上使用。清除主机文件、退出当前 shell 或“本次忘记”均不会撤销已烧录的账号。

#### 运行与验证

- [课程任务](../firmware/spotpear-mini/src/ui_course.rs)与屏幕独立，在已联网、时钟有效且账号配置可用时运行。一个账号每天最多 16 条排期。按 UTC+8 的上课时刻至下课前执行，沿用原脚本服务器时间减 3 秒的校准规则，不随机提前。断线、请求取消、跨日和结果不明时先读服务端状态。登录被拒后至少等待 15 分钟再试。详见[课程服务](../crates/support/course-schedule/README.md)。
- [HTTPS 适配](../firmware/spotpear-mini/src/ui_https.rs)固定连接 `iclass.ucas.edu.cn:8181`。使用 [BearSSL 上游源码](https://www.bearssl.org/gitweb/?p=BearSSL;a=commit;h=7bea48e5e850ab4cafbe68d3765cdaba13a86d6f)及[其许可](../crates/connectivity/p4-tls/BEARSSL-LICENSE.txt)，由 Nix 生成公共根证书表并通过 Clang 构建 RISC-V 版本。只允许 TLS 1.2 ECDHE 与 AEAD 套件，检查证书链、主机名及时间，不跟随重定向，不回落明文。请求的 HTTP 表单沿用原客户端的验证地址字段，板端不会另行访问该地址。NTP 本身未经认证。
- 在 PSRAM 额外预留约 82 KiB，含 TLS 上下文、2 KiB 请求和 32 KiB 回包缓冲。支持 HTTP/1.1 的 Content-Length 和 chunked 响应，超限、压缩或截断都按失败处理。单次 HTTPS 交换最多 12 秒，提交还受剩余课程窗口限制。若显示“证书或安全连接失败”，先检查校时及服务端证书链、协议兼容性，不要禁用校验。
- Mini v1.3 + EXT 实板在保留本机配置更新后，已自动完成 DHCP、校时、登录和当日课表查询，串口依次报告 `course login ok` 和 `course schedule ok`。本次监听没有收到具体课程的签到确认。下列主机测试使用合成账号和本地 HTTPS 服务，覆盖服务端已提交但回包丢失的情况。

```sh
cargo test --locked --target host-tuple -p p4-tls course_over_https
cargo test --locked --target host-tuple -p course-schedule
```

## mini-ext 实测

`mini-ext` 是 `spotpear-mini-v1` 同一 bin 的别名，不新增 ELF，固件实现见 [`v1/radio`](../firmware/spotpear-mini/src/v1/radio/mod.rs)。plain `mini-v1` 的 `probe` 仍是原只读布局核对；`mini-ext` 的无线路径仅在 Flash 应用且经 USB 显式触发时启动，RAM 路径只跑旧自检，GPIO54 不驱动。以下命令按已有绑定自动选板。实测记录仅覆盖下列固件功能。

```sh
just p4 probe spotpear-mini mini-ext --release
just p4 net spotpear-mini 'SSID' --app mini-ext --release
```

- `probe` 校验本机绑定与已装镜像，经 Slot 1 GPIO14–19 识别到 `0092:6666`（2 个 I/O function，数据通道使用 function 1），CCCR `0x32`，以 4-bit、4 MHz、IDMAC 通信；收到 Hosted-MCU 2.12.9、caps `0x0d`。传输和 RPC 参考[官方 ESP-Hosted-MCU v2.12.12](https://github.com/espressif/esp-hosted-mcu/tree/v2.12.12)。实测 BLE 被动扫描 63 条广播报告（按报告计数，未按设备去重）、Wi-Fi 扫描 12 个 AP；这些是报告/记录数，不是设备数，也不代表联网或 GATT。
- `net` 在关联成功后执行单轮 DHCP + DNS/HTTP/NTP/网关自检；面向 2.4 GHz WPA2，密码在本地终端交互输入，主机推导 PMK。PMK 与密码同样敏感，USB 和 SDIO 传输未加密，只在可信连接上使用。C6 使用 RAM 配置，不刷写其固件。实测用不存在的 SSID 一次性配网后收到 `Disconnected` 并结束，未验证成功联网，不承诺未验证内容。
- Flash 路径共预留 110,080 B PSRAM，其中无线任务和网络缓冲占 43,904 B；RAM 自检仍预留 66,176 B。

## 后续移植顺序

1. **运行时边界。** 已在 SRAM 和 Flash 两条路径验证动态调频下的 SYSTIMER 中断、WFI 唤醒和逐核 Embassy 调度（每秒 43 个 SYSTIMER 中断、63 字节 `b2=` 心跳、`core1=ok ticks=6 ipi=13/7`）；`p4-runtime` 提供按 `Hart` 隔离的无 HAL 执行器，v1.3 的 PAC 驱动、时钟、中断、计时、片上自检、PSRAM 初始化、ECO1 AXI GDMA 内存拷贝和可选 `Startup::start_worker()` 由 [`p4-v1`](../crates/platform/p4-v1/) 承载：boot/worker 栈为 16/4 KiB，两核各有独立 CLIC 和执行器，共享时间队列与启动核的单个 SYSTIMER comparator，通过双向 IPI 唤醒，仅启动核操控 DMA、USB 和动态调频；固件保留启动、任务和 USB 诊断协议。无面板依赖的 RGB565 布局、`Mask`/`Accelerator` 与 v3 HAL 的 PPA/DMA2D 操作在 [`p4-graphics`](../crates/platform/p4-graphics/)，`display` 仅适配 `Panel`/`Frame` 并保留显示相关 API。Mini v1.3 的 DMA2D 未验证，不声明支持；AXI GDMA 仅用于上述 SRAM/PSRAM 对齐内存拷贝。下一步在保留早期阈值与 ROM 差异的前提下核对会触及临界区的 HAL/`esp-sync` 等价路径，继续验证嵌套临界区、长时间 USB 背压和更多定时任务。比对乐鑫 `hw_ver1`、`hw_ver3` 的 USB Serial/JTAG 和 TIMG 寄存器宏未发现差异，优先复用相关逻辑，但仍需验证时钟门控和中断路由。社区 [PR #5695](https://github.com/esp-rs/esp-hal/pull/5695) 报告 v1.0 上已跑通类似功能，但未合并，且没有解决这里的 ROM 和链接布局问题。
2. **冷启动与长期运行。** 断电再上电和长期负载仍需独立验证。按[官方勘误](https://docs.espressif.com/projects/esp-chip-errata/en/latest/esp32p4/02-errata-summary/index.html)核对 v1.3 列，尤其是 APM-560、RMT-176/897；不可把 v3.0 专属的 MSPI 条目套到 v1.3。
3. **按固件兼容性验收写入路径。** 仓库没有全仓统一版本门槛：默认 `system` 监控仍限 v3.x，v3 应用继续保留 [`p4` 的 v3.0 烧录门槛](../tools/p4/src/flash/image.rs)，而 v1.3 的 `mini-v1` 使用独立写入路径。`mini-v1` 的 `flash`/`run` 要求工作区构建（不支持 `--elf`）、原生 USB 端口、经 SHA-256 校验的 32 MiB 备份、原厂引导程序和分区表 MD5，以及 rev1 RAM stub 的整片读回；仅写入经核验的应用所在扇区，并在写入前后核对 factory 与其他区域摘要，不修改原厂引导程序、分区表及用户数据。未来若开放更多早期芯片烧录，须独立验收：早期产物同时限定上下界，并校验实际 ELF、芯片和引导布局的对应关系，包括手动 `--elf` 路径。不能根据板名或 Flash 容量推断 revision，也不能只做最低版本比较让早期镜像误刷到 v3.x。
