# Spotpear Mini：ESP32-P4 v1.3 兼容性调查

**这块 v1.3 实板不能运行当前 v3.x 的 `spotpear-mini-monitor`，但可以运行同一包内 v1.3 专用的 `mini-v1` 应用。** 原生 USB 串行接口已与 ROM 通信；`espflash 4.7.0 board-info`、`just p4 devices --identify` 和独立的 `esptool 5.6.0 --no-stub read-mac` 都报告 v1.3。Flash 为 32 MiB，PSRAM 的 32 MiB 来自板主确认，应用尚未初始化验证。已用同一 `mini-v1` ELF 从 SRAM 运行并从 Flash 启动：核对 32 MiB 原始备份和 SHA-256 后，经 rev1 RAM stub 更新 factory 应用，硬复位后由原厂引导程序从 Flash 启动。尚未验证断电冷启动、PSRAM、温度、DFS，以及监控固件的 `defmt` 或 JTAG 调试。其他同名板需单独识别 revision。

## 为什么不能只改最低版本

[esp-hal 1.3.0](https://github.com/esp-rs/esp-hal/blob/esp-hal-v1.3.0/esp-metadata/devices/esp32p4/soc.toml) 明确不支持 v3.0 以下的 P4。乐鑫也将 [0.x/1.x 和 3.x 分开构建](https://github.com/espressif/esp-idf/blob/master/components/esp_hw_support/port/esp32p4/Kconfig.hw_support)，旧版镜像的最高 revision 为 199。`espflash` 4.7 的 `image_format/idf.rs` 有 `esp32p4-v0` 和 `esp32p4-v3` 两种引导程序，选对引导程序并不会修正应用里的指令、栈和 ROM 地址。

仓库不设全仓统一的芯片版本要求，是否可用按具体固件与板卡的兼容性判断，不能从板型名或 Flash 容量推断 revision。以下是对 `just p4 check spotpear-mini --release`（当前 v3 HAL 默认监控镜像）生成的 ELF 做的静态检查。地址和数量仅对应这次构建，不能拿来做二进制替换。

| 路径 | 当前镜像 | v1.3 需要的行为 |
|---|---|---|
| 临界区与中断 | `esp_hal::init` 的反汇编中有 `csrrw …,0x347,…`；中断入口读 `0xfb1` | 阈值通过内存映射寄存器设置，写后读回再开中断；`mintstatus` 为 `0x346`。需同时审计 `esp-sync` 和 HAL，不能只改中断入口。 |
| ROM 算术 | `Monitor::snapshot`、定时器等共 25 处调用 `0x4fc00838`，按 ECO5 解析为 `__udivdi3` | 该地址为 `__subvdi3`，早期 `__udivdi3` 位于 `0x4fc00844`。即使成功打印，时间和负载计算也可能错误。 |
| ROM 数据 | `esp_hal::init` 写 `syscall_table_ptr` 到 `0x4ffbffe4`，`Flash::new` 读 `rom_spiflash_legacy_data` 于 `0x4ffbffe8` | 旧地址为 `0x4ff3ffe4`、`0x4ff3ffe8`。`esp-rom-sys` 0.1.6 默认包含 `eco5` 链接脚本，`additional.ld` 也有独立地址，需整体核对。 |
| SRAM 和缓存 | `.trap` 起于 `0x4ff40000`，`_stack_start_cpu0 = 0x4ffadfc0` | 早期布局低段从 `0x4ff00000` 开始，常规应用低段上界 `0x4ff2bbd0`；高段从 `0x4ff40000` 开始，大小 `512 KiB − L2 缓存大小`。例如 256 KiB 缓存时上界是 `0x4ff80000`，当前栈顶超过此界。实际缓存配置未读取。 |
| 时钟 | [`power-management`](../crates/platform/power-management/src/p4.rs) 使用 400 MHz CPLL 分频计划，启动 200 MHz；Mini 还会初始化 PSRAM | 乐鑫早期 CPLL 路径使用 90/180/360 MHz，MPLL 也有独立配置。不能照搬 400 MHz 分频表或仅将应用策略设为固定频率。 |

依据：[CLIC 定义](https://github.com/espressif/esp-idf/blob/master/components/soc/esp32p4/include/soc/interrupt_reg.h)、[阈值访问顺序](https://github.com/espressif/esp-idf/blob/master/components/riscv/include/esp_private/interrupt_clic.h)、[ROM 脚本选择](https://github.com/espressif/esp-idf/blob/master/components/esp_rom/CMakeLists.txt)与[早期 libgcc 表](https://github.com/espressif/esp-idf/blob/master/components/esp_rom/esp32p4/ld/esp32p4.rom.eco0_4.libgcc.ld)、[SRAM 布局](https://github.com/espressif/esp-idf/blob/master/components/esp_system/ld/esp32p4/memory.ld.in)、[时钟配置](https://github.com/espressif/esp-idf/blob/master/components/esp_hw_support/port/esp32p4/rtc_clk.c)。ESP-IDF 仅作为硬件参考，不是固件依赖。

## SRAM 与 Flash 启动（v1.3 实测通过）

[`firmware/spotpear-mini`](../firmware/spotpear-mini/Cargo.toml)（包 `firmware-spotpear-mini`）提供 `spotpear-mini-v1`（别名 `mini-v1`）。[应用入口](../firmware/spotpear-mini/src/main.rs)复用无 HAL 的 [`p4-runtime`](../crates/platform/p4-runtime/src/lib.rs) 执行器，使用 `esp32p4` PAC、[早期 CLIC 和临界区](../firmware/spotpear-mini/src/interrupt.rs)与 [SYSTIMER](../firmware/spotpear-mini/src/time.rs)，不链接 v3 HAL。[链接脚本](../firmware/spotpear-mini/mini.x)在 `0x4ff10000` 起的 16 KiB SRAM 窗口中为载荷保留最多 12 KiB，栈顶为 `0x4ff14000`；另保留应用描述符和 Flash 入口两页映射，Flash 入口立即跳入 SRAM。

同一 ELF 支持从 SRAM 运行或经原厂引导程序从 Flash 启动：

```sh
just p4 check spotpear-mini mini-v1 --release
# 会复位；将端口替换为已核实的原生 USB Serial/JTAG 端口
just p4 ram spotpear-mini mini-v1 --release --port /dev/ttyACM0
# 会复位并写入 Flash；同样须显式指定已核实的原生 USB Serial/JTAG 端口
just p4 run spotpear-mini mini-v1 --release --port /dev/ttyACM0
```

- `just p4 check spotpear-mini mini-v1 --release` 离线检查并打包 65,616 字节的 factory 应用（不是 32 MiB 镜像）：校验入口 `0x40010020`、两页 MMU 映射、应用描述符、SRAM 段、revision 103（min/max 均为 103）应用头以及校验和与 SHA-256。该命令不访问设备，离线证据不能当作启动验证。
- 本板 debug（省略 `--release`）和 release 均通过 `just p4 ram spotpear-mini mini-v1 --release --port <端口>`：主机校验 10 个连续的 1 s 区间（时间戳递增、SYSTIMER 中断计数逐次加一、WFI 空闲累计约 1 s、CPU 频率一致且非零，主机墙钟 9.5–10.5 s），实测 CPU 为 360 MHz。应用经 USB 文本输出 `p4-v1 RAM us=… irq=… idle=… MHz=360`，不是 `defmt`。
- 经授权执行 `just p4 run spotpear-mini mini-v1 --release --port <原生 USB 端口>` 成功：原厂引导程序硬复位后从 Flash 启动 `mini-v1` APP，10 个 SYSTIMER/IRQ/WFI 区间通过，测得 90 MHz（RAM 中测得 360 MHz）。这次测试是 USB 硬复位，不是断电冷启动。
- [主机工具](../tools/p4/src/ram.rs)在 SRAM 模式下通过 ROM 下载已验证的载荷并复核身份，再从 `0x4ff10000` 执行。测试结束后尝试复位回 Flash，不加载 stub、不写入 Flash。

`mini-v1` 设备命令只接受工作区构建与显式指定（或 `ESPFLASH_PORT`）的原生 USB 端口，不支持 `--elf`。`flash`/`run` 更新 factory 应用；`run` 不带采集参数时复位并核对 10 个 SYSTIMER/IRQ/WFI 区间，`flash` 复位后不监视。`monitor` 可只听 USB 纯文本且不主动复位；`probe`、`monitor`、`ram` 不写入 Flash，`ram` 与 `probe` 不创建绑定，写入前才建立绑定。

[`mini_v1.rs`](../tools/p4/src/flash/mini_v1.rs) 在写入前核对 P4 v1.3、安全状态、40 MHz 晶振、32 MiB Flash、ROM MAC 与原生 USB 序列号及已有本机绑定，并检查完整原厂引导程序（`0x2000..0x8000`）和分区表（`0x8000..0x9000`）的 MD5（`probe` 走 ROM，`flash`/`run` 经 rev1 RAM stub）。`flash`/`run` 必须使用 rev1 RAM stub（`--flash-mode auto` 或 `stub`），拒绝 ROM 模式：早期 ROM 对高 16 MiB 的读回会绕回低窗口，只有 rev1 RAM stub 才能核验全部 32 MiB。

[`mini_v1_update.rs`](../tools/p4/src/flash/mini_v1_update.rs) 要求 `.p4flash/` 中已有经 SHA-256 校验的 32 MiB 备份（`mini-<USB 序列号去冒号>-original/` 下的 `flash.bin` 与 `flash.sha256`），并按备份计算替换应用后的完整 factory MD5。写入前要求 factory 摘要匹配原始备份、本次目标镜像或同一备份的上次验证回执，分区外的内容须与备份一致；写入时仅覆盖应用所在扇区并用 `0xff` 填充到扇区边界，不修改 factory 尾部；写入后重新核对整个 factory 的 MD5，并核对其他 Flash 区域读回摘要与备份一致，再写入回执文件。原厂引导程序、分区表和用户数据不在写入范围内。

本板 32 MiB 原始备份和 SHA-256 已核对。更新前整个 `factory`（`0x10000..0xf10000`，15 MiB）的 MD5 为 `a670d16057cf85c08689a0764162e54c`；首次实板烧录后的 `factory` MD5 为 `46186ac3d498287726febb638be4750e`（重构前的构建，不是后续版本的固定值）。当时只写 `0x10000..0x21000` 的 17 个扇区，其他区域全部读回摘要均未变化。

## 只读探测原厂 Flash（v1.3 实测通过）

```sh
# 会复位；须显式指定已核实的原生 USB Serial/JTAG 端口
just p4 probe spotpear-mini mini-v1 --release --port /dev/ttyACM0
```

[`probe`](../tools/p4/src/flash/mini_v1.rs) 通过 ROM 检查 P4 v1.3、安全状态、40 MHz 晶振、32 MiB Flash 和 MAC（与 USB 序列号及已有绑定比对）。原厂引导程序和分区表按完整区域的 MD5 比对，不匹配即停止；应用可替换，因此只输出整个 `factory` 分区的 MD5，需另与备份或上次更新回执比对。命令不写 Flash、不加载 stub、不创建绑定，不支持无线诊断；复位后可配合 `--capture-ms`/`--expect` 采集 USB 文本，`monitor` 也可只听 USB 纯文本而不主动复位。

**只读指不写 Flash。** 从运行中的 `mini-v1` 经 USB 复位进入 ROM 时，实测 `LP_WDT.CONFIG0 = 0xc007ee00`（看门狗已启用）。原先探测约 10 秒后 USB 断开并重新枚举，主机报 `Broken pipe`，而 ROM 计算整个 factory 的 MD5 需要约 23 秒。现在核对设备身份和安全状态后，`probe` 通过 espflash 暂停下载模式下的 LP_WDT，再读取摘要；成功后复位，预检失败时也尝试复位。实板复测已读到更新后的完整摘要，并从 Flash 重新启动。此操作不改变应用的喂狗逻辑。

本板 32 MiB 备份的 SHA-256 已核对，实板引导程序（`0x2000..0x8000`）、分区表（`0x8000..0x9000`）和更新前的整个 `factory`（`0x10000..0xf10000`，15 MiB，MD5 `a670d16057cf85c08689a0764162e54c`）均与备份一致；更新后 `factory` MD5 为 `46186ac3d498287726febb638be4750e`（只针对本次构建）。NVS（`0x9000..0xf000`）和 PHY（`0xf000..0x10000`）不在 `probe` 的比对范围内，`flash`/`run` 会结合备份核对包括这些区域在内的其他 Flash 摘要。

**物理容量不等于镜像头配置。** 原厂引导程序和原应用头均为 DIO、40 MHz、16 MiB，允许 revision 0–199。新应用沿用这一镜像头配置，仅允许 revision 103。实板启动日志显示 ROM 以 DIO 加载引导程序，随后原厂引导程序切到 QIO、40 MHz，仍使用 16 MiB 窗口，从 `0x10000` 加载应用。

## 后续移植顺序

1. **接入完整运行时。** 已在 SRAM（360 MHz）和原厂 Flash 启动（90 MHz）验证固定时钟下的 SYSTIMER 1 Hz 中断、WFI 唤醒和最小 Embassy 调度；共享无 HAL 执行器由 `p4-runtime` 提供，v1.3 的 SYSTIMER 仍在 Mini 包。下一步在保留早期阈值与 ROM 差异的前提下核对会触及临界区的 HAL/`esp-sync` 等价路径，验证嵌套临界区、USB 背压和更多定时任务，再接监控固件。比对乐鑫 `hw_ver1`、`hw_ver3` 的 USB Serial/JTAG 和 TIMG 寄存器宏未发现差异，优先复用相关逻辑，但仍需验证时钟门控和中断路由。社区 [PR #5695](https://github.com/esp-rs/esp-hal/pull/5695) 报告 v1.0 上已跑通类似功能，但未合并，且没有解决这里的 ROM 和链接布局问题。
2. **逐项恢复监控。** 先测栈边界、温度和 Flash 只读容量，再单独验证 PSRAM 与缓存，最后重算 DFS。按[官方勘误](https://docs.espressif.com/projects/esp-chip-errata/en/latest/esp32p4/02-errata-summary/index.html)核对 v1.3 列，尤其是 APM-560、RMT-176/897；不可把 v3.0 专属的 MSPI 条目套到 v1.3。
3. **按固件兼容性验收写入路径。** 仓库没有全仓统一版本门槛：默认 `system` 监控仍限 v3.x，v3 应用继续保留 [`p4` 的 v3.0 烧录门槛](../tools/p4/src/flash/image.rs)，而 v1.3 的 `mini-v1` 使用独立写入路径。`mini-v1` 的 `flash`/`run` 要求工作区构建（不支持 `--elf`）、显式原生 USB 端口、经 SHA-256 校验的 32 MiB 备份、原厂引导程序和分区表 MD5，以及 rev1 RAM stub 的整片读回；仅写入经核验的应用扇区（本次为 `0x10000..0x21000` 的 17 个扇区），并在写入前后核对 factory 与其他区域摘要，不修改原厂引导程序、分区表及用户数据。未来若开放更多早期芯片烧录，须独立验收：早期产物同时限定上下界，并校验实际 ELF、芯片和引导布局的对应关系，包括手动 `--elf` 路径。不能根据板名或 Flash 容量推断 revision，也不能只做最低版本比较让早期镜像误刷到 v3.x。
