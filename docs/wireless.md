# 无线模块参考

本文补充 [README](../README.md)。所有会烧录或复位设备的 `just p4` 命令都须先确认芯片 revision ≥ v3.0、备份原固件和数据，并使用可信的 `UART-DEBUG` 串口；见[安全前置](../README.md#安全前置确认版本备份和分区兼容)。板名只选择软件目标，不等于已匹配物理设备。

通用约定：`just build` 和 `just check` 只面向全工程。板型、镜像和设备操作统一使用 `just p4 <子命令> ...`，用 `just p4` 列出子命令、`just p4 <子命令> --help` 查看参数。`p4` 的 `build/check/run/flash/monitor/probe` 子命令通过 Cargo JSON 输出定位 ELF；默认 debug，`--release` 选发布版。用 `--elf PATH` 替代应用选择器时不重新构建；`just p4 build --elf PATH` 和 `just p4 check --elf PATH` 可省略板型，设备命令仍须提供板型以便校验本机绑定 MAC（`monitor` 只监听，不校验）。`just p4 monitor` 默认采集 15000 ms；`run`、`probe`、`monitor` 支持 `--capture-ms N` 和 `--expect TEXT`，其中 `run`/`probe` 的 `--expect` 必须显式配合 `--capture-ms`；普通监视未指定 `--expect` 时固件报错不会自动判失败。`just p4 wifi`/`just p4 net`/`just p4 sdio` 的 `--app`、`--elf`、`--release`、`--capture-ms` 以及串口参数 `--port`/`ESPFLASH_PORT`、`--baud` 见下文各节；`--flash-mode auto|rom|stub` 仅用于 `just p4 check`/`flash`/`run`，不接受于网络诊断。

## 硬件事实与来源

- `board::smartarduino` 为 ESPP4-A 分配 SDMMC Slot 1 接线：D0–D3 为 GPIO14–17，CLK 为 GPIO18，CMD 为 GPIO19。解构 `Board { soc, devices }` 后，固件可将 `devices.network` 交给 `p4_wifi::sdio`，转换成只含 SDHOST 和这六根线的 `board_core::p4::SdioSlot1`；也可交给 `devices.extras.sd_card.with_host` 使用 Slot 0。两条路径消耗同一个 SDHOST，只能选其一。
- GPIO54 由板型保留，不交给 SDIO 驱动。复位极性和保持时间未确认，**不要主动驱动**。参考 [D40N 平台复位](https://github.com/OpenSiFli/SiFli-SDK/blob/538c8074d9b43bbb7e823709251beab28a7e9145/customer/peripherals/wifi/aic8800d40-n/platform/hal/plat_port.c#L316-L343)通过电源脚复位整芯片；[板商资料](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/components/p4_wireless/README.md#L206-L214)未给出 GPIO54 的极性和时序。
- [Doiting ESPP4-A 手册](https://github.com/doit-open-org/chip_specification_sheet/blob/74e7c0e8f8259ad9976b33c9b138ec8cd23f01af/ESP32_P4/ESPP4-A_User_Manual.pdf)第 9 页将引脚 70（GPIO54）标为 AIC `PWR_EN`，69（GPIO53）标为唤醒，71 是模组 `EN`。第 20 页的低有效、至少 1 ms 只针对 `EN`。该手册和[板商 PXA 文档](https://github.com/SmartArduino/pxa-workspace/blob/8b199a4104bdf13474fb96caea39f28bb191d7c0/firmware/boards/espp4-a/README.md#L266)均使用 `AIC8800D40LS-N` 这一名称；`D40LN` 是 SDIO 标识 `c8a1:9085` 在驱动中的名称，不据此推断具体封装或复位时序。[SiFli 的版本选择说明](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/README.md#L57-L68)也区分 CIS 和芯片子版本，本板子版本字 `0x88190002` 的低字节为 2，对应 U02C。[DevKit v1.1 原理图](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/hardware/ESP32-P4_DevKit_v1.1.pdf)只将 IO54 引到 JP2 第 6 脚，未展示模组内电路。需板商确认本版有效电平、电压域、最短关断时间、上电到 CMD5 的延时及 SDIO 引脚在断电期间的要求。不能把 P4 复位、F1 重启或 FullMAC 管理复位当成 AIC 电源循环。
- 不写 eFuse。无线 MAC 全零时，`p4_wifi::sdio` 读取 P4 出厂 MAC 并设置本地管理位，协议层在 `MM_ADD_IF` 时将其传给模组。禁止写入 `BLOCK_KEY5`。
- [厂商无线组件](https://github.com/SmartArduino/ESPP4-A/tree/main/components/p4_wireless)依赖 ESP-IDF、FreeRTOS 和 lwIP；本项目独立实现部分 D80N 协议，不链接厂商预编译库，不从厂商主机库提取固件；已用虚拟控制器验证 [BLE 中心设备](#ble-中心设备)（含 `bluetooth::interactive` 主机联测）；实板通过 ROM 预检和运行中共存配置读取，尚无蓝牙射频或实板双无线验证；当前板普通 Wi-Fi 固件未启用 HCI。另有独立的 [HCI 热探测](#蓝牙-hci-热探测)和[冷启动预检](#bt_preflight新枚举冷启动预检)。板级引脚和原理图见 [SmartArduino/ESPP4-A](https://github.com/SmartArduino/ESPP4-A)。
- 参考 OpenSiFli 的 [`sdio_port.c`](https://github.com/OpenSiFli/SiFli-SDK/blob/HEAD/customer/peripherals/wifi/aic8800d40-n/platform/hal/sdio_port.c)、[`sdio_def.h`](https://github.com/OpenSiFli/SiFli-SDK/blob/HEAD/customer/peripherals/wifi/aic8800d40-n/lib/include/drv_api/inc/sdio_def.h)、[D80N 配置](https://github.com/OpenSiFli/SiFli-SDK/blob/d9438560da6ddd3d750e907bf7a6a7cd19cbff2f/customer/peripherals/wifi/aic8800d40-n/platform/fmac/aic_chip_desc_port.c#L108-L122)和[数据流控逻辑](https://github.com/radxa-pkg/aic8800/blob/d0b8883ce132d1d80b81ba1677a62ddf1f1d2cd9/src/SDIO/driver_fw/driver/aic8800/aic8800_fdrv/aicwf_sdio.c#L355-L381)：D40LN 使用 D80N 的 SDIO 初始化路径。

## 固件来源与获取

D80N U02C 固件（`g06c0dce`）来自 [linux-firmware 提交 `9aaaf33a`](https://gitlab.com/kernel-firmware/linux-firmware/-/commit/9aaaf33adb15bf379f002eaf748fefc5cb67ef61)，文件清单见 [WHENCE](https://gitlab.com/kernel-firmware/linux-firmware/-/blob/9aaaf33adb15bf379f002eaf748fefc5cb67ef61/WHENCE)。四段文件名为 `fmacfw_<component>_8800d80n_u02c.bin`，依次为 `cinit`、`patch`、`patch_tbl`、`calib`。`aic8800_boot` 与默认 `beat` 用 `wireless::include_u02c!()` 在编译时嵌入原始文件，并在进入执行器前校验各段长度、整套 SHA-256 和补丁表。

Copyright (C) 2020 AIC semiconductor. [许可](https://gitlab.com/kernel-firmware/linux-firmware/-/blob/9aaaf33adb15bf379f002eaf748fefc5cb67ef61/LICENSES/LICENSE.aic)禁止修改固件。**再分发固件或含固件的应用镜像（默认 `beat` 与 `aic8800_boot`）时，必须附带完整的 `LICENSE.aic`，不能只提供符号链接。**

[D-Robotics x5-kernel SDIO BSP](https://github.com/D-Robotics/x5-kernel/tree/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp) 的 `aicsdio.c` 将 D40LN 映射到 D80N；版本选择和易失加载协议参考 `aic8800d80n_compat.c` 与 `aic_bsp_driver.c`。常规 Wi-Fi 加载不请求蓝牙、RF 测试、GPIO 唤醒或非易失配置；实验性蓝牙探测见[蓝牙 HCI 热探测](#蓝牙-hci-热探测)和[冷启动预检](#bt_preflight新枚举冷启动预检)。

### Nix 与离线使用

[`flake.nix`](../flake.nix) 固定上游版本和每个文件的 SHA-256，并向开发环境提供 Rust 和 `just`；工程不再依赖 Nu 脚本或 Nushell。首次进入 `nix develop` 需联网获取四段固件与许可，缓存仍在时可用 `nix develop --offline`。重新进入已有开发环境以加载 `AIC8800_FIRMWARE_DIR`。单独获取资源可运行 `nix build .#aic8800-firmware`，`result` 指向 Nix store，发布时用 `cp -L result/LICENSE.aic <发布目录>/` 复制许可。

### 非 Nix 构建

非 Nix 环境下，将 `AIC8800_FIRMWARE_DIR` 设为绝对目录，目录内须包含上游原始文件名（四段 `fmacfw_<component>_8800d80n_u02c.bin` 和 `LICENSE.aic`）。默认 `beat`、`aic8800_boot` 示例和 `wireless` 的 `boot` 集成测试要求该目录，其他程序不强制。Cargo 构建脚本不会下载固件。

## 枚举与身份确认

下面的 `just p4 run` 命令会构建、烧录并监视，可追加 `--capture-ms`、`--expect` 和 `--release`（`--expect` 须显式配合 `--capture-ms`）。只编译用 `just p4 build espp4-a sdio` 或 `just p4 build espp4-a aic`；仅监听用 `just p4 monitor espp4-a sdio`（默认 15000 ms）。示例源码保留原名，Cargo target 和 ELF 统一加 `espp4-a-` 前缀（如 `espp4-a-sdio_probe`）。

```sh
just p4 run espp4-a sdio
just p4 run espp4-a aic
```

`just p4 monitor`、`just p4 wifi`、`just p4 net` 和 `just p4 sdio` 的 `reset`/`timing` 都使用与板上应用匹配的 ELF；默认仍会通过 `cargo build --message-format=json-render-diagnostics` 准备该 ELF，已有匹配镜像时可用 `--elf PATH` 跳过构建并省去应用选择器，仍须指定板型。串口自动选择，必要时用 `--port /dev/ttyUSB0` 或设置 `ESPFLASH_PORT=/dev/ttyUSB0`；`--release` 选择发布构建。默认 `beat` 在启动期同步创建 `p4_wifi::sdio::WirelessHost` 并校验内嵌 Wi-Fi U02C，同时预留单一 142336 字节 radio workspace；`radio::task` 在 UI 首帧后 5 秒内按先打开的 Wi-Fi/蓝牙应用或 `just p4 ble ... --app ui`/串口显式请求选择启动路径，有可解封记忆且未被先选时 5 秒后默认自动扫描并重连 Wi-Fi 一次，否则一直等首次点击。无论热接管还是授权 bundle 冷启动，只有通过 HCI 检查才能用 `mux::run` 并发运行 Wi-Fi 与 BLE，物理传输逐一串行。已知普通 Wi-Fi 配置或空闲链路可走单 Wi-Fi；未知配置、探测或传输失败则停止。诊断与独立 `ble` 示例仍独占 SDHOST。当前板普通 Wi-Fi 固件未启用 HCI（实测共存字 `0x02000001` 而非 `0x02000101`），不会进入双端口路径，不构成实板双无线验证；`aic8800_probe` 在启动执行器前创建 `WirelessHost`，`aic8800_boot` 在任务中创建，`sdio_probe` 同步调用 `blocking_probe`。

SDIO 诊断与无线传输位于 `p4_wifi::sdio`，通过 `board_core::p4::SdioSlot1` 接收 `devices.network` 提供的资源，不依赖 `board` 或执行器。默认 `beat` 的 `radio` 任务在经 HCI 确认的兼容组合固件上通过 `mux` 为 Wi-Fi（`p4_wifi::Wifi` 与 `p4_wifi::aic8800::SessionAdapter`）和 BLE（`bluetooth`）提供两个虚拟端口，共用单一 `WirelessHost`/SDHOST，物理传输逐一串行；普通 Wi-Fi 固件未启用 HCI，只走 Wi-Fi 单路径。`esp-hal/unstable` 用于访问 SDMMC 等外设接口。

### `sdio_probe`：只读枚举

[`crates/connectivity/p4-wifi/src/sdio.rs`](../crates/connectivity/p4-wifi/src/sdio.rs)（`p4_wifi::sdio`，含 [`sdio/radio.rs`](../crates/connectivity/p4-wifi/src/sdio/radio.rs)）使用 BSP 传入的四根数据线（[ESPP4-A 接线](https://github.com/SmartArduino/ESPP4-A/tree/main/components/p4_wireless)），在 400 kHz、1 位模式发初始化时钟。`wireless::sdio::blocking_probe` 用 CMD0、CMD5、CMD3、CMD7 完成空闲、3.3 V 协商、取相对地址和选卡，再用 CMD52 只读 Function 0；不切高速或四位，不加载固件。探测一次后仍监听 BOOT。

接口命名：`p4_wifi::sdio::blocking_probe` 提供只读枚举；`wireless::sdio` 的旧同步 `probe` 改为 `blocking_probe`，原 `probe_async` 改为 `probe(&mut impl CommandBus, delay_async)`。`read_card_id` 为异步入口，旧同步入口为 `blocking_read_card_id`。`CommandBus::command` 只发送带超时的命令，R1/R5 等响应检查由协议层完成；`link::Bus` 提供链路协商所需的能力扩展，AIC 控制路径直接接收 `&mut` 总线。

查看 `SDIO:` 行：`OCR`、`RCA`、`functions` 反映枚举，`manufacturer`/`product` 是设备上报的十六进制 ID（不一定唯一确定型号），`no MANFID` 表示公共 CIS 无该元组。典型读数 `OCR=0x90ffff00`、`RCA=0x7217`（不固定）、`functions=1`，公共 CIS ID `0xc8a1:0x9085`。`Cmd5` 超时先彻底断电重试；超时不能证明没有无线芯片。

### `aic8800_probe`：异步配置 Function 1、状态采样与身份查询

`aic8800_probe` 和 `aic8800_boot` 直接使用 [`p4_system::runtime::run`](../crates/platform/p4-system/src/runtime.rs)，将 `soc.runtime` 交给运行时，并用 `timers.into_one_shots()` 保留两个独占通道做延时和总线超时控制；默认 `beat` 共享运行时 timer0 的 `Delay`。v3 的 HAL 定时器、`run`/`run_with_idle_hook`/`run_with_hook`、`start_time`、`Timers`、`OneShot` 与 [`runtime/alarm.rs`](../crates/platform/p4-system/src/runtime/alarm.rs) 由 `p4_system::runtime` 提供；底层是两代共享的无 HAL [`p4-runtime`](../crates/platform/p4-runtime/src/lib.rs) 执行器（统一 `__pender`、前台轮询与 WFI 计时，注入睡前准备和等待函数；v1.3 SYSTIMER 仍在 Mini 包），`p4_system::time` 等外部接口不变。SDIO/AIC8800 驱动按 `embedded_hal_async::delay::DelayNs` 接收延时和超时。先读标准 CCCR 和公共 CIS FUNCE，以 1 位 400 kHz 开始，再按卡能力尝试 4 位 400 kHz 及 10/20 MHz。`aic8800_probe`、`just p4 sdio espp4-a timing --mhz 40` 和 `just p4 net ... --sdio 40` 自检继续测试 40 MHz；`aic8800_boot` 正常启动上限为 20 MHz，显式 F1 恢复固定 1 位 400 kHz。后两者在热启动时若卡保留了高速选择，先清除并回读确认。每档做 3 轮只读校验：F0 CMD53 字节模式按 `max_block` 分段读取 FUNCE 前 4 个数据字节，与 CMD52 结果逐字节比对。元组缺失、过短、子类型错误或 `max_block=0` 时停止；低速卡或无效速率不提频；40 MHz 需支持高速且 EHS 回读成功，首次失败即停止。保留 `F1 ready, block_size=512` 日志。

P4 复位不保证无线芯片复位。仅在首次 `CMD5(0)` 超时时，驱动用 CMD52 只读核对 D40LN 身份、F1 使能及就绪位和 512 字节块长，全部匹配才恢复已有会话，不假定 OCR 或 RCA。`resumed D40LN via CMD52` 表示成功。`sdio_probe` 流程不变。

F0 FUNCE 的 `max_block` 和速率由 F0 CIS 定义，与 F1 的 512 字节块长无关；`SMB=true` 仅表示支持块模式，F1 的 512 字节块传输由 `aic8800_probe` 的显式身份查询验证。

链路后 `Aic8800::read_status()` 用 3 次 CMD52 只读采样 F1 V3 寄存器：中断挂起 `0x01`、Q1 流控 `0x03`、综合中断状态 `0x04`。`data_credits` 用完整 Q1 计数扣除 2 个保留缓冲区（最低 0），不是 SDIO 块数，也不适用于控制消息；按 D80N 配置和数据流控逻辑得出。读数不代表无线固件已启动。状态采样阶段不写私有寄存器、不清中断、不访问 FIFO、不加载固件、不联网。`--expect 'AIC: V3 status'` 仍在状态行自动成功退出，不会触发后续身份查询：

```sh
just p4 run espp4-a aic --capture-ms 3000 --expect 'AIC: V3 status'
```

**可选 ROM 查询**：仅当链路支持多块传输且 F1 空闲（`Q1=0`、`misc=0`、`pending & 0x11 == 0x10`）时，示例才提示按 BOOT。若已按住，先松开再按一次。`Aic8800::identify()` 重新检查状态后配置易失的 V3 传输模式，通过 FIFO 查询两个标识字。该调用消耗当前会话，不加载固件。选择固件须核对两个标识字，不能只看 CIS。为按键留出时间：

```sh
just p4 run espp4-a aic --capture-ms 15000 --expect 'AIC: identity chip_word='
```

### 蓝牙 HCI 热探测

[`hci_probe`](../firmware/espp4-a/examples/hci_probe.rs)（别名 `hci`）只探测**已经运行**的蓝牙控制器，不负责冷启动。只有确认模块运行兼容的 Wi-Fi + 蓝牙 SDIO 固件、原主机已停止且控制器空闲时，才可按 BOOT 发起探测。示例独占 SDHOST（不进入 `mux`），不能与 `beat` 的 `radio` 任务并发。当前普通 Wi-Fi 加载只加载 Wi-Fi 固件，未启用 HCI，请仅做本地镜像检查：

```sh
just p4 check espp4-a hci
```

- 先以 `MM_VERSION` 确认 FullMAC 已运行，再经 SDIO BT 邮箱读取本地版本（`0x1001`）与特性（`0x1003`）。只有控制器声明支持 LE 才读取支持的命令位图（`0x1002`），检查传统扫描的参数设置与启停命令是否齐全，以及是否支持传统建连命令。位图只表示命令可用，不证明射频或连接正常。
- 根据命令位图选择性读取 LE 特性（`0x2003`）与 LE 缓冲区大小 v1（`0x2002`）。专用 ACL 缓冲区按每包字节数和包数报告；两者均为零表示共享，若支持 `0x1005` 再读取共享 ACL 容量。`None` 表示对应信息未查询，不等于零。命令位与响应长度可对照 Bluetooth Core Vol 4 Part E §6.27、§7.4、§7.8 和 [BlueZ 命令表](https://github.com/bluez/bluez/blob/master/monitor/packet.c)。
- 每次只发一条命令，下一条发送前检查控制器命令额度。不发 HCI Reset、`MM_RESET`、扫描或建连命令，不上传固件。日志 `CFM` 是厂商 `SEND_CFM` 原始字节，不是 HCI 状态；第二行依次对应命令位图、LE 特性、LE 缓冲区、共享缓冲区。
- [`hci.rs`](../crates/connectivity/wireless/src/aic8800/hci.rs) 按 `0x0c10` 请求、`0x0c11` 确认、`0x0c12` 接收指示处理消息。长度字段为小端 `u32`，后接最多 1024 字节的 H4 帧（含类型字节）。须同时收到 `SEND_CFM` 确认和匹配操作码的 HCI Command Complete，超时不重发。
- 板商 [p4_wireless README](https://github.com/SmartArduino/ESPP4-A/blob/a334d413d67fd724c596d2cd00c99387ee6e9d4a/components/p4_wireless/README.md) 与 [`nimble_shim.c`](https://github.com/SmartArduino/ESPP4-A/blob/a334d413d67fd724c596d2cd00c99387ee6e9d4a/components/p4_wireless/src/nimble_shim.c) 说明其 BLE 依赖预编译库和 NimBLE H4 适配，且须先 `esp_wifi_init()`；库内部封装不公开。
- 邮箱 ABI 参考 D-Robotics/x5-kernel 提交 [`b2edb450`](https://github.com/D-Robotics/x5-kernel/tree/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800) 下 `aic8800_fdrv/lmac_msg.h` [L2005-2011](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/lmac_msg.h#L2005-L2011)、[L2373-2384](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/lmac_msg.h#L2373-L2384)、[L3296-3300](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/lmac_msg.h#L3296-L3300)，`btsdio.c` [L85-96](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/btsdio.c#L85-L96)，`rwnx_msg_tx.c` [L2213-2240](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/rwnx_msg_tx.c#L2213-L2240)。
- U02C 蓝牙文件名（`fw_adid_8800d80n_u02c.bin`、`fw_patch_8800d80n_u02c.bin`、`fw_patch_table_8800d80n_u02c.bin`，可能还有扩展段）及 CINIT → BT → Wi-Fi 顺序见 `aic8800_bsp/aic_bsp_main.c` [L246-254](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic_bsp_main.c#L246-L254) 与 `aic_bsp_driver.c` [L2227-2246](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic_bsp_driver.c#L2227-L2246)。
- 参考 ABI 尚未在本板实测。[linux-firmware 清单](https://gitlab.com/kernel-firmware/linux-firmware/-/blob/main/WHENCE) 中的 D80 U02 蓝牙补丁不是 D80N U02C 补丁。不混用其他型号，也不从[板商预编译库](https://github.com/SmartArduino/ESPP4-A/blob/a334d413d67fd724c596d2cd00c99387ee6e9d4a/components/p4_wireless/LICENSE)提取固件。

### 只读检查运行中的共存配置

如果 `Read Local Version Information` 只收到 `SEND_CFM`，可以先检查**已经运行**的 FullMAC。须安装含该命令的匹配版本，原主机已停止并让出总线。以下命令会复位 P4 并中断之前的连接，但不烧录、不上传补丁、不发 HCI、不扫描。UI 在本次启动中独占无线模块用于诊断（不进入 `mux`），重启退出。

```sh
just p4 ble espp4-a --app ui --release --inspect  # 已安装 release UI
# 或 just p4 ble espp4-a --inspect                # 已安装 debug 版 ble 示例
```

`--inspect` 与 `--peer`、`--cold-combo` 和 `--sdio-coant-base` 互斥。只读指不修改芯片内存和共存设置；仍有 SDIO 建链、唤醒与排空旧接收队列。Q1 为零、没有合格的 `MM_VERSION` 回复、身份不符、地址回显或尾包异常都会停止，不尝试冷启动或重发。

[`combo::inspect`](../crates/connectivity/wireless/src/aic8800/boot/combo.rs) 核对 U02C 两个身份字后，按 [D80N BSP](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic8800d80n_compat.c#L268-L315) 读取 `0x00010170` 配置槽。只有运行时读数等于本板预检曾见的 `0x00110178`，才读取固定地址 `0x001101c4`（偏移 `0x4c`）；其他值只记录，不解引用。这个只读白名单不用于冷启动写入，也不能把诊断值直接用作 `--sdio-coant-base`。

- `SDIO reference match=true`：共存字与 [Linux `CONFIG_SDIO_BT` 参考值](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic8800d80n_compat.c#L34-L41) `0x02000101` 一致，不能证明 BT 补丁运行或 HCI 正常。
- `false`：当前配置与该参考不一致；`unknown layout`：没有读取共存字。两者都不能靠改写一个字段来补齐蓝牙固件。
- `BLE: inspection complete` 仅表示上述检查已结束，不表示已找到蓝牙设备。

### BLE 中心设备

默认应用 `beat` 的 `蓝牙 BLE` 应用与独立 [`ble`](../firmware/espp4-a/examples/ble.rs) 示例共用 [`bluetooth`](../crates/connectivity/bluetooth/src/lib.rs) 和 `ble_boot`。默认 UI 的 `radio::task` 仅在经 HCI 确认的兼容组合固件（含显式授权 bundle 冷启动）上通过 `mux` 以两个虚拟端口并发运行 Wi-Fi 与 BLE，共用单一 SDHOST 且物理传输逐一串行；未确认时只走 Wi-Fi 单路径并提示未启用 BLE。独立 `ble` 示例与 `--inspect`、`hci_probe` 等诊断仍独占 SDHOST，不进入 `mux`。默认 UI 不下载或内嵌蓝牙补丁，**无真实板载射频或双无线成功记录**；以下均须显式选择并在授权下使用，冷启动见[组合冷启动](#d80n-u02c-蓝牙组合冷启动)。

`ble` 是独立 BLE Central 诊断示例，不是 `beat` 中的 Wi-Fi/BLE 应用，独占 SDHOST，不进入 `mux`。默认热接管要求可信的原主机已启动兼容 SDIO HCI 的组合固件，并完全让出控制器和 SDHOST；**当前板普通 Wi-Fi 加载器没有启用 HCI，不满足此前提。** 没有 UART 指令时，示例等待 5 秒就退出，不接触无线模块。`just p4 ble` 默认选已安装的 `ble` 示例，先验证芯片、分区表、应用镜像与本机绑定，再复位 P4，收到匹配的 defmt 就绪标记后才发一次带校验的请求；不会烧录、修改设置或要求按 BOOT。`--app ui` 显式选默认 UI（`bin:espp4-a-beat`；`--release` 须与已安装 UI 一致），默认 UI 的 `radio::task` 在经 HCI 确认的兼容组合固件上通过 `mux` 与 Wi-Fi 双虚拟端口共用单一 SDHOST（物理传输串行），热态同样只尝试接管已运行且空闲的兼容 SDIO combo；当前普通 Wi-Fi 固件未启用 HCI，不支持该路径。若默认 UI 提示“当前固件未启用 BLE”，可返回应用列表点 Wi-Fi，不需要重启。

```sh
just p4 check espp4-a ble                         # 只检查本地镜像
# 以下命令要求已安装匹配的 ble 示例，且 AIC 上已有兼容组合固件
just p4 ble espp4-a                               # 只被动扫描 5 秒
just p4 ble espp4-a --peer random:C2:12:34:56:AB:CD  # 用自己的设备地址替换示例
# 默认 UI 热态显式选择 BLE（无 --peer；--release 须与已安装 UI 匹配）
just p4 ble espp4-a --app ui --release
```

- 独立 `ble` 示例的 `--peer` 地址须用 `public:` 或 `random:` 加六对十六进制数，顺序与扫描日志一致。仅匹配地址类型与全部字节的可连接广播会触发一次连接；可解析私有地址会轮换，不是长期设备身份。仅连接自己或获准测试的外设。
- 热接管 `route_ble` 先检查 F1 状态。空闲 ROM 条件成立时不发 HCI；运行态须完成 `MM_VERSION` 与上述只读检查，只有精确匹配 `0x02000101` 才沿用当前会话查询 HCI 能力，不重复排空，查询成功返回 `Route::Bluetooth` 并交给 `mux`（默认 UI 与 Wi-Fi 双虚拟端口并发，独立示例独占）。实测的 `0x02000001` 和空闲链路都不发 HCI，默认 UI 回退单 Wi-Fi 路径并提示未启用 BLE（独立示例停止）；若默认 UI 先选 BLE，则保留同一传输等待手动 Wi-Fi 请求（不自动重连）。届时运行态只走 `Radio::attach`，空闲态须重新核对空闲和芯片身份才可加载 Wi-Fi。未知布局、其他共存值、传输错误、进入 HCI 或组合冷启动后均不回退。当前普通 Wi-Fi 固件未启用 HCI，不会进入 `mux`；`--inspect` 仍是独占诊断，不进入上述分流。
- 与只读的 `hci` 示例不同，BLE 主机初始化会发送 **HCI Reset**、设置随机静态本机地址和事件掩码。未启用配对、绑定或密钥存储。不支持经典蓝牙或扩展扫描；在经 HCI 确认的兼容组合固件上可由 `mux` 与 Wi-Fi 虚拟端口共用单一 SDIO（物理传输串行），当前普通 Wi-Fi 固件未启用 HCI，不能据此宣称实板双无线。
- [`bluetooth`](../crates/connectivity/bluetooth/src/lib.rs) 使用 `trouble-host` 0.8、`bt-hci` 0.10 和共享 Embassy 定时器。每个 BLE 端口由单个任务串行处理 AIC 确认，两个有界队列分别传递 H4 命令/ACL 和事件/ACL；经 `mux` 时与其他端口的物理传输仍逐一串行。队列溢出、异常帧或确认超时会终止会话。只支持单链路；当前 GATT 连接需要专用 LE ACL 缓冲区，不能把共享池报告的零额度直接交给协议栈。
- `bluetooth::interactive::run` 提供 UI 使用的长期会话：按外部命令扫描、按完成扫描时的索引连接或断开，扫描结果在命令间不可变；最多 24 条，按地址+类型去重和更新，优先可连接、再按 RSSI（不可用 RSSI 排后），名称取自已收到的广播。无配对、绑定、持久化记忆或经典蓝牙。
- `bluetooth::with_gatt` 管理单连接的扫描、建连、ATT MTU、事件和断开流程。异步回调借用 `Client`，可在同一条连接上发现服务、读写特征、订阅和退订通知，无需自己启动 runner。回调时限包含 MTU 交换；超时会请求断连并等待事件，外设先断开时会中止等待中的回调。请用接口传入的时限，不要在外层直接取消正在操作 SDIO 的 future。`bluetooth::with_controller` 适合需要自行配置整个 Trouble 栈的场合；回调返回时仅等待已提交传输的确认，不会继续发送队列中未提交的请求，队列非空会报错。
- 扫描停止后，指定设备的流程为建连 → 交换 ATT MTU → 发现 GAP `0x1800` → 读取设备名 `0x2a00` → 断开。名称按字节记录，避免原样输出不可信终端控制字符。只有读到名称并收到断开事件才报告完整成功。外设不开放该特征时，已建立链路不等于 GATT 读取通过。

独立联测使用 [Bumble](https://github.com/google/bumble) 两个虚拟控制器和一个真实运行的 Python GATT 外设，不使用系统蓝牙适配器。测试仅模拟 AIC 外层协议，HCI 命令与 ACL 数据由两端协议栈产生。`just check` 默认跳过这三个 `ignored` 测试；在装有 `uv` 的主机上单独执行（初次运行下载 Python 依赖）：

```sh
nix develop -c uv run --no-project --with bumble==0.0.236 cargo test -p bluetooth --target host-tuple --locked --test virtual_link -- --ignored --test-threads=1 --nocapture
```

主机联测（3 个 `ignored`，均已通过）覆盖地址类型不符拒连、匹配设备短连接、读取名称、电量通知和退订、应用超时后断连，以及等待通知时外设主动断开；另两项覆盖 `bluetooth::interactive` 的重扫、保持连接、主动断开、对端断开与停止，以及 `mux` 同时运行模拟 FullMAC 管理操作与虚拟 BLE 连接。

#### P4 实板主机栈 + 虚拟控制器

[`ble_virtual`](../firmware/espp4-a/examples/ble_virtual.rs) 使用 `bluetooth::with_gatt_h4`，与真实邮箱入口共用中心设备流程。Rust 主机栈与定时器运行在 P4，两个控制器和 GATT 外设在电脑的 [Bumble 内存链路](../crates/connectivity/bluetooth/tests/peer.py) 中运行。无需按键、系统蓝牙适配器或 AIC 固件。首条命令会更新应用，先按 README 核对板卡与备份；第二条只复位，不烧录。若使用 `--release`，两条命令都要加。

```sh
just p4 flash espp4-a ble-virtual
uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a
```

`p4` 先核对芯片、分区和应用镜像，仅接受完整 defmt 记录里的专用就绪标记。UART0 双向 H4 包分别校验方向、序号、长度和校验和；这只用于可信调试串口，不是身份认证。P4 v3.2 实测读回 `P4 virtual sensor`、发现电池服务 `0x180f`、读取 `0x2a19` 为 73%、订阅并核对 72% 和 71% 两次通知、退订，再收到断开事件。电量均为合成数据。

**验证边界**：此示例不使用 SDHOST 或射频；主机 Bumble 测试和 BLE 库联测均不证明真实控制器或射频可用。此前独立 `just p4 ble` 收到热接管请求后在 `Busy(Status { pending: 16, q1: 0, misc: 0 })` 停止，符合空闲 ROM 状态，既未加载补丁也未发起扫描。默认 UI 在 P4 v3.2 上用 `just p4 ble espp4-a --app ui --release` 验证过启动选路：首条 `Read Local Version Information`（`0x1001`）收到 AIC `SEND_CFM` 原始值 `1`，但未等到 HCI `Command Complete`。这不表示蓝牙控制器已就绪，流程在扫描前停止。随后同板两次 `--app ui --release --inspect` 均读到运行中 `0x00010170 = 0x00110178`、`0x001101c4 = 0x02000001`，与 BSP 参考字相差 `0x100`。这不是组合固件版本或启动配置的证明，不据此热改寄存器或推断只改一个位就能启用 BLE。实板临时注入先后两个扫描请求，预检识别出 `0x02000001` 后未发 HCI，同一次开机完成 Wi-Fi 被动扫描（7 个网络）。板载 AIC 尚未完成蓝牙连接或射频验证；当前板普通 Wi-Fi 固件未启用 HCI，`0x02000001` 不会进入默认 UI 的 `mux` 双端口路径。

#### Wi-Fi 共存调度与蓝牙启动

`CONFIG_COEX` 与 `CONFIG_SDIO_BT` 是[两个独立开关](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/Makefile#L76-L81)。按 [Linux 首个 VIF 的启动顺序](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/rwnx_main.c#L1079-L1101)，默认 UI 仅在已确认 HCI 的共享路径使用 `Radio::attach_with_coexistence`。`MM_START_CFM` 后、`MM_ADD_IF_REQ` 前发送 [`MM_SET_COEX_REQ`](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_fdrv/rwnx_msg_tx.c#L972-L997)（`0x65`，16 字节，仅 `bt_on`、`enable_nullcts` 为 1），必须收到空的 `0x66` 确认才继续。管理重启后重新配置，同一接口重扫不重复发送。普通 Wi-Fi、只读检查与虚拟 BLE 示例不发送此命令。

P4 v3.2 上用临时诊断固件单独测试了普通 U02C 的响应。两轮均收到空确认，被动扫描分别收到 44、40 条报告（未去重）。首轮回读 `0x001101c4` 仍为 `0x02000001`；第二轮复核该值后只查询一次 HCI `0x1001`，收到邮箱确认 `1`，未等到 `Command Complete`。这只验证了 Wi-Fi 管理命令和后续扫描，不表示蓝牙已启动或两种射频可以同时工作。

#### 实板 Wi-Fi 与虚拟 BLE 并发

[`combo_virtual`](../firmware/espp4-a/examples/combo_virtual.rs) 在 P4 上运行与 UI 相同的 `mux::run`、Wi-Fi 和 BLE 协议栈，并为 BLE 客户端预留 32 KiB PSRAM。**只有 Wi-Fi 使用板载射频**。诊断适配器把 Wi-Fi 管理帧交给真实 SDIO，将 H4 经 UART0 转给电脑上的 Bumble，并在 P4 本地模拟蓝牙邮箱确认和接收指示。不使用电脑的蓝牙适配器，不向 AIC 发送 HCI。

先让默认 UI 完成一次 Wi-Fi 扫描，保持模组供电，确认备份后再切换应用。这会中断原连接。示例仅接管已运行且身份、布局和共存字 `0x02000001` 均匹配的普通 Wi-Fi 固件；空闲 ROM、组合固件、未知设置或读取失败均停止，不加载补丁。第二条命令复位并检查匹配的应用，不烧录。

```sh
just p4 flash espp4-a combo-virtual --release
uv run --no-project --with bumble==0.0.236 just p4 ble-virtual espp4-a --app combo-virtual --release
just p4 flash espp4-a --release  # 恢复默认 UI
```

P4 v3.2 四轮分别收到 17、19、12、7 条被动扫描报告（未去重）。从 SDIO 扫描请求发送完成到扫描返回，每轮虚拟 H4 均发 16 包、收 25 包；完整会话发 23 包、收 31 包。只有扫描成功且有报告、扫描期间 H4 双向计数非零、读到 `P4 virtual sensor` 并正常断开才通过。此项不验证 Wi-Fi 关联、同一物理 FIFO 的混合流量或两种射频共存。

### `bt_rom`：不断电复测

[`bt_rom`](../firmware/espp4-a/examples/bt_rom.rs)（别名 `bt-rom`）用于 AIC 已枚举、仍处于空闲 ROM 的开发阶段。只复位 P4，不用按 BOOT。先用 CMD52 检查已选卡身份、F1 使能和就绪、512 字节块长、R5 状态和空闲条件；条件不符就停止，不清队列、不中止传输、不重启 F1、不尝试冷启动。通过后在 1 位 400 kHz 下校验链路，与冷预检共用同一套五次 ROM 读取。**这不验证断电上电、首次枚举或蓝牙连接。**

```sh
just p4 check espp4-a bt-rom                                       # 仅本地
just p4 run espp4-a bt-rom --capture-ms 5000 --expect 'BT ROM: PASS'   # 更新应用并验证
just p4 probe espp4-a bt-rom --capture-ms 5000 --expect 'BT ROM: PASS' # 已烧录相同镜像时，只复位 P4 并验证
```

实板 P4 v3.2：首次检测到未读单块 `pending=0x11, Q1=0, misc=1` 时按预期拒绝。单独核对上次的芯片身份回复后，F1 恢复空闲。保持 AIC 供电，`just p4 run` 和随后不烧录的 `just p4 probe` 均得到 `BT ROM: PASS U02C [0x00010170]=0x00110178 (raw only)`。这是该时刻的原始值，不作为指针或通用常量使用。

### `bt_preflight`：新枚举冷启动预检

[`bt_preflight`](../firmware/espp4-a/examples/bt_preflight.rs)（别名 `bt-preflight`，Cargo target/ELF `espp4-a-bt_preflight`）是异步 `p4_system::runtime` 示例，只做冷启动 ROM 预检；与[温机 HCI 探测](#蓝牙-hci-热探测)严格分开，不做热恢复、不接管热会话、不发 HCI。启动后自动执行一次，无需按 BOOT，每 3 秒重打缓存的成功或失败结果，不重发 SDIO 请求。可在断电重连后使用 `just p4 monitor espp4-a bt-preflight` 监听，不要用会复位 P4 的 `just p4 probe` 代替断电验证。本地镜像检查：

```sh
just p4 check espp4-a bt-preflight
```

P4 v3.2 实测已通过新枚举预检，配置槽原始值 `0x00110178`。这不证明 AIC 发生过电源循环；只有两路 USB 均断电后重新上电才能验证真正的冷启动。示例独占 SDHOST，要求新枚举保持 `Initial`（1 位 400 kHz）且 F1 空闲（`Q1=0`、`misc=0`、`pending & 0x11 == 0x10`），仅做易失的 F0/F1 SDIO 传输设置和 FIFO 请求。随后依次核对精确身份 `0x67038819`/`0x88190002`、PATCH `0x00188000`（已有标记即停止）和 CHIP_FLAGS `0x40500184`（bit12/13 置位即停止），通过后只打印 `0x00010170` 的原始值；不解引用该值，不写无线芯片 RAM，不加载固件，不发 HCI，也不操作 GPIO54。查询范围参考 D-Robotics/x5-kernel 固定提交 [`b2edb450`](https://github.com/D-Robotics/x5-kernel/tree/b2edb450c6eaef1c7277885d49f74efb6088b634) 下 [`aic8800d80n_compat.c` L268](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic8800d80n_compat.c#L268)。

实板预检曾在等待读回复时采到 `pending=0x11, Q1=0, misc=1`。这是单块可读状态，不应套用发送前的空闲条件。仅在等待回复时允许 pending bit 0 置位，仍要求唤醒位、Q1 为零且 `misc` 恰为 `1`、`0x71` 或 `0x79`，不清中断。实际内容仍须通过消息 ID、长度、地址回显和零填充检查。预检不证明组合固件兼容性或授权。

### AIC 原生程序：已知入口与尚缺的资料

本板可以通过 SDIO 启动配套的 U02C 初始化程序。这不等于有公开的用户程序 ABI，也不能由补丁大小推断 ROM 中有可直接调用的 BLE 控制器。下表来自 [D80N BSP 的 CINIT 和 CALIB](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic8800d80n_compat.c#L380-L466) 与[普通模式的 FullMAC 启动](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic_bsp_driver.c#L1740-L1776)，描述的是[现有加载器](../crates/connectivity/wireless/src/aic8800/boot.rs)如何判断各阶段成功，不是空闲 RAM 布局。

| 阶段 | BSP 指定的启动方式 | 本项目继续执行的依据 |
| --- | --- | --- |
| CINIT | 配套镜像基址 `0x00133000`，`FNCALL`，入口为基址加 9 | `CHIP_FLAGS` 的 DONE 位（bit 13） |
| CALIB | 配套镜像基址 `0x00138000`，`FNCALL`，入口为基址加 9 | `CALIB_FLAGS` 的 DONE 位（bit 1） |
| 普通 FullMAC | `DUMMY`，`0x00120000` | Wi-Fi 管理初始化或组合启动中的 `MM_VERSION` 回复 |

[启动确认](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic_bsp_driver.h#L300-L309)只有 `bootstatus`，没有约定它是被调函数的返回值。[SiFli 收录的上游记录](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/docs/AICWF_CHANGELOG.md#L263-L267)给出了 USB 上先确认、再执行的实例，不能把其中的时延当成本板 SDIO 实测。即使收到确认，若只有 BEGIN 而没有 DONE，加载器也只等待，不再次调用或进入下一阶段。

**不能照搬其他 AIC8800 型号的 SDK。** [AIC8800M](https://github.com/vsfteam/AIC8800M_SDK_vsf/blob/cec536008ab6a99f205777a6a452439ced529ecb/plf/aic8800/src/driver/chip.h#L121-L129) 和 [AIC8800M40](https://github.com/yixiaoxin/1AP_connect_4STA/blob/d03575a5357ad4f3679b3f1c636a53f3d1a2de57/plf/aic8800m40/src/driver/chip.h#L127-L142) 的头文件都声明 Cortex-M4 和 FPU，但两者的 ROM 表已有差异：槽 2 在 [M](https://github.com/vsfteam/AIC8800M_SDK_vsf/blob/cec536008ab6a99f205777a6a452439ced529ecb/plf/aic8800/src/driver/flash/flash_api.c#L25-L31) 是查询 Flash 容量，在 [M40](https://github.com/yixiaoxin/1AP_connect_4STA/blob/d03575a5357ad4f3679b3f1c636a53f3d1a2de57/plf/aic8800m40/src/driver/rom/rom_api.h#L10-L24) 是配置系统 RAM。[VSF 链接模板](https://github.com/vsfteam/vsf/blob/a4225330b7a942a594d3d0cdd7ad6bc726d1a828/example/template/project/cmake/aic8800/linker.ld#L4-L43)按 Flash 和 `Reset_Handler` 布局，也不是 D40LS-N 的 SDIO 加载格式。

[自研协处理器框架](../README.md#运行协处理器验证-coprocessor)已用 P4 作为从端，经 UART0 验证数据包回环和 `--survey` 被动信道统计。后者由 P4 经 SDIO 接管已运行的普通 AIC Wi-Fi 固件，只回传信道 1–11 的报告数，不上传程序，也没有在 AIC 上执行自研代码。首个 AIC 自编程序也应只做计算并交回结果，不启用射频。实板尝试前需取得明确适用于 **D40LS-N / D80N U02C** 的开发资料：允许的用户代码加载方式、执行核和指令集、可执行 RAM 与保留区、入口和栈约定、返回 ROM 的方式及独立的结果回传机制。再开发 BLE 还需该版本的控制器接口、校准与共存规范。未确认前不借用上述入口、其他型号的 ROM 表或链接脚本。

### D80N U02C 蓝牙组合冷启动

这是根据公开 BSP 独立实现的 **P4 侧 Rust 驱动**，不链接板商 `.a`，不依赖 ESP-IDF、FreeRTOS 或 NimBLE。AIC 芯片上运行的补丁不是驱动源码，仍须由使用者合法提供。库、示例与 `p4` 均不内置或下载组合固件；默认 UI 虽包含蓝牙 BLE 应用，也不会自动下载或内嵌蓝牙补丁，只有显式 `--cold-combo` 才接收 bundle；普通 Wi-Fi 启动仍只加载 linux-firmware 的 Wi-Fi 四段，不启用 HCI。

仅在已确认模组真正断电后重新上电、具有这套固件的独立加载许可、确认板型适用下述 SDIO COANT 配置及补丁后 Wi-Fi settings 基址时，才对已安装且匹配的默认 UI 或独立 `ble` 示例使用以下形式。**当前没有可直接推荐的 ESPP4-A 基址，不要拿 ROM 预检值试写。** 对默认 UI（`bin:espp4-a-beat`）：

```text
just p4 ble espp4-a --app ui --release --cold-combo <八段配套文件的目录> --sdio-coant-base <已确认的十六进制基址>
```

独立 `ble` 示例（默认选中的应用）同样支持 `--cold-combo ... --sdio-coant-base ...`，并可另加 `--peer`；`--app ui` 冷启动只支持扫描请求（`Scan`），不支持 `--peer`，主机主动请求扫描后在屏幕选择设备或断开。

- 这两个选项必须一起使用。`--sdio-coant-base` 同时声明适用模式 5、邮箱端口 1、功率字 `0x6f2f` 的固定参考配置。基址是独立资料确认的期望值，不是直接写地址。`just p4 ble` 会复位 P4，不会给 AIC 断电、不烧录；热接管失败不会降级为冷启动。`--app ui` 时 `--release` 须与已安装 UI 匹配。
- 工具先对本地八段文件执行完整版本校验，再核对板卡、分区、应用镜像与本机绑定。只有两次匹配的 defmt 握手后，才经可信 UART0 发送 105700 字节（约 9.2 秒）。默认 UI 在启动期预留的单一 142336 字节 radio workspace 中接收 bundle（`max(BUNDLE_SIZE=105700, mux::WORKSPACE_BYTES=142336)`，HCI 确认后复用为 `mux` 两虚拟端口缓冲，不复制第二份）；独立 `ble` 示例独立预留 105700 字节静态 RAM。16 秒内必须完整接收，并在访问无线模块前再次核对固定长度、整套 SHA-256 和表结构。没有写入 Flash，校验和不能代替授权或对串口的信任。
- [`WirelessHost::boot_combo`](../crates/connectivity/p4-wifi/src/sdio/radio.rs) 只走新枚举，不恢复已选卡。`Images::boot` 先检查 ROM 身份、PATCH 和 CINIT，再按下述次序启动。只在补丁后读出的配置槽与独立期望值完全一致时写共存项，并重新读取核对。此时 BT 补丁可能已经启动；任何失败都不自动重试或回退。`MM_VERSION` 确认后直接检查 HCI 能力、命令额度和待处理尾包，返回 HCI Mailbox：默认 UI 将其交给 `mux` 与 Wi-Fi 双虚拟端口并发（独立 `ble` 示例独占使用），不清队列、不再次热接管。

#### 参考版本与配置

[SiFli SDK `af8bdb4a` 的固件目录](https://github.com/OpenSiFli/SiFli-SDK/tree/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/platform/fmac/fw)公开了四个独立的蓝牙数组。[`aic_fw_port.c`](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/platform/fmac/aic_fw_port.c#L137-L170) 将它们列在 `CONFIG_BT_SUPPORT` 的 D80N U02C 分支，与 `_rf_` 测试文件分开。[补丁表](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/platform/fmac/fw/fw_patch_table_8800d80n_u02c.h)的 `AICBT_VER_INFO` 标记为 `Aug 26 2026 16:57:11 - git d3b99d5`；按[公开 BSP 的表格式](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic_bsp_driver.c#L1411-L1499)解析，`AICBT_PINF_T` 声明 1 个扩展段，ID 为 0，因此本套需要 `ext0`。

以下是按声明顺序将 `uint32_t` 数组逐字视为小端字节得到的指纹，不是头文件文本的摘要，也不是加载许可清单。

| SDK 头文件 | 数据字节 | SHA-256 |
| --- | ---: | --- |
| `fw_adid_8800d80n_u02c.h` | 1620 | `79b6ed607b18099c36bcd9cc0615ff9ab91272caad390c68161553e84f88fe49` |
| `fw_patch_8800d80n_u02c.h` | 19488 | `af8e63b185632e4b68ad428e5eb4f5c26c6690c999f0bf45a74f6897b0703f82` |
| `fw_patch_table_8800d80n_u02c.h` | 920 | `1e03e4203b77e5cc92734d2f48d85142763a0ebe6477051d08cdc5f874c93b61` |
| `fw_patch_8800d80n_u02c_ext0.h` | 2960 | `2e2b97e14017092663b7e51b6cc585b1a620d147be927c639ea869fe621bd330` |

`just p4 combo-check DIR` 与 `--cold-combo DIR` 共用一个本地读取器。只接受与 SiFli `af8bdb4a` 完全一致的八段授权文件：上述四个蓝牙文件，加上 `fmacfw_{cinit,patch,patch_tbl,calib}_8800d80n_u02c` 四个 Wi-Fi 文件。放在同一目录，统一使用 `.h` 或统一使用 `.bin`；同一组件两种格式并存、混用或缺段都拒绝。`.bin` 按原始字节读取，不转换字节序。两种输入均校验逐段长度、整套 SHA-256 和两份表；只改扩展名或混入普通 Wi-Fi 版本无法通过。`combo-check` 不编译 C、不访问设备，不获取、改写或生成固件。

工具核对 `AICBT_MODE_T` 中六个用户配置字段的位置，并仅列出与 [SiFli D80N 启用蓝牙和 SDIO HCI 时的配置](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/platform/fmac/userconfig.c#L253-L288) 不同的项：[天线模式和端口](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/platform/fmac/userconfig.h#L154-L174) 分别为 `2 → 5`（COANT）、`2 → 1`（UART → 邮箱），发射功率配置字为 `0x6f2f6f2f → 0x6f2f`。这些是**参考差异，不是本板运行值**。公开 [Linux BSP 的表加载逻辑](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic_bsp_driver.c#L1643-L1689) 还会单独填入前三个字段；此外 Wi-Fi 侧也有[共存配置](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic8800d80n_compat.c#L37-L43)。不能把表内默认值或这三处差异直接当作完整启动参数。

#### 离线复演组合启动

`just p4 combo-check DIR` 通过指纹校验后，用[独立组合加载器](../crates/connectivity/wireless/src/aic8800/boot/combo.rs)与[内存模拟端](../crates/connectivity/wireless/src/aic8800/boot/combo/simulation.rs)交换真实协议帧。`rehearse` 只使用内存传输，调用与实板入口相同的 `Images::boot`。没有烧录、复位、射频操作，也不执行载荷。普通 `Radio::boot` 仍只加载原有 Wi-Fi 版本。

1. 按冷预检核对身份、补丁标记和 CINIT 状态。运行 CINIT 后按顺序传输 BT ADID、补丁和 `ext0`。按 [D80N BSP](https://github.com/D-Robotics/x5-kernel/blob/b2edb450c6eaef1c7277885d49f74efb6088b634/drivers/net/wireless/aic8800/aic8800_bsp/aic_bsp_driver.c#L1411-L1580) 处理扩展段；`PINF` 只写前四对，不把扩展段数与 ID 当作地址。
2. 顺序处理 TRAP、TB4、MODE、POWER_ON 和 TAF。MODE 的前三项模拟 Linux BSP 默认 `hwinfo=-1`、普通 D80N 路径，即 `1, 0xffffffff, 0`，其后六项采用上述 SiFli 参考配置，不改源数组。MODE 全部写完后，加载器只读回表中已核对地址的九个 RAM 配置字，不读回任意寄存器。写确认仅为回显，读回不符时在 POWER_ON 前停止，不继续上传 Wi-Fi 补丁，也不重试。POWER_ON 后虚拟等待 100 ms，再写 TAF，跳过版本文字。
3. 传输 Wi-Fi 补丁和 47 个跳转项、5 个控制项，跳过终止和填充。重新读取配置槽，仅当它匹配模拟端约定的虚拟地址时，模拟写入并读回相对偏移 `0x4c` 的共存项。不使用预检读数寻址，不启用 Linux 的 GPIO 唤醒。校准后启动 FullMAC，先确认 `MM_VERSION`，再走共用 HCI 探测；不执行热接管或管理复位。

这组文件的模拟结果为 **126 个数据块（104140 字节）、137 次单字写入、3 次启动、5 条 HCI 命令**。两份表按项处理，不计入数据块。模拟端检查分块顺序、地址、载荷和零填充，返回合成的 ROM、FullMAC 和 HCI 响应。主机测试另覆盖异步挂起、错误回显、异常尾包、上传拒绝、配置不匹配和无效版本。**这些结果不能证明真实控制器会回应、补丁后的地址布局正确或 BLE 可用。**

实板启用前需分别确认：

- **配套版本与总线**：SDK 同目录四段 U02C Wi-Fi 数组与各自 `.bin` 逐字节一致，但四个 SHA-256 均不同于 [`flake.nix`](../flake.nix) 锁定的 `g06c0dce`。[`SConscript`](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/customer/peripherals/wifi/aic8800d40-n/SConscript#L74-L75) 定义了 `AIC_HCI_OVER_SDIO`，也注明未构建 BT 代码。需确认 D40LN 上支持 SDIO HCI 的 Wi-Fi/BT 配套版本和启动配置，不能仅凭后缀混装。
- **授权范围**：[SDK 根许可](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/LICENSE)及加载源码标注 Apache-2.0，四个固件数组未单列许可。SiFli [许可证扫描配置](https://github.com/OpenSiFli/SiFli-SDK/blob/af8bdb4a1c31833103483a8d45b0703dda8e9b97/tools/scancode/license_config.yml) 对整个 `platform/fmac/fw` 目录设置 `ignore_license` 和 `ignore_copyright`，说明数组从 `.bin` 生成；跳过检查不是独立授权，也不是对使用权的明确否定。[linux-firmware !1380](https://gitlab.com/kernel-firmware/linux-firmware/-/merge_requests/1380) 明确列入 `LICENSE.aic` 的是 Wi-Fi 和配置文件。需确认上述蓝牙载荷能否独立用于 ESPP4-A，以及能否随应用镜像原样再分发。

向板商或 AIC 确认时，需要的是 **D40LN / D80N U02C、普通模式、HCI over SDIO** 的配套固件（CINIT、Wi-Fi patch / table、calib、BT ADID / patch / table 和所需扩展段），以及在 ESPP4-A 上由独立主机驱动加载的许可、版本与校验值、板级天线/功率及共存参数、补丁后的配置槽布局。仅有整机应用或 D80 U02 文件不能替代。板商 [PXA v0.13.0](https://github.com/SmartArduino/pxa-workspace/releases/tag/v0.13.0) 的 ESPP4-A 数据区始于 `0x710000`，与本仓库 [factory 布局](../crates/support/firmware-common/src/flash_layout.rs) 不同；不能因为应用起点同为 `0x10000` 就直接刷入其 app 镜像。

## 加载固件、扫描与联网

### 启动示例

```sh
just p4 build espp4-a wifi
# 下条命令会烧录应用；确认芯片版本、完成备份后再执行
just p4 run espp4-a wifi --capture-ms 16000
```

冷启动时，驱动通过 CMD53 按 CINIT → PATCH → PATCH_TBL → CALIB → START 顺序将固件加载到无线芯片易失存储。每次请求都等待确认，超时即停止。

P4 复位不等于模组掉电。热恢复确认 D40LN 身份和 F1 就绪后，若 R5 仍为 TRN，则通过标准 CCCR `IO_ABORT` 只中止 F1（不置整卡复位位）再验证链路；Q1 非零时唤醒无线芯片并排空旧会话 RX 队列，间隔 1 ms 连续两次空队列后才发 `MM_VERSION` 验证 FullMAC。第 17 次仍非空则以 `RxNotIdle` 停止，不回退到 ROM 上传。`stale_rx` 和 `stale_bytes` 只统计发出首次请求前丢弃的完整传输次数与字节数。

两次空队列不表示旧连接已断开。统一接收规则：热接管可能有旧 VIF，而成功 `MM_ADD_IF` 后已有 STA；此时等待任一控制消息只接受期望消息，边界完整的数据帧可被丢弃，不交付、不重发，仍计入轮询预算。冷启动和明确无 VIF 的初始配置期间，数据帧仍为错误。扫描结果只在扫描阶段使用，握手与联网各按自身路径处理数据帧。所有等待仍严格检查帧边界、确认长度、未知 ID 和断线，违规即报错；只有 `MM_RESET` 确认且复查版本成功后，才能创建新的 STA 会话。

`boot=None` 表示复用运行中的 FullMAC，不表示保留原 Wi-Fi 连接；`VersionTimeout` 表示 FullMAC 未确认版本查询，异常处理见[排查速查](#排查速查)。冷启动错过日志时用匹配 ELF 仅监视并短按 BOOT 重报结果：

```sh
just p4 monitor espp4-a wifi
# 或不重新构建，直接使用匹配镜像
just p4 monitor espp4-a --elf target/riscv32imafc-unknown-none-elf/debug/examples/espp4-a-aic8800_boot
```

`just p4 monitor` 默认采集 15000 ms，也可用 `--capture-ms N` 调整；仅监听，不主动复位或写入，不验证芯片或写绑定，打开串口可能引起控制线跳变。选板型不等于匹配物理设备。

### 默认应用 beat 的 Wi-Fi 卡片

默认 `beat` 的应用列表有 `Wi-Fi` 和 `蓝牙 BLE` 卡片，由 [`radio.rs`](../firmware/espp4-a/src/radio.rs) 单任务通过唯一 `WirelessHost` 持有 SDHOST：进入执行器前同步创建 `WirelessHost` 并校验内嵌 Wi-Fi U02C，同时预留 `RxBuffer`、`network::Buffers`、32 KiB BLE 客户端异步状态槽与 142336 字节共享工作区（`max(BUNDLE_SIZE=105700, mux::WORKSPACE_BYTES=142336)`，冷启动接收 bundle 后复用，不复制第二份）。UI 首帧后 5 秒内先打开的 Wi-Fi/蓝牙应用（或 `just p4 ble ... --app ui`/串口请求）决定启动路径；有已记住且可解封网络而 5 秒内未先选时，默认自动被动扫描最多 24 个候选并在找到可解封的匹配 WPA2 网络时重连一次；否则一直等首次点击。无论热接管还是显式授权 bundle 冷启动，只有同一 SDIO 会话通过 HCI 检查后，`mux::run` 才以两个虚拟端口并发运行 Wi-Fi 与 BLE，物理传输逐一串行。当前板普通 Wi-Fi 固件未启用 HCI，只走 Wi-Fi 单路径，诊断与独立 `ble` 示例仍独占 SDHOST。Wi-Fi 复用同一 U02C 固件，`AIC8800_FIRMWARE_DIR` 与 `LICENSE.aic` 要求同 `aic8800_boot`；`p4_wifi::sdio::RxBuffer` 与 `network::Buffers` 从 PSRAM 独立预留，不占用全局堆。

- 仅支持 2.4 GHz 信道 1–11 被动扫描，最多显示 24 项，按原始 SSID 与安全类型去重并按信号强度排序；不支持的加密网络不可选。列表支持上下滑动；从详情页返回时保留滚动位置，重新搜索时回到顶部。信号图标按扫描时的 RSSI 显示，并非关联后的实时测量。
- 有已记住网络且凭据封装可用时，在 UI 首帧后 5 秒内未被先选时自动被动扫描最多 24 个候选，找到可解封的匹配 WPA2 网络时重连一次；失败或未找到不循环重试，等待手动操作。
- 选择条目后按该 BSSID 关联，不按同名 SSID 自动切换。WPA2-PSK/CCMP 用屏幕键盘输入 8–63 个可打印 ASCII 字符；开放网络须在详情页再次确认且不记忆。
- 只有最近一次手动 WPA2-PSK 连接成功且取得 DHCP 地址后才保存一个网络；再次手动连接成功会覆盖旧记录，认证失败或 DHCP 超时不覆盖。连接后显示 DHCP 地址，可手动断开；手动断开保留已记住网络，失联不循环重连，忘记网络只逻辑删除（追加不含 Wi-Fi 的设置记录，不立即物理擦除）且不影响当前连接。日志不输出 SSID 或密码。动态 SSID 中的中文字符可能缺字。Wi-Fi 面板内 BOOT 为返回（详情先回候选列表，再回应用列表）。

凭据存储由 `soc.sha` 将 SHA token 交给固件（`Vault` 持有），只使用 P4 ROM 与 KEY5 的现有读写保护，不编程 eFuse：要求 KEY5 用途为 `HMAC_UP` 且读/写保护已设，以域标记 `P4/WPA2/KW/v1/`、设备基础 MAC 和原始 SSID 经 ROM HMAC 派生包装密钥，再用 AES-256-KW 封装 PMK。用途/保护不符或初始化自检失败时禁用凭据存储，只允许手动连接且不写凭据；设置日志也不保存 SSID、明文密码或明文 PMK。分区布局不符、启用 Flash 加密或陌生数据同样禁写。未启用安全启动时，无法防恶意固件或回滚。

实板回退验证（P4 v3.2，U02C）：临时在首帧后提交两个扫描请求，识别到 `0x02000001` 后未发 HCI，同次启动的 Wi-Fi 被动扫描找到 9 个网络。恢复正式固件后，另一次启动记录到 `ResponseTimeout` 警告，随后记忆网络自动重连成功（`associated, requesting DHCP` → `DHCP online`）。这两次运行均未验证 BLE 射频或双无线并发。

### 默认应用 beat 的蓝牙 BLE 应用

默认 `beat` 的 `蓝牙 BLE` 卡片与 Wi-Fi 共用 `radio::task` 和单一 SDHOST。热接管和授权 bundle 冷启动都须通过 HCI 检查才能启用 [`mux`](../crates/connectivity/wireless/src/aic8800/mux.rs)。两个虚拟端口各有发送槽和双接收缓冲区，按完整传输轮换，聚合包按帧分流。只有一个未确认的 HCI 发送，`SEND_CFM` 与 HCI 事件可先后到达；意外确认、队列溢出或物理传输错误会结束共享会话。当前板普通 Wi-Fi 固件未启用 HCI，只走 Wi-Fi 单路径。若显示“当前固件未启用 BLE”，可直接返回点 Wi-Fi；其他错误不尝试恢复。独立 `ble` 示例与 `--inspect` 等诊断仍独占 SDHOST，不进入 `mux`。默认 UI 不下载或内嵌蓝牙补丁；冷启动需已授权 bundle 与已确认基址，命令和前提见[组合冷启动](#d80n-u02c-蓝牙组合冷启动)（对默认 UI 用 `--app ui`，`--release` 须匹配已安装 UI，仅支持 `Scan`、不支持 `--peer`，主机工具校验镜像后复位、不烧录）。热态也可用 `just p4 ble espp4-a --app ui --release` 显式选 BLE。

- 打开蓝牙应用（未就绪或列表为空）或点“重新搜索”会发起约 5 秒被动扫描，最多显示 24 条；按地址+类型去重，优先可连接、再按 RSSI（不可用 RSSI 排后）。选择可连接条目按完成扫描时的索引建立单连接，可手动断开；对端失联后停止该连接并提示重新搜索，不自动重连。
- 返回或 BOOT 只离开面板，不主动断开；重新打开保留当前连接/列表状态。无配对、绑定、设备记忆或经典蓝牙；列表名称取自已收到的广播，不读取 GATT 设备名。
- 尚无真实板载射频连接或实板双无线成功记录；当前普通 Wi-Fi 固件未启用 HCI，主机 Bumble 联测在 BLE 扫描、连接、读取 GAP 名称和断开期间，经 `mux` 的另一个端口对模拟 FullMAC 发起版本查询、`Radio::attach` 和 `restart`，不涉及真实 AP；[组合冷启动](#d80n-u02c-蓝牙组合冷启动)与主机 Bumble 测试边界见上文及[验证状态汇总](#验证状态汇总)。

### 扫描与开放测试 AP

默认请求 2.4 GHz 信道 1–11 的被动扫描（`CHAN_NO_IR`），只输出数量，不关联。仅对授权的隔离开放测试 AP，可在构建时同时设置 `ESPP4_TEST_OPEN_SSID` 和 `ESPP4_TEST_OPEN_BSSID`（六组冒号分隔十六进制字节）；两者会嵌入 ELF，是公开标识，**不要填密码**。精确匹配后须在提示后短按 BOOT 才请求关联；该路径占用 RNG 和 ADC1 获取 IP 栈随机种子。开放网络无身份认证或链路加密，BSSID 匹配不能防冒充；仅在符合当地无线电要求的测试环境使用。

### WPA2-PSK/CCMP 配网（实验性）

先用 `just p4 flash espp4-a wifi` 烧录 `aic8800_boot`（target/ELF `espp4-a-aic8800_boot`），再运行 `just p4 wifi espp4-a '你的网络名称'`（会复位 P4、不写 Flash；默认在本机终端隐藏输入密码）：

```sh
just p4 wifi espp4-a '你的网络名称'
just p4 wifi espp4-a '你的网络名称' '你的密码'
WIFI_SSID='你的网络名称' just p4 wifi espp4-a
```

`just p4 wifi` 与 `just p4 net` 默认使用 `wifi` 应用（`example:espp4-a-aic8800_boot`），可用 `--app` 或 `--elf PATH` 换用其他承载应用，支持 `--release` 和 `--capture-ms N`。省略 SSID 时读取 `WIFI_SSID` 并提示隐藏输入密码。要在命令行传密码，须在板名后依次提供 SSID 和密码；省略密码后可直接传选项。**明文参数可能出现在 shell 历史和进程列表中。** 两种方式均不把密码或 PMK 编入固件。

主机按 SSID（1–32 字节）和口令（8–63 字节）用 PBKDF2-HMAC-SHA1 派生 PMK。核对芯片、分区表、应用 MD5 并收到固件的配网就绪 `defmt` 帧后，才把 SSID 和 PMK 发到 UART0。**PMK 与密码同样敏感，串口没有加密，仅用于可信主机、板卡、引导程序和物理连线。** MD5 只检查镜像一致性，不能认证设备；凭据不写入 Flash，复位后需重新配网。普通 `just p4 monitor` 只读。

启动时约有 2 秒配网窗口。收到有效配置后只选同名且支持 WPA2-PSK/CCMP 的最强 AP，使用硬件随机 SNonce，不降级到开放网络。支持初始四次握手和组密钥（GTK）更新：更新需通过带匹配 KCK/MIC 的组密钥握手，重放计数不得回退，新 GTK 安装成功后才回复 G2，只更新组密钥和组重放计数而保留成对密钥的 PN。不支持原地 PTK 重新协商，也不支持 WPA3、强制 PMF 或 TKIP；收到其他受保护的重新协商请求、校验/安装失败或 G2 发送失败都会结束当前会话，不能复用旧密钥。GTK 更新目前只有主机模拟测试，尚未实板验证。

`SCANU_RESULT_IND`（`0x1004`）在关联期间也可能到达，但只有扫描阶段用它选 AP。关联后认证失败时，除已断开或传输失败外，驱动尝试一次 `SM_DISCONNECT_REQ` 并保留原始错误。

U02C 的 `MM_KEY_ADD_CFM`（`0x0025`）参数为 2 字节（状态、硬件密钥索引），不含 C 结构末尾填充。

开放 AP 关联成功，或 WPA2 完成握手、安装 TK/GTK 且控制端口打开后才启动 DHCPv4。`network::State::Online` 仅表示已有 IPv4 地址，不代表可访问外网；普通配网不主动访问公网或开启应用服务。只有显式 `just p4 net` 自检或下载才主动访问命令行指定的目标，且不开放 42424；只有显式 `--lan` 或 `--bench` 才启用下述短时 42424 端口。同一时间仅支持一个 STA 会话、20 MHz 非 HT、单个未分片 MSDU，不支持 A-MSDU 或漫游。

诊断模式（`just p4 net` 的自检、`--download`、`--lan`、`--bench`）在关联前最多被动扫描 3 次。首次没有匹配项时，分别等待 250、500 ms 后在同一 VIF 重扫，不重启无线芯片。`ssid_seen` 表示本次解析出的结果中是否存在同名 AP；为真但未选中时应检查 WPA2-PSK/CCMP 兼容性。扫描命令出错直接停止，不重试认证，也不在诊断中途重连。普通 `just p4 wifi` 仍按下述重连策略处理。

### 板端自检（实验性）

先烧录本版 `aic8800_boot`，再用同一 ELF 运行 `just p4 net`。默认自检使用 `example.com`、`time.cloudflare.com`，可选 `--http-host`、`--ntp-host` 替换目标，`--capture-ms` 调整主机等待时间；`just p4 net` 会复位板卡（不写 Flash），密码输入方式同普通配网。

```sh
just p4 net espp4-a '你的网络名称'
just p4 net espp4-a '你的网络名称' '你的密码'
just p4 net espp4-a '你的网络名称' --http-host example.org --ntp-host time.cloudflare.com --capture-ms 120000
just p4 net espp4-a '你的网络名称' --rounds 3 --http-host example.org --ntp-host time.cloudflare.com --capture-ms 240000
just p4 net espp4-a '你的网络名称' --sdio 40
just p4 net espp4-a '你的网络名称' --sdio 40 --rounds 3
```

- 主机先发 73 字节 `P4S` v1 配网帧（由普通 WPA2 配网帧派生，含 SSID/PMK，信任边界同配网 UART）。板端发出 `SELF: targets ready v1` 后，主机再经同一可信串口发 73 字节 `P4T` v1 帧，只携带两个 DNS 域名（不含凭据）；多轮压力自检改用独立标签的 `P4T` v2 计划帧，并携带 2–30 的轮数。域名须为含点的 ASCII 名称、各自 1–32 字节，不带协议、路径、端口或 IP 字面量；`--http-host`、`--ntp-host` 只能与自检同用。
- `--rounds N` 取 1–30，默认 1；大于 1 时在同一关联、同一租约内逐轮执行相同自检（失败轮结束后不再启动下一轮），成功轮之间等待 16 秒；失败阶段不跳过本轮其余独立检查，每轮开始报 `SELF: round n/N`，只有最后一轮全部通过才输出一次 `SELF: PASS`。租约变化立即结束。`--capture-ms` 是主机串口总等待时间；主机超时或退出不会取消或复位板端，板端仍会继续剩余轮次。
- 板端通过 DHCP 取得配置后检查网关解析、ICMP、两次 DNS A（HTTP 与 NTP 目标）、HTTP HEAD（TCP 80，接受 2xx/3xx）和 NTP（UDP 123）。网关不回答 ICMP 时仍继续后续检查，但整次自检最终失败。
- 每次 HTTP HEAD 记录 `Http { ip, result }`。`Ok(code)` 表示取得状态码，只有 200–399 通过。单次尝试共用 7 秒，包括 TCP 建连 `Connect`、写入并等待 TCP 确认 `Send`、读取状态行 `Receive`。超时、连接关闭或状态行结束前遇到 EOF 时，新建 TCP 连接再试一次，优先使用同次 DNS 查询的另一个地址。状态行格式错误、超过 128 字节或已收到 HTTP 错误码时不重试；不会重放应用的 TCP 请求。
- 每次 NTP 尝试单独记录 `Ntp { ip, result }`。`Send(Timeout)` 表示 2 秒内未确认驱动接受请求；`NoReply` 表示驱动已接受，但随后 5 秒内该 UDP socket 未收到数据报，不足以定位丢包点。无回复、只有其他来源或请求标识不匹配时，换本地端口和 nonce 再试一次，优先用同次 DNS 查询的另一个 IPv4 地址。收到匹配请求的服务器拒绝（`KissOfDeath`）、未同步或无效时间戳时不重试。自检不校时。
- 自检默认上限 20 MHz。`--sdio 40` 为其使用 `P4T` v3（1–30 轮），板端使用与被动测试相同的 PLL160M ÷ 4、采样相位 1，未协商到四线 40 MHz 即停止，不降级为普通自检。该选项不调整 Wi-Fi 信道带宽，不影响 `just p4 wifi`、`--lan`、`--bench`。若遇到 `DataCrc` 后 FullMAC 无响应，可能需整板断电。
- `SELF: SDIO` 在自检给出结果前打印从关联成功起（含 DHCP、不含扫描和握手）的 F1 完整接收量：`rx_blocks` 为 512 字节块总数，`split_rx` 为跨 CMD53 聚合次数，`max_blocks` 为最大单次聚合块数。`max_blocks < 52` 时本轮未覆盖历史 52 块场景；通过连通性测试不代表达到此覆盖量。
- 普通自检必须收到 `SELF: PASS`，40 MHz 自检必须收到独立的 `SELF: PASS SDIO40`；超时、固件报错或未收到该行均非零退出。`just p4 net` 的 `--http-host`/`--ntp-host` 仅用于自检，`--sdio 20|40` 仅用于自检或下载；自检、`--download`、`--lan`、`--bench` 互斥，且无线诊断不接受 `--expect`。
- 自检会按指定目标发起 DNS、明文 HTTP HEAD 和 NTP 请求，并向 DHCP 网关发起 ICMP；主机只使用串口，不调用 `ip`/`ping`。仅在确需验证外网连通性时显式启用，普通 `just p4 wifi` 不访问这些目标。

### 板端 HTTP 下载（实验性）

先烧录本版 `aic8800_boot`，再用同一 ELF 运行 `just p4 net ... --download [URL]`。默认 20 MHz，`--sdio 40` 使用 40 MHz；主机可用 `--capture-ms` 调整采集时间，密码输入方式同普通配网。省略 URL 时默认从 Cloudflare 测速端点 `http://speed.cloudflare.com/__down?bytes=5242880` 请求 5 MiB；URL 由主机通过串口下发，切换目标无需重新烧录。也可指向局域网内的明文 URL，格式为 `http://host[:port]/path` 且最长 64 字节。

```sh
just p4 net espp4-a '网络名称' --download
just p4 net espp4-a '网络名称' --download --sdio 40
just p4 net espp4-a '网络名称' --download 'http://speed.cloudflare.com/__down?bytes=10000000' --sdio 40
just p4 net espp4-a '网络名称' --download 'http://192.168.1.10:8080/file.bin'
just p4 net espp4-a '网络名称' --download 'http://192.168.1.10:8080/file.bin' --capture-ms 180000
```

- 两档均固定四线（4-bit）、模块分频 4；20 MHz 档采样相位 0，40 MHz 档采样相位 1，`aic8800_boot` 各模式共享一个 128 KiB 静态 TCP 接收窗口（比原示例多占 96 KiB RAM，`network::Buffers` 仍为 2920 字节 TCP RX）。`--sdio 40` 选择 40 MHz 档，不提供任意相位或分频参数。
- 板端只发起明文 HTTP GET，仅接受状态码 200、单个 `Content-Length` 且正文长度为 1 字节至 16 MiB 的响应；不跟随重定向，不支持分块传输或压缩响应，也不自动重试。
- 板端 DNS、TCP 连接和下载共享 90 秒总时限。速率以从开始 TCP 连接到正文收完的毫秒数（不含 DNS）换算为十进制 kbit/s，不是纯总线速率。主机收到匹配的 `DOWNLOAD: PASS SDIO20` 或 `DOWNLOAD: PASS SDIO40` 行才成功。
- `P4S` 后发送 `P4U` v1 目标帧，包含速率选择和 URL。支持最长 32 字节的域名或 IPv4 地址（跳过 DNS）；URL 不要包含凭据。响应头上限 4096 字节，复用此缓冲区接收正文，只计字节，不保存或验证文件内容。公网链路和服务器也会限制速率，优先用同一局域网文件对照。
- `connect_ms` 从发起 TCP 连接计到建连成功，可能包含 ARP、调度和重传，不能等同于持续 RTT。`total_ms` 还包含 DNS；计时从 DHCP 完成后开始，到下载操作返回为止，不含断开连接。`polls`/`empty` 是 RX 轮询次数/无数据块次数。`status_ms` 包含状态、软中断确认及 TX 额度查询，`read_ms`/`write_ms` 是 FIFO 读写，`wait_ms` 是 Transport 显式等待（可能与网络在途时间重合）。这些是异步调用的累计墙钟时间，不是 CPU 用时或纯总线占用率；传输中断时可能没有分项计时。
- `DOWNLOAD: SDIO` 统计 DHCP 完成后至会话清理的 F1 接收：`rx_blocks` 是完整聚合的 512 字节块总数，`split_rx` 是超过 16 块、需多条 CMD53 的聚合次数，`max_blocks` 是最大完整聚合块数，`rx_crc` 是控制器上报的 FIFO 读取 CRC 错误次数。首次错误即结束，不在原 FIFO 上重读；失败聚合的大小和偏移见传输错误。

### 局域网检查（实验性）

先烧录本版 `aic8800_boot`，再用同一 ELF 在 Linux 上运行 `just p4 net ... --lan`（默认 5 轮，可用 `--rounds 1..30` 覆盖，`--capture-ms` 调整主机等待；`--lan` 与 `--bench` 互斥）。`just p4 net` 会复位板卡且不写 Flash，密码输入方式同普通配网；主机仅在串口发送含 SSID/PMK 的 `P4N` 配网帧，局域网探测走主机网络接口。

```sh
just p4 net espp4-a '你的网络名称' '你的密码' --lan
just p4 net espp4-a '你的网络名称' --lan --rounds 5 --capture-ms 45000
```

- `--lan` 取值 1–30 轮（未给 `--rounds` 时默认 5），仅运行一个会话，不自动重连；只能与 `just p4 net` 的配网参数和 `--capture-ms` 同用，与自检、`--download`、`--bench` 互斥。主机依赖系统的 `ip`（iproute2）和 `ping`（iputils）。
- 只有显式传入此模式（`P4N` v1 配网标签）时，固件才启用短时 UDP/TCP 42424 端口，DHCP 后最长 60 秒；地址变化或断线即停止，主机提前退出不保证端口立即关闭。**仅用于受信测试网络。**
- 主机从解码的 `NET: ready` 行取得板卡 IP/MAC，只对直连的 RFC1918 地址操作：`ping` 触发邻居解析后核对 Linux 邻居表的 MAC（可能命中缓存，不证明每轮发生新 ARP），并验证带公开随机标记与轮号的定长 UDP/TCP 响应（标记仅用于排除无关回声服务，不认证来源）。邻居不匹配时跳过该轮 UDP/TCP。串口每秒报告 `NET: stats rx=… tx=… arp_rx=… arp_tx=… udp=… tcp=…`，后两项为板端累计排入发送队列的应答数。仅当主机每轮均通过且板端计数达到轮数时输出 `[net] PASS`；超时、固件报错或任一轮失败均非零退出。

### 局域网吞吐基准（实验性）

先烧录本版 `aic8800_boot`，再用同一 ELF 在 Linux 上运行 `just p4 net ... --bench`（默认 10 轮，可用 `--rounds 1..30` 覆盖，`--capture-ms` 调整主机等待；`--bench` 与 `--lan` 互斥）。`just p4 net` 会复位板卡且不写 Flash，密码输入方式同普通配网。

```sh
just p4 net espp4-a '你的网络名称' '你的密码' --bench
just p4 net espp4-a '你的网络名称' --bench --rounds 10 --capture-ms 45000
```

- `--bench` 取值 1–30 轮（未给 `--rounds` 时默认 10），仅可与 `just p4 net` 的配网参数和 `--capture-ms` 同用，并与自检、`--download`、`--lan` 互斥。主机依赖 `ip`（iproute2）和 `ping`（iputils）。
- 主机串口发送 `P4B` v1 诊断配置；与 `--lan` 一样，仅在可信局域网短时启用板端 UDP/TCP 42424 端口，DHCP 后最长 60 秒，地址变化、租约变化或超时即停止，主机提前退出不保证端口立即关闭。**仅用于受信局域网。** 请求需在板端 60 秒窗口内完成，默认 45000 ms 小于该窗口。
- 主机仅对直连的私有 IPv4 路由操作：先尝试 `ping` 触发邻居解析（失败只告警），随后必须核对 Linux 邻居表中唯一、状态可用且 MAC 等于 `NET: ready` 的板卡条目；非直连或邻居 MAC 不符即失败，不发送基准流量。
- 每轮用带 cookie、轮号和方向位的 1024 字节 UDP/TCP 帧往返，其余载荷为 `0x5a`，并核对完整长度与内容；任一轮丢包、超时或内容不符即失败。TCP 在成功轮次间复用同一连接，出错后下一轮重连。
- 结束时分别输出 UDP/TCP 成功数、平均/最大 RTT 和 `MiB/s round-trip`。速率按每次成功往返 2 × 1024 字节有效载荷除以累计 RTT 计算，是往返有效载荷速率，不是单向吞吐或链路峰值。

### 断线恢复

`aic8800_boot` 的串口下发 SSID 和 PMK 仅在 RAM 中保留到示例停止重试或复位。只有该示例已配网的 WPA2 普通模式会自动重连：扫描未见匹配 AP、收到断线或 `ConnectionLost`、不支持的受保护换钥请求（如原地 PTK，`RekeyUnsupported`）、连续 60 秒无 DHCP 地址、发送额度阻塞超过 1 秒时，依次等待 1、2、4、8、16 秒。连续在线 60 秒后该次会话被标记为稳定，结束时调用 `Reconnect::mark_stable()` 重置次数；曾稳定的目标长期消失时，未见匹配 AP 的扫描只推进退避/重扫间隔，不消耗剩余关联尝试次数，超过退避表后按 `rescan_ms=60_000` 继续重扫；目标重现后的关联失败仍消耗有限预算，短暂出现不会重置或补回次数，`rescan_ms=0` 时缺 AP 扫描同样消耗同一有限预算。其他认证/协议错误、SDIO 传输错误、其他扫描错误或 `radio.restart()` 失败立即停止；扫描期间的 `Disconnected`/`ConnectionLost` 仍计入预算重试。开放测试 AP 以及 `just p4 net` 的所有模式单次关联，不自动重连；`aic8800_boot` 不写 Flash，也不支持记住网络。默认 `beat` 的启动单次重连、手动保存和删除语义见[默认应用 beat 的 Wi-Fi 卡片](#默认应用-beat-的-wi-fi-卡片)。

每次重试等待后先 `radio.restart()`，再重新扫描并关联；每次关联重新生成 SNonce、IP `seed` 和诊断 cookie，重建 `Network`/`Stack`。旧租约、IP 状态、待发帧、流和查询全部丢弃，不跨会话重放。普通模式的示例在首次取得地址后，每 10 秒或租约变化时通过 `Network::progress()` 报告本次会话累计 `rx`、`tx`、`arp_rx`、`arp_tx`；`rx` 是通过链路层过滤的以太网帧，`tx` 是已提交给模组的帧，不代表对端收到。

### 大块聚合读取与 CRC 排查

`aic8800_boot` 用一块按 64 字节缓存行对齐的 56 KiB 静态 DMA 缓冲接收 V3 块模式聚合（上限 112 × 512 字节），协议层直接借用缓冲。每次固定地址 CMD53 至多读取 16 块，整批成功后才解析。实板曾在 42 块聚合时出现 CRC / I/O 错误；另一次在 40 MHz 下收到 52 块（26 KiB），第二段 `offset_blocks=16, blocks=16` 报 `Crc`。F0 的短读取通过不能证明 F1 大块传输稳定。默认联网路径上限为 20 MHz，保留分段大小；后续[实板下载](#验证状态汇总)两档均成功读取过 61 块聚合，不代表历史 CRC 故障已根除。

FullMAC 收包轮询只采样一次 MISC；仅当整字节为零时直接判空。非零时继续读取 pending 和 Q1，保留原始聚合长度、软中断处理和错误诊断。TX 数据额度只读 Q1，不复用 RX 采样值。启动、身份查询及独立诊断仍按 pending → Q1 → MISC 完整采样。

注意 `AIC: SDIO` 的协商速率和失败前的 HAL 警告：`ResponseCrc`、`DataCrc`（含结束位错误）、`StartBitError` 都会映射为 `Crc`。`Drain` 表示在发送新版本请求前，清理旧会话时出错，`stale_rx` 和 `stale_bytes` 只计完整丢弃的聚合。读失败后 FIFO 位置不确定，不重试或续读该段。

### 不配网的 SDIO 时序对照

先部署匹配的 `just p4 flash espp4-a wifi`。每次 `just p4 sdio espp4-a timing [--mhz 40 --phase 1 --divider 4] [--capture-ms N]` 都复位 P4、中断现有连接，校验应用后发送独立 `P4D` v1 帧。只执行被动扫描，不发送凭据、不关联 AP。**大块读取失败后可能需要整板断电**，不要自动循环测试。

```sh
just p4 sdio espp4-a timing --mhz 20        # 同样的扫描负载，20 MHz 对照
just p4 sdio espp4-a timing                 # 默认 40 MHz，采样相位 1，模块分频 4
just p4 sdio espp4-a timing --mhz 40 --phase 0      # 只改采样相位，曾出现 DataCrc
just p4 sdio espp4-a timing --mhz 40 --phase 0 --divider 2  # 相位 0、分频 2，使用 esp-hal 默认时钟路径
```

[ESP-IDF 的 40 MHz 配置](https://github.com/espressif/esp-idf/blob/05292317af3423a7f2d678148793f2cca701fc45/components/esp_driver_sdmmc/src/sdmmc_host.c#L237-L277)使用 PLL160M ÷ 4，卡分频旁路；`esp-hal` 1.3.0 默认 PLL160M ÷ 2 再由卡时钟 ÷ 2。两者目标卡时钟相同，模块时钟不同。40 MHz 可选采样相位 0–3，20 MHz 下 HAL 不应用延迟，故只接受 0。板商[公开适配层](https://github.com/SmartArduino/ESPP4-A/blob/1513a0f4daa1107b44c1489dde1b1c387af8c7ad/components/p4_wireless/src/sdmmc_shim.c)接收相位参数，未给出实际选值。当前测试未显式初始化 PSRAM，不据此认定所有时钟配置均与 PSRAM 无关。

第一轮正常收包，后四轮在**提交**扫描后分别等待 250、500、1000、1500 ms 再读，给模组积累聚合的机会。`scan_blocks` 和 `split_rx` 仅计扫描期间完整读入的 512 字节块和跨 CMD53 的聚合次数，`scan_max_blocks` 是同一统计窗口内的最大完整聚合，不含热接管残留。只有四线达到指定速率、五轮均完成、收到扫描结果且 `split_rx > 0` 才报告 `SDIO timing verified`。流量不足为 `inconclusive`，不是 CRC 错误，也不能判通过。该测试不证明持续吞吐或 52 块读取可靠。

实板 P4 v3.2：相位 0、分频 4 和 2 不延迟时分别读入 244、242 块，单次最多 2 块。加入延迟后，40 MHz 分频 4 相位 0 在 18 块聚合的首段 16 块报 `DataCrc`；随后 20 MHz 热接管及 400 kHz F1 重启均在 `Attach` 等待版本回复超时。

断电恢复后，在同一 P4 v3.2 上保持模块分频 4、每条 CMD53 最多 16 块。20 MHz 对照完成 5 轮，跨段 2 次，最大 21 块。40 MHz 相位 1 连续 7 次热接管均通过，共 35 轮、1262 块、10 次跨段，最大 22 块。随后复位回普通 20 MHz，扫描得到 37 条结果。这些测试表明跨段读取可以成功，但不能排除分段与时序的交互影响。相位 1 现为 40 MHz 诊断默认值。被动扫描本身未覆盖 52 块、冷启动加载和联网长稳，正常联网仍为 20 MHz。

## 显式 SDIO F1 恢复（实验性）

已部署匹配版本 `aic8800_boot` 且 D40LN 仍被选中时，在可信 UART 上执行一次：

```sh
just p4 sdio espp4-a reset
```

默认使用应用 `wifi`（`example:espp4-a-aic8800_boot`），支持 `--app`、`--elf PATH`、`--release` 和 `--capture-ms N`；已有匹配 ELF 时可用 `--elf` 跳过构建。该命令**会复位 P4 并中断当前连接**，不写 Flash、不需密码，不能与配网/自检/下载流程同时使用。核对应用 MD5 和配网就绪帧后单次发送独立复位指令；正常启动和自动重连不执行整卡 I/O 复位。成功后本次诊断结束，重新联网需另跑 `just p4 wifi espp4-a '你的网络名称'`。

- `Wi-Fi provisioning ready v1` 是串口握手就绪，不是已收到复位指令。固件在就绪前有限次排空残留输入并清除 UART 错误；就绪后若发生接收错误或只收到部分帧，报告错误和已接收字节数，不重发。只有 `AIC: explicit SDIO reset requested` 才表示已接受完整复位帧。
- 400 kHz 单线模式用 CMD52 核对 CIS、F1 就绪和块长；有未完成传输先中止 F1，仍处 TRN 则停止。参照[厂商驱动的 F1 停用和启用](https://github.com/radxa-pkg/aic8800/blob/d0b8883ce132d1d80b81ba1677a62ddf1f1d2cd9/src/SDIO/driver_fw/driver/aic8800/aic8800_fdrv/aicwf_sdio.c#L3226-L3335)，只切换 CCCR `IO_ENABLE` 的 F1 位，回读确认停用，再启用、等待就绪、恢复块长并验证 CMD53。保留卡选中状态，不置整卡 `RES`，不重新枚举，不保证无线 CPU 重启。
- `just p4 sdio espp4-a reset` 不是整芯片复位。若只有热接管期间的旧数据帧插入，正常启动即可处理；若怀疑 F1 状态异常，可显式重启 F1。对持续不响应的无线 CPU，目前没有确认可用的板级复位时序，不能通过覆盖已有补丁或试探 GPIO54 代替断电。
- `SDIO F1 re-enabled` 不代表无线固件正常。只有排空旧队列、验证 `MM_VERSION`、完成 FullMAC 管理复位并再次得到有效版本后才打印 `AIC: SDIO recovery verified`，工具才成功退出。`VersionTimeout` 中 `Attach` 表示首次查询超时，`AfterManagementReset` 表示管理复位后的查询超时。失败不强覆盖补丁。
- P4 v3.2 实测：一次大块 RX 错误后，原整卡 `RES` 方案反复在 `CMD5(0)` 超时；独立 F1 停用/启用在 4 位 20 MHz 和 1 位 400 kHz 下均能恢复到链路校验通过，但 FullMAC 仍未回复版本。若 `Attach` 持续超时，需完全断电，不要循环重试。

## IP 协议栈与异步应用（`crates/connectivity/network`）

[`network::run_with`](../crates/connectivity/network/src/runner.rs) 驱动实现 `network::Device` 的异步以太网设备，并在同一任务中轮询应用 future；不需要额外执行器任务或堆分配。`smoltcp` 仍通过同步 `Port` 处理不含 FCS 的帧，设备 I/O 在 `poll` 之外等待。

已关联后的数据通道连续 16 次读空时，将 SDIO 轮询间隔从 1 ms 延长到 4 ms，收到聚合或尝试发送时恢复。管理请求和握手仍按 1 ms 轮询，未处理的聚合尾部不额外等待。此策略减少空闲时的轮询次数，可能增加首包延迟；不是无线芯片睡眠或中断唤醒，未测量功耗。

### 使用 `Wifi::run`

[`p4_wifi::Wifi`](../crates/connectivity/p4-wifi/src/lib.rs) 接管一个已授权的 `network::Session`，默认用 DHCPv4 驱动一个 `Network` 应用，可用 `Wifi::with_config(config)` 改为 `Config::Static { … }` 等配置（同时作用于 `run` 和 `run_raw`）。调用方须为每个会话提供新的不可预测 `seed` 和可复用的 `Resources<TCP, UDP>` 存储，`Buffers` 是默认的 `Resources<1, 1>` 别名。`run` 消费 link，应用正常返回后清理会话。AIC8800 的 `S` 由 [`p4_wifi::aic8800::SessionAdapter`](../crates/connectivity/p4-wifi/src/aic8800.rs) 的 `SessionAdapter::new(association)` 创建，默认 `beat` 与 `aic8800_boot` 均从该路径导入。假设已取得 `link`、`seed`、`storage`。

```rust
use p4_wifi::Wifi;
use network::{Buffers, Exit, IoError, Network, Session};

async fn app<S: Session>(
    link: S,
    seed: u64,
    storage: &mut Buffers,
    response: &mut [u8],
) -> Result<Result<usize, IoError>, Exit<S::Error>> {
    Wifi::new(link)
        .run(seed, storage, async |net: &Network<'_>| {
            net.wait_online().await;
            net.timeout(10_000, async {
                let ip = net.resolve("example.com").await?;
                let mut stream = net.tcp_connect(ip, 80).await?;
                stream.write_all(b"HEAD / HTTP/1.0\r\nHost: example.com\r\n\r\n").await?;
                stream.read(response).await // 只读取首段，不保证包含完整响应头
            }).await
        })
        .await
}
```

`Result` 有两层。外层 `Result<R, Exit<S::Error>>` 是会话结果，`Exit::Link` 为链路或清理错误，`Exit::Stack` 为协议栈错误，`Exit::DhcpTimeout` 为 60 秒未取得地址，`Exit::TxBlocked` 为发送阻塞超过 1 秒。内层 `Result<T, IoError>` 是单次操作结果，包括 `Offline`、`LeaseChanged`、`Busy`、`NoDns`、`InvalidName`、`NoAnswer`、`InvalidEndpoint`、`Closed`、`Truncated`、`Timeout`。`IoError` 由应用处理，不会自动结束会话；链路错误直接结束会话并丢弃应用 future。`Network` 提供 `wait_online`、`wait_for_update`、`state`、`config`、`progress`、`timeout`、`resolve`、`resolve_pair`、`tcp_connect`、`tcp_listen` 和 `udp_bind`。`resolve` 返回首个可用 IPv4 A 记录；`resolve_pair` 同时返回同一应答中可选的、不同的备用地址。TCP 池（`tcp_connect` 与 `tcp_listen` 共享）默认 1 个、最多 4 个，UDP 池默认 1 个、最多 2 个，槽位或端口冲突返回 `IoError::Busy`。`TcpListener::accept` 消耗监听器且每个监听器只接受一个连接，返回的 `TcpStream` 保留原槽位和端口；`timeout`/取消/drop 监听器会释放槽位与端口。`TcpStream::close` 刷新已排队数据并等待 FIN 交换完成（对端可能半开时用 `timeout` 限制），直接 drop 则中止连接并释放槽位；`UdpSocket` drop 关闭并释放。所有句柄生命周期不能超过 `Network`。运行器在每轮设备操作后轮询应用 future，应用勿阻塞，也不要自行调用 `Stack::poll` 或 `tx_done`。

- **设备与生命周期**：`run_with` 在栈上创建 `Slots` 和 `Stack`，只借用调用方的 `Resources<TCP, UDP>`（`TCP` 1–4、`UDP` 1–2，构造时静态检查）；`Slots` 最多 9 个槽位（3 个基础位置加最多 4 TCP、2 UDP，DHCP 仅在 DHCP 模式占用）。`Wifi::run` 与 `network::run_with` 支持该泛型资源，`Wifi::run_raw`/`network::run` 保持 `Buffers`（1+1）。会话正常返回或出错时，栈、socket、流和查询一起销毁；`Resources` 可复用，但旧流、查询、租约和帧不得带入下一会话，每个新关联使用新 `seed`。`Wifi::run`/`run_raw` 结束时由 `Session::finish` 把可选的原始链路错误交给 `close`。`p4_wifi::aic8800::SessionAdapter` 仍只在 `Disconnected`、`ConnectionLost` 或 `Transport` 时跳过断开，清理失败返回 `Exit::Link`。外部取消不经过此路径。设备 `receive` 必须及时返回 `Ok(None)` 并让出执行权；`transmit` 返回 `Ok(false)` 时运行器保留同一帧并在 1 秒内重试，设备错误立即以 `Exit::Link` 结束。
- **发送和重试**：`TcpStream::write_all` 等待全部数据入队，`flush` 等待 TCP 确认；需要优雅关闭时用 `TcpStream::close().await`（建议配合 `timeout`），丢弃流会中止连接。`udp_bind(0)` 选择临时端口，`UdpSocket::send_to` 等待驱动接收该帧，不保证对端收到。建议用 `timeout` 限制等待时间。超时不回滚已排队的数据，不要在同一流上盲目重发；重连后不自动重放请求。
- **取消**：`Network::timeout` 在超时或租约变化时丢弃被包装的操作并返回 `IoError::Timeout` 或 `IoError::LeaseChanged`，不取消底层设备 I/O。丢弃查询、流、监听器或套接字会释放对应槽位；已接受的流保留其槽位和端口直到 drop。外部直接取消整个运行器则不调用 `close`，在途设备操作可能未完成，仍须丢弃该链路。
- **诊断接口**：`network::diagnostics::SelfCheck::new(http, ntp, nonce)` 复用同一 `Network` API；`run` 等待在线后检查网关 ARP/ICMP、两次 DNS A、HTTP HEAD 和 NTP，失败阶段不跳过后续独立检查，租约变化立即报告并结束检查。`run_rounds(net, rounds, report)` 在同一租约内连跑多轮，成功轮间等待 16 秒，遇到失败轮即停止，全部通过才报告 `Finished(true)`。它占用本次会话的 ICMP echo 槽位；`nonce` 应为独立于栈 `seed` 的公开随机值。诊断结束或取消时，只有 ICMP 发送队列已清空才归还槽位复用；若仍有未发出请求则移除该 ICMP socket，避免旧请求在取消或租约变化后继续发出，本次会话不再有 echo 槽位。CLI 行为见[板端自检](#板端自检实验性)。

### 手动低层接口

- `Wifi::run_raw(seed, storage, |stack, progress| ...)` 供需要直接访问 socket 的应用/响应器使用：底层为 `network::run`，回调每个轮询周期调用一次，可操作 `Stack` 的 UDP/TCP/DNS 接口，但不能调用 `poll`/`tx_done`，也不能跨会话保存借用；该路径只在链路或协议栈错误、DHCP 或发送超时、future 被取消时结束。
- 需要自定义 `Config`、设备或时钟时直接调用 `network::run_with`，或保留的回调式 `network::run`；更低层可直接使用 `Stack::new`、`poll`、`tx`/`tx_done`、`poll_at`，同时自行管理 `Slots`、`Resources<TCP, UDP>`、状态和重试策略。

### 直接使用 Stack

- `Stack::state() -> network::State` 报告 IP 状态：`Configuring` 或 `Online(Ipv4Addr)`；`Online` 只表示已有 IPv4 地址，不代表可访问外网。`Config::Dhcp` 或 `Config::Static { address, gateway, dns }`，静态配置校验单播地址；DHCPv4 租约生效后以 `Static` 由 `Stack::config()` 返回，失效清除。
- `Stack::new<TCP, UDP, TCP_RX>(mac, seed, now, config, &mut Slots, &mut Resources<TCP, UDP, TCP_RX>) -> Result<Stack, Error>`：要求非全零单播 MAC，调用方提供每会话重新生成的随机 `seed`、`Instant` 时间源和外部缓冲区。`TCP` 为 1–4、`UDP` 为 1–2；`Slots` 最多 9 个槽位（3 个基础位置加最多 4 TCP、2 UDP，DHCP 仅在 DHCP 模式占用）。`Resources` 固定容纳 1514 字节输出帧、DNS 的 2 个查询、ICMP echo 收发各 16 字节，以及每个选定 TCP 槽位接收 `TCP_RX` 字节（默认 2920）、发送 2920 字节、每个选定 UDP 槽位收发各 1472 字节和每方向 2 个元数据；`Buffers` 等同 `Resources<1, 1>`。常见错误：`InvalidMac`、`InvalidAddress`、`InvalidFrame`、`TxPending`、`RouteFull`。
- `Stack::poll(now, rx)` 每次至多收一帧、发一帧；接收帧长 14–1514 字节。上一发送帧未交还时，新接收帧以 `TxPending` 拒绝并保留原帧。`Stack::poll_at(now)` 给出协议定时器截止时间；收帧、发送完成或 socket 活动后也应调用 `poll`。
- `Stack::tx()` 借用待发帧，交给下层后调用 `tx_done()`；`udp()` 和 `tcp()` 访问各自池的首个槽位，`dns()` 返回 DNS socket 与 `Context`；重导出 `Instant`、`Ipv4Cidr`、`DnsQueryType` 及 `dns`/`tcp`/`udp` 模块。链路层默认支持 ARP、ICMP echo 自动应答、DHCPv4、DNS、UDP 和 TCP。

### 迁移

- 从直接 `Stack::poll`/`tx`/`tx_done` 管理迁移到 `Wifi::run(seed, storage, async |net| ...)` 或 `network::run_with`：用 `Network` 异步接口取代手动 socket 轮询，只保留 `Resources<TCP, UDP>`（或默认 `Buffers`）作为可复用存储；会话结束或取消后不要保存 `Network`/流/查询，下一次关联生成新 `seed`。保留手动 socket 需求时改用 `Wifi::run_raw` 或直接 `Stack` 接口。
- IP 状态迁移仍适用：不再使用 `Association::set_ipv4`、`wireless::station::State::Online`、`Event::GotIpv4`/`Event::LostIpv4`，改由 `Network::state()` 或 `Stack::state()`/`config()` 查询；无线层只负责关联状态（`Stopped`/`Disconnected`/`Connecting`/`Associated`）和调用方提供的 `Reconnect` 计数。

## 协议与主机测试

- `wireless::sdio::read_card_id`（异步）及其旧同步入口 `blocking_read_card_id`：枚举选卡后经 F0 单字节读取函数读取公共 CIS MANFID 中的厂商/产品 ID；`Ok(None)` 表示正常结束但无该元组；最多检查 256 个元组，不访问私有寄存器。
- `wireless::station::{State, Event, Reconnect}`：`State::on_event` 按序处理 STA 事件，只跟踪到关联阶段（`Stopped`、`Disconnected`、`Connecting`、`Associated`），忽略重复/乱序事件；`Reconnect` 只做调用方提供的延迟和重扫计数，不决定哪些错误可重试；已稳定目标缺 AP 扫描不消耗剩余关联预算，短暂出现也不补回次数。`aic8800_boot` 的 `session.rs` 决定可恢复错误、稳定判定和 `mark_stable`。

主机测试不需要开发板，**不能替代实板验证**。主要覆盖：

- `wireless`：聚合分段 CRC、超时、I/O 失败和中途取消后禁止续读；错卡、复位与重枚举失败；固定测试向量下连续 32 次模拟断线、管理重启和重新关联；退避与长期缺失 AP 的重扫策略及缺 AP 不消耗关联预算；模拟 GTK 组密钥更新（重复安装、G2、校验拒绝与安装失败关闭会话）；配网帧、压力计划帧及目标域名校验；`mux` 两虚拟端口的混合 RX 分路与顺序、交替推进、非法帧/意外确认/溢出/workspace 不足拒绝、取消后不复用已排队事务，以及 HCI mailbox/组合检查与离线组合启动模拟。
- `network`：两栈间 ARP、ICMP、DNS、TCP、UDP 和自检；丢弃 ICMP 应答后继续自检但最终失败；ICMP 槽位仅清空发送队列后复用、未发出时移除；多轮自检轮间 16 秒与不同 nonce；`Resources<TCP, UDP>` 池上限与槽位/端口释放；TCP 监听器 `accept`/超时/丢弃及跨栈收发；大于发送缓冲区的 TCP 写入、零长度 UDP 与发送背压、DHCP 超时和续租、租约变更、取消后复用槽位以及跨 32 位毫秒边界的计时。
- `p4`：CLI 参数约束、伪终端握手、拒绝未封装的成功标记、LAN 路由与邻居检查、UDP/TCP 响应及板端计数核对、1024 字节往返基准帧与 TCP 跨轮复用；设备与绑定逻辑，以及消费 `firmware-common` host 部分（含 `flash_layout`）而不依赖 `board`。
- `board`/`board-core`：`Model::map` 资源组合、可选 LED、独占取引脚和 `Display`/`Touch` 能力约束（见 `tests/parts.rs`）。

入口：

```sh
cargo test --locked -p wireless --target host-tuple --test fifo --test aic8800 --test boot --test mux
cargo test --locked -p p4 --target host-tuple sdio_reset
cargo test --locked -p network -p board -p board-core --target host-tuple
just test
```

`just test` 可追加 `cargo test` 过滤器；单包测试须显式 `-p` 和 `--target host-tuple`，如 `cargo test --locked -p p4 --target host-tuple`。

## 排查速查

| 现象 | 处理与边界 |
| --- | --- |
| `sdio_probe` 的 `Cmd5` 超时 | 彻底断电重试；超时不证明无芯片。 |
| P4 复位后 `aic8800_probe` 首次 `CMD5(0)` 超时 | 驱动可能自动恢复旧会话；见 `resumed D40LN via CMD52`，失败则完全断电重试。 |
| `aic8800_probe` 未查询身份 | 查看 `SMB` 和 F1 空闲条件；若只等 `AIC: V3 status`，监视器会在按键前退出。 |
| `aic8800_boot` 报 `VersionTimeout` / 接收错误 | 先试显式 SDIO 恢复（`just p4 sdio espp4-a reset`）；不把 `pending=0x10` 或 Q1 非零当成固件正常。 |
| `PatchPresent` 或模块不响应 | 断开 USB 和外接电源等所有供电再接回，不能只按 RESET。 |
| CALIB 轮询超时 | 早期实板曾超过最初 250 次轮询，之后收到迟到的 `START_APP_CFM` 和完成标志；当前最多轮询 6000 次。 |
| 热接管残留 RX | 驱动唤醒芯片并排空旧队列；实板曾在 `pending=0x11, q1=80, misc=4` 时清理一次传输后正常扫描。 |
| 冷启动后错过日志 | 用匹配 ELF 运行 `just p4 monitor espp4-a wifi`（可加 `--elf`），再短按 BOOT 重报默认结果。 |
| 启动时 `Instruction access fault` | 一次复位在二级引导入口后、应用加载前出现并自动重启，原因未确定。 |
| 配网失败、认证失败或复位后掉线 | `aic8800_boot` 配网凭据不落 Flash，重新运行 `just p4 wifi espp4-a '你的网络名称'`；串口路径须可信，`just p4 monitor espp4-a` 只读。默认 `beat` 仅在手动 WPA2 连接成功并取得 DHCP 后记住一个网络，启动时只重连一次，失联或失败后需在 Wi-Fi 面板手动重新操作。 |
| 默认 `beat` Wi-Fi 显示“无线异常，请断电重启” | 启动资源预留、SDIO 初始化或无线运行时出错，卡片不自动重试；整板断电后重试，并确认 U02C 固件与分区正常。 |
| 蓝牙 BLE 显示“未检测到 BLE 控制器”“当前固件未启用 BLE”或连接失败 | 热态只尝试接管已运行且空闲的兼容 SDIO combo；当前板普通 Wi-Fi 固件未启用 HCI，不支持该路径。经 HCI 确认的兼容组合固件由默认 UI 的 `radio::task` 通过 `mux` 以两个虚拟端口并发运行 Wi-Fi 与 BLE（物理传输串行），但当前无实板双无线验证。可重启后 5 秒内先打开蓝牙，或热态用 `just p4 ble espp4-a --app ui --release` 显式选 BLE；独立 `ble` 示例与诊断仍独占 SDHOST。冷启动需授权 bundle 与已确认基址，见[组合冷启动](#d80n-u02c-蓝牙组合冷启动)；失败不自动切换。 |
| 蓝牙扫描无设备或连接后失联 | 默认 UI 每次打开/搜索只做约 5 秒被动扫描，最多 24 条且仅可连接条目可点；失联后需重新搜索。名称来自广播，可能为空；无配对/绑定/记忆，也不支持经典蓝牙。无实板射频验证前不要据此判断 AIC 蓝牙硬件。 |
| `Online` 但 ping 不通或自检失败 | 确认 DHCP 网关和 DNS 配置；仅 `just p4 net ... --lan`/`--bench` 要求主机和板卡在同一局域网，可对比请求前后的 `arp_rx`、`arp_tx` 和邻居表，排查 AP 客户端隔离或代理路由；`just p4 net` 自检需确认目标域名可解析且 TCP 80/UDP 123 可达。 |

## 验证状态汇总

**本节为历史实测摘要，保留迁移前的旧版命令原样**（当时 recipe 未要求板名 `espp4-a`，示例 target/ELF 也未加 `espp4-a-` 前缀；之后又迁移至 `p4` 工具）；仅用于记录历史结果，不代表当前命令格式或新版本验证结论。

**实板联网基线（已提交版 `69f62f2`，P4 v3.2）**：`just net` 通过。日志显示 `resumed=true`、4 位 20 MHz、FullMAC `0x06090101`；扫描、WPA2-PSK/CCMP 配网和 DHCPv4 成功，网关 ARP/Ping 为 true，两次 DNS A 成功，`example.com` HTTP HEAD 返回 200，`time.cloudflare.com` NTP 为 true，最终 `SELF: PASS`。结果仅适用于该版本，未验证跨客户端 LAN、长稳、重连或整芯片复位。

**异步客户端复测（P4 v3.2，加入 NTP 分项诊断和重试之前）**：一次 `just net` 从配网到 HTTP 200、NTP 域名解析均通过，随后 `Ntp(false)`。旧日志无法区分未发送、无回复或回包校验失败。新增重试路径尚待实板验证。

**F1 恢复复测（P4 v3.2，LMAC `0x06090101`）**：完全断电重接后，4 次 P4 热启动扫描均成功，随后 3 轮 `just reset-sdio`（1 位 400 kHz）→ `just probe wifi 12000 'AIC: passive scan complete'`（4 位 20 MHz）均通过。首次热接管排空 1 次 1024 字节传输，启动日志出现一次 WDT 提示，后续 6 次扫描未再出现。7 次扫描均为 `resumed=true`，未采集到冷启动过程。该结果验证了正常 FullMAC 上的 F1 重启，不证明能从此前持续的 `VersionTimeout` 恢复，也未覆盖联网后的大块 RX。

**下载入口（P4 v3.2，调试版应用 569248 字节）**：使用不存在的 SSID 运行 `just download` 和 `just sdio=40 download`，均完成两帧握手、四线目标时钟协商、热接管和三轮扫描，均在无匹配 AP 时非零退出。同版在真实 AP 上以 20 MHz 取得 DHCP 租约后，旧默认站点 ThinkBroadband 返回 HTTP 403（该站明确不允许自动下载）；仅接收 6 块，最大 2 块，未形成持续负载。

**TCP 下载复测（P4 v3.2，Cloudflare，四线热接管）**：`Port` 每轮交接一帧不等于链路只支持单帧突发。原 `max_burst_size = Some(1)` 使 smoltcp 将 32 KiB 接收窗口压到 SYN 中的 1462 字节（主机回归测试）。修复后 SYN 通告 32768 字节；20 MHz 下 64 KiB 下载从 9.801 秒降至 0.900 秒，5 MiB 从 90 秒超时变为通过。未调整超时、SDIO 分段或 ACK 策略。

| 5 MiB 下载顺序 | 耗时（秒） | kbit/s | 跨段次数 | 最大聚合（块） | RX CRC |
|---|---:|---:|---:|---:|---:|
| 20 MHz | 32.262 | 1300 | 4 | 35 | 0 |
| 40 MHz | 35.272 | 1189 | 2 | 25 | 0 |
| 20 MHz | 31.920 | 1314 | 3 | 34 | 0 |
| 40 MHz | 37.582 | 1116 | 2 | 25 | 0 |

以上四次均收齐 5242880 字节，使用 32 KiB 窗口。

**TCP 窗口和 SDIO 采样对照（P4 v3.2，Cloudflare，四线热接管）**：下表每格均按 20 MHz / 40 MHz 排列。每次请求 5 MiB，均收齐、RX CRC 均为零。采样优化只减少空轮询和 TX 额度查询的 CMD52 次数，未改分段、时钟相位、轮询延迟、ACK 或下载超时。

| TCP RX / 状态采样 | 建连 ms | 吞吐 kbit/s | 状态查询 ms | FIFO 读取 ms | 跨段次数 | 最大聚合块数 |
|---|---:|---:|---:|---:|---:|---:|
| 32 KiB / 完整 | 192 / 203 | 1279 / 1189 | 6175 / 6715 | 1146 / 760 | 6 / 5 | 25 / 22 |
| 64 KiB / 完整 | 188 / 205 | 2532 / 2379 | 3160 / 3453 | 1126 / 729 | 10 / 4 | 37 / 41 |
| 64 KiB / 按需 | 196 / 205 | 2487 / 2416 | 1641 / 1759 | 1075 / 693 | 10 / 9 | 28 / 37 |
| 128 KiB / 按需 | 183 / 214 | 4985 / 4447 | 859 / 1065 | 876 / 620 | 65 / 17 | 61 / 61 |

最终示例（调试版应用 673056 字节）另测 10,000,000 字节：20 MHz 15.198 秒、5263 kbit/s、跨段 26 次；40 MHz 17.501 秒、4571 kbit/s、跨段 15 次，均无 RX CRC。普通 `just net` 通过。16 MiB 是本地接收上限，不保证服务端接受；该端点对 16777216 字节请求在主机和板端均返回 403。

本次吞吐随接收窗口增大近似同比增加，符合高延迟链路上的窗口限制。40 MHz 缩短了 FIFO 读取时间，公网吞吐未显示相应提升，不能据此判断局域网峰值。61 块成功说明可跨 4 条 CMD53 读取，但并非精确复现历史 52 块故障条件，未验证长稳，仍默认 20 MHz。

**40 MHz 板端自检（P4 v3.2，调试版应用 525104 字节）**：四线、分频 4、相位 1 热接管后，`just sdio=40 stress` 连续 3 轮网关、DNS、HTTP 和 NTP 通过，共接收 189 块，最大 2 块，无跨段。该负载不验证大聚合接收。

**板端自检失败路径（P4 v3.2，调试版应用 525104 字节）**：以随机 SSID 分别运行 `just sdio=40 stress` 和 `just net`。实板完成两帧握手、四线 40 MHz（分频 4、相位 1）及默认 20 MHz 热接管和扫描，主机均在 `no matching AP` 时非零退出。同版 `just sdio-timing` 首次最大 12 块，样本不足；第二次 5 轮读入 144 块，最大 18 块，跨段 1 次。以上不验证真实关联、DHCP、外网可达性或 52 块接收。

**重扫改动前的热启动复测（P4 v3.2，调试版应用 517888 字节）**：烧录后完成被动扫描，`just reset-sdio` 通过，随后连续 3 次 `just probe wifi 16000 'AIC: passive scan complete'` 都恢复到 4 位 20 MHz，FullMAC `0x06090101`，分别发现 30、18、17 个 AP。未配网，不能据此判断联网、NTP 或长稳状态。

**连续自检（P4 v3.2，517888 字节）**：`just stress` 在同一次关联中通过 3/3 轮，网关 ARP、Ping、两次 DNS、HTTP 200 和 NTP 每轮均成功，无 NTP 重试。随后一次 30 轮测试在关联前因首次扫描无匹配 AP 退出，未进入第 1 轮。该旧版本只扫描一次，不能区分未发现同名 AP 和安全能力不匹配。

**重扫上限（P4 v3.2，519840 字节）**：用不存在的随机 SSID 启动 30 轮计划，连续 3 次被动扫描分别返回 19、26、21 条结果，均为 `ssid_seen=false`。前两次未命中后分别等待 250、500 ms，第三次后主机以 `no matching AP` 非零退出。这只验证重扫与终止条件，不代表 30 轮联网测试通过。

**HTTP 分项诊断前（P4 v3.2，519840 字节）**：30 轮实测前 21 轮通过，第 22 轮 `Http(None)`，其余阶段成功，按预期停止。第 5、9、17、19、22 轮首次 NTP 请求 `NoReply`，切换地址后均成功。旧版 HTTP 日志无法区分超时、连接关闭或解析失败，未证明是驱动或远端故障。

**连接确认修复前（P4 v3.2，522528 字节）**：扫描命中目标，等待 `SM_CONNECT_REQ`（`0x1800`）的确认时遇到 312 字节数据帧，旧驱动返回 `InvalidReply(6144, 312)`。未进入第 1 轮，不能据此评估 HTTP 重试。

**诊断入口**：使用随机不存在的 SSID 分别运行 `just stress` 和 `just bench`，两者均完成串口握手、热接管和扫描，收到 `no matching AP` 后按预期非零退出。完整通过 30 轮的连续自检、HTTP 重试、基准收发、GTK 更新、资源池与 TCP 监听器、重连策略仅有主机测试或模拟覆盖，尚未在本版实板验证。

以下“实板已验证”记录采集于拆分共享 `p4-runtime` 执行器/`p4_system::runtime` 并合并 `aic8800_identity` 示例之前，不属于上述 `69f62f2` 基线。

- **实板已验证**：P4 v3.2 上主机烧录工具曾以 `p4flash` 名称验证 `async_probe`、`sdio_probe`；当前统一由 `just p4 flash` / `just p4 run` 调用该工具。`sdio_probe` 只读枚举正常；`aic8800_probe` 的正常枚举与 P4 热恢复均通过 4 位 40 MHz 链路和 F1 状态读取，实测 `CCCR rev=3 caps=0x1f`、`speed=0x01/0x03`、F0 FUNCE `[0,1,0,90]`、`pending=0x10 Q1=0x00 misc=0x00`；独立身份查询两次读到 `chip_word=0x67038819 sub_word=0x88190002`；`aic8800_boot` 收到 CINIT、PATCH、54 条表项确认，热恢复 `LMAC=0x06090101`、`features=0x01e877d7`、32 个 STA、4 个 VIF，多次被动扫描返回 40–41 条。
- **主机测试覆盖**：见[协议与主机测试](#协议与主机测试)，包含 `mux` 双虚拟端口主机测试；模拟设备和对端不能验证真实网络、硬件时序或实板双无线并发。
- **仍需实板验证**：`aic8800_probe` 的按键查询和忙时跳过逻辑、完全断电到扫描的连续流程、持续 `VersionTimeout` 后的无断电恢复、取消及断开时的资源释放、自动重连与退避预算、`just p4 net ... --lan`/`--bench` 跨客户端互通和短时 42424 端口、`--rounds` 30 轮与主机超时后板端继续运行、真实 AP 的 GTK 更新、多 TCP/UDP 资源与监听器、默认 UI 与 `ble` 示例的 BLE 实板扫描/连接/断开及断电冷启动、经 HCI 确认组合固件的 Wi-Fi/BLE 双虚拟端口并发（当前普通 Wi-Fi 固件未启用 HCI，无实板双无线记录）、长稳运行和整芯片复位。任何后续重构仍需实板复测。
