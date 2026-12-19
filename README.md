# ESPP4-A · 裸机 Rust

SmartArduino ESPP4-A DevKit v1.1，ESP32-P4，16 MB Flash。使用 stable Rust 的预编译目标 `riscv32imafc-unknown-none-elf`、`#![no_std]` 和 `esp-hal`；不需要 ESP-IDF SDK、FreeRTOS、C 交叉编译器或 nightly `build-std`。

## 快速路径

在 x86_64 Linux 上启用 Nix flakes，进入项目根目录后 `nix develop` 或 `direnv allow`。开发环境提供 Rust、`just`、Nushell 和[无线固件](docs/wireless.md#固件来源与获取)。日常入口是根目录的 [`justfile`](justfile)：

```sh
just                   # 列出命令，不操作设备
just build             # 编译默认固件
just build wifi        # 只编译无线示例
just check             # 完整本地验证
```

应用选择器可以用 `firmware`、`async`、`sdio`、`aic`、`wifi`，也可写成明确的 `example:示例名` 或 `bin:二进制名`。默认使用 debug，发布版在命令前加 `profile=release`，如 `just profile=release build wifi`。应用不是一个个 recipe：`just app run example:my_probe ...`、`just target_app=example:my_probe build` 和 `just wireless_app=example:aic8800_boot net <SSID>` 都复用同一套入口。

**`just run` 和 `just flash` 都会烧录设备**（底层为 `cargo run`，使用 `p4flash` runner）。`just run` 继续监视串口，`just flash` 复位后退出。操作设备前先完成下节检查。

## 安全前置：确认版本、备份和分区兼容

**先确认芯片修订版。** [esp-hal 的 P4 支持](https://github.com/esp-rs/esp-hal/blob/esp-hal-v1.3.0/esp-metadata/devices/esp32p4/soc.toml)要求芯片 revision ≥ v3.0，开发板丝印 v1.1 不是芯片版本。数据线接 `UART-DEBUG`（CH340X），运行以下命令（会复位设备）：

```sh
just board-info  # 按需下载并运行独立 espflash CLI
```

芯片版本低于 v3.0 时不要强制烧录。烧录前先**备份需要保留的固件和数据**。默认流程使用 `p4flash`，仅更新已初始化开发板 `0x10000` 处的 factory 应用，不安装引导程序、不写分区表；它比对现有分区表，但不验证已有引导程序，不支持安全启动、安全下载或 Flash 加密。请确认板子使用兼容引导程序和 16 MiB 的 espflash 默认分区布局。

确认上述条件后，`just run` 会构建主机工具和默认固件，通过串口更新应用（默认 921600），再复位并以 115200 监视 UART0、解码 `defmt`。按下、松开 BOOT 应看到 `BOOT: pressed`、`BOOT: released`。

只有一个 USB 串口且 VID:PID 为 `1a86:7523`（CH340X）时可自动选端口；否则用 `--port` 或 `ESPFLASH_PORT=/dev/ttyUSB0` 指定。传输不稳时用 `ESPFLASH_BAUD=460800` 降速，编译期日志级别用 `DEFMT_LOG=debug` 调整。

首次部署或引导程序、分区表不兼容时，需单独使用带 stub 的原版 espflash。**这可能重写引导程序和分区表**，请先确认版本并备份。以已构建的 `async_probe` 为例：

```sh
nix shell nixpkgs#espflash -c espflash flash --chip esp32p4 --min-chip-rev 3.0 --flash-size 16mb --monitor --log-format defmt target/riscv32imafc-unknown-none-elf/release/examples/async_probe
```

## 应用更新工具 `p4flash`

`just` 只负责把 recipe 名称和位置参数交给 [`scripts/project.nu`](scripts/project.nu)；Nu 脚本统一解析应用选择器、ELF 路径、默认参数和 Cargo target，不需要为每个固件应用新增 recipe。`p4flash` 先比对应用 MD5，相同则跳过写入。以下为独立操作，**不是顺序执行的脚本**：

```sh
just elf async         # 编译并核验本地镜像，不访问设备
just run async         # 烧录并监视，Ctrl+C 退出
just monitor async     # 仅读取串口 15 秒，不主动复位
just flash wifi        # 烧录 aic8800_boot，不启动监视器
just app probe example:aic8800_boot --capture-ms=5000  # 通用原始入口
just target_app=example:my_probe build                # 构建任意 example
just sdio-timing       # 复位，四线 40 MHz 被动扫描；相位 1、模块分频 4，无需配网
just wifi '网络名称'   # 复位并配网，终端隐藏输入密码
just net '网络名称'    # 复位、配网并做板端自检
just net '网络名称' '密码'  # 直接提供密码，跳过提示
just lan '网络名称' '' 5  # 隐藏输入密码，Linux 主机做 5 轮局域网检查
just bench '网络名称' '' 10  # 隐藏输入密码，Linux 主机做 10 轮局域网吞吐基准
just stress '网络名称' '' 3  # 隐藏输入密码，板端连跑 3 轮自检
just download '网络名称'  # 板端 HTTP GET 测速；默认 20 MHz
just sdio=40 download '网络名称'  # 同目标 40 MHz 档，固定分频 4、相位 1，四线
just download '网络名称' '' 'http://192.168.1.10/file.bin'  # 可选局域网明文 URL
just sdio=40 stress '网络名称'  # 显式测试四线 40 MHz；net 也支持，默认仍为 20 MHz
```

`monitor`、`probe`、`wifi`、`net`、`lan`、`bench`、`stress`、`download`、`reset-sdio`、`sdio-timing` 不重新构建固件，须使用与板上应用匹配的 ELF 和构建配置。可选设置 `WIFI_SSID` 后直接用 `just wifi`、`just net`、`just lan`、`just bench`、`just stress` 或 `just download`。无线场景默认选择 `wifi`，如果同一场景要运行在另一个应用上，在 recipe 前覆盖全局变量，例如 `just wireless_app=example:aic8800_boot net 341`；构建和普通设备操作对应使用 `target_app=`。这些命令的第二个位置参数均为密码（底层 `p4flash probe --wifi-ssid=… --wifi-password=…`）。明文参数可能留在命令历史和进程列表中；省略密码或用 `''` 占位时仍在终端隐藏输入。不要将密码写入配置。

- `check`：只检查本地 ELF，不打开串口，也不接受采集选项。
- `probe`：连接并校验芯片、Flash 与分区表，不写 Flash，但会复位设备；默认复位后退出。
- `flash`：写入并校验应用，随后复位；默认交互监视 UART0，`--no-monitor` 仅烧录和复位。
- `just run`、`just probe`、`just monitor` 在应用名后接受采集时长（毫秒）和可选日志子串，例如 `just monitor async 5000 'ASYNC: heartbeat'`。也可以用 `just app <action> <selector> <p4flash参数...>` 直接传递原始参数，例如 `just app probe example:my_probe --capture-ms=5000`；这适合新应用，不需要修改 `justfile`。指定子串后命中即成功退出，超时未命中则非零退出。普通采集未指定子串时，固件报错不会自动判失败。日志写 stdout，进度写 stderr。
- `just net <SSID> [password] [http=example.com] [ntp=time.cloudflare.com] [ms=90000]` 做板端自检，底层为 `probe --wifi-ssid … --self-check --http-host … --ntp-host … --capture-ms …`。板端经 DHCP 取得配置后检查网关解析、ICMP、两次 DNS A、HTTP HEAD（TCP 80，2xx/3xx）和 NTP（UDP 123）；主机只使用串口，收到 `SELF: PASS` 才成功。自检和下载只主动访问指定目标，不开放 42424；普通 `just wifi` 不变。见[板端自检](docs/wireless.md#板端自检实验性)。
- `just sdio=40 net <SSID>` / `just sdio=40 stress <SSID>` 用分频 4、相位 1；板端必须达到四线 40 MHz 并报告 `SELF: PASS SDIO40`。`SELF: SDIO` 统计从关联后开始，`max_blocks` 是最大完整聚合，不保证达到 52 块。出现 CRC 后可能需要断电恢复。
- `just stress <SSID> [password] [rounds=3] [http=example.com] [ntp=time.cloudflare.com] [ms]` 在同一关联和租约下重复自检 2–30 轮，成功轮间等待 16 秒，全部通过才输出 `SELF: PASS`。主机默认等待 `60000 × (轮数 + 1)` 毫秒，超时不取消板端任务。见[板端自检](docs/wireless.md#板端自检实验性)。
- `just download <SSID> [password] [url=http://speed.cloudflare.com/__down?bytes=5242880] [ms=180000]` 做板端 HTTP GET 测速，底层为 `probe --wifi-ssid … --capture-ms … --download=<url>`；第三位置可替换为局域网明文 `http://` URL。`just sdio=40 download <SSID>` 追加 `--sdio-high-speed`。两档均固定四线、模块分频 4，20 MHz 档相位 0、40 MHz 档相位 1，`aic8800_boot` 示例静态预留 128 KiB TCP 接收窗口，库默认值不变。仅接受明文 HTTP GET 的状态 200、单个 `Content-Length` 且正文 1 字节至 16 MiB；不跟随重定向，不支持分块或压缩，不自动重试。板端 DNS、连接和下载共享 90 秒总时限；速率以从开始连接到正文收完（不含 DNS）的毫秒数换算为十进制 kbit/s，不是纯总线速率。见[板端 HTTP 下载](docs/wireless.md#板端-http-下载实验性)。
- Linux 上的 `--net-check 1..30` 仍保留，由 `just lan <SSID> [password] [rounds=5] [ms=45000]` 封装调用：底层为 `probe --wifi-ssid … --capture-ms … --net-check=<rounds>`，依赖主机 `ip`/`ping`，仅局域网检查或基准模式短时开放板端 UDP/TCP 42424，仅限可信局域网。见[局域网检查](docs/wireless.md#局域网检查实验性)。
- `just bench <SSID> [password] [rounds=10] [ms=45000]` 做局域网吞吐基准，底层为 `probe --wifi-ssid … --capture-ms … --bench=<rounds>`（1–30 轮）。板端通过 `P4B` v1 诊断配置仅在可信局域网短时开启 UDP/TCP 42424（DHCP 后最长 60 秒）；主机要求直连私有路由并核对板卡邻居 MAC，每轮收发 1024 字节 UDP/TCP 往返，TCP 跨轮复用同一连接。报告的是往返有效载荷速率（2 × 1024 字节每 RTT），不是单向吞吐或链路峰值。见[局域网吞吐基准](docs/wireless.md#局域网吞吐基准实验性)。
- `monitor <ELF>` 必须指定 `--capture-ms`，仅在 115200 监听，不主动复位或写入；打开串口可能引起控制线跳变。

`flash` 默认按 **factory 应用镜像大小** 自动选择传输方式，不计 ELF 调试符号。`just` 的应用选择和构建/烧录分发集中在 [`scripts/project.nu`](scripts/project.nu)，新增 bin 或 example 只需使用 `bin:`/`example:` 选择器，不需要增加 recipe。小于 128 KiB 走 ROM（1 KiB 块），其余使用 espflash 的 RAM stub（16 KiB 块，压缩后更小时采用压缩）。stub 每次连接都要先上传到 RAM，并不写入 Flash；128 KiB 是经验阈值，不是实测的最优分界。`just elf wifi` 可离线预览；需要对比或回退时，用 `P4FLASH_MODE=rom` 或 `P4FLASH_MODE=stub`，也可直接给 `p4flash` 传 `--flash-mode auto|rom|stub`。`probe` 始终走 ROM，`monitor` 不启动下载器。

各阶段输出毫秒累计耗时，从工具启动起算，不含 Cargo 构建时间。实际写入时终端进度条显示已写块数、总块数和校验状态；重定向 stderr 时只输出分行日志。镜像相同则显示 `application unchanged`，不启动进度条。两条路径都保留分区检查、未变化跳过、写后 MD5 校验和硬件复位。stub 写入完成后发送不重启的 `FLASH_DEFL_END`；ROM 路径不发 `FLASH_END`，避免这块 P4 上 `espflash` 4.7.0 校验通过后报 `FlashEnd` 的问题（[上游修复](https://github.com/esp-rs/espflash/pull/1119)）。ROM 路径已在 ESP32-P4 v3.2 上烧录 `async_probe` 和 `sdio_probe` 验证。单独 `espflash` 不读取 Cargo `[env]`；`espflash --skip-update-check list-ports` 可只检查串口枚举。

## 工作区与工程边界

所有包共享根工作区 `Cargo.lock` 和 `target/`；`crates/*`、`tools/*` 自动收录，各包显式声明依赖。

- `firmware/`：裸机入口、panic 处理和按键事件。`esp-bootloader-esp-idf` 仅生成兼容标准启动镜像的应用描述符，不构建或链接 ESP-IDF SDK。
- `crates/espp4-a/`：BSP，负责引脚、外设所有权和硬件适配；`BootButton` 封装 GPIO35 低电平有效，`console` 将 GPIO37/38 的 UART0 接到 `esp-log`，无堆分配。
- `crates/wireless/`：SDIO 探测、AIC8800 固件校验与加载、Wi-Fi 关联、WPA2 和配网协议。向上提供以太网帧，不管理 IP 地址，不依赖 HAL 或执行器。
- `crates/network/`：基于 `smoltcp` 的无堆 IPv4 协议栈，负责 DHCP、ARP、ICMP、DNS、UDP 和 TCP，提供会话级异步客户端与按需的 `Resources<TCP, UDP>` 缓冲池，不依赖具体网卡。
- `crates/p4-runtime/`：单核 Embassy 后端，管理 SWI2、WFI 和 `TIMG0`。`firmware` 决定启动哪些任务，BSP 和协议库不依赖执行器。
- `tools/p4flash/`：主机端更新工具，不是固件依赖；可用 `cargo build --release --locked -p p4flash --target host-tuple` 单独构建。

**谁调用谁？** `aic8800_boot` 先用 `wireless` 建立关联，再交给 [`firmware::wifi::Wifi`](firmware/src/wifi.rs)。`Wifi::run` 通过 `network::run_with` 同时驱动设备和[异步应用](docs/wireless.md#使用-wifirun)，收发时通过 `Device` 回到 `wireless::aic8800::sta::Association`。两个协议库的生产代码互不依赖，只有 `wireless` 的集成测试依赖 `network`。

入口初始化芯片并把外设交给 BSP；`Board::new` 安装串口日志、配置 BOOT，保留共享的 `board.sdhost` 和 `board.wireless` 引脚，不初始化 SDMMC 或驱动无线复位脚：

```rust
use espp4_a::Board;

let peripherals = esp_hal::init(Default::default());
let board = Board::new(peripherals);
```

## 示例用途

运行示例会**烧录设备**，须先确认芯片版本并备份。无线操作细节、限制和排查见 [无线模块参考](docs/wireless.md)。

| 示例 | 用途与状态 |
| --- | --- |
| `async_probe` | 用每秒心跳和 BOOT 按键验证定时器与 GPIO 中断唤醒。原实现已在 P4 v3.2 实测，抽取运行时后待复测。 |
| `sdio_probe` | 只读 SDIO 枚举（Slot 1、1 位 400 kHz，CMD0/5/3/7 + CMD52 F0），不切高速/四位、不加载固件、不驱动 GPIO54。独占共享 SDHOST，不可与 TF 卡驱动同时初始化。 |
| `aic8800_probe` | 自动校验 SDIO 链路并读取 F1 状态。看到提示后按 BOOT，才配置易失传输模式并通过 FIFO 查询 ROM 标识。全程不加载无线固件。 |
| `aic8800_boot` | 原样加载 linux-firmware U02C/D80N 四段固件，支持被动扫描、开放 AP 测试和实验性 WPA2-PSK/CCMP 配网/DHCPv4；普通应用和板端自检使用 `Wifi::run`，局域网响应器使用 `Wifi::run_raw`；不配置蓝牙、GPIO54 或 eFuse。 |

`just run` 默认运行 `firmware/src/main.rs`，选示例用 `just run <名称>`，无需切换 feature。`esp-hal/unstable` 用于访问 SDMMC 和软件中断等 API，不要求 nightly。

### 启动异步任务与验证唤醒

`async_probe`、`aic8800_probe` 和 `aic8800_boot` 共用 [`p4-runtime`](crates/p4-runtime/src/lib.rs)。默认固件和 `sdio_probe` 仍同步运行。以 [`aic8800_probe`](firmware/examples/aic8800_probe.rs) 为例，先完成阻塞式硬件初始化，再把 SWI2 和 `TIMG0` 的所有权交给运行时：

```rust
use firmware::runtime;

runtime::run(board.from_cpu_intr2, board.timg0, |spawner, timers| {
    spawner.spawn(probe(host, timers, board.boot).expect("probe already spawned"));
})
```

任务用 `#[embassy_executor::task]` 声明。`timers.into_one_shots()` 返回两个独占的异步单次定时器，也可以像 `async_probe` 那样将两个通道分给不同任务。

[执行器](crates/p4-runtime/src/executor.rs)用低优先级 SWI2 调度就绪任务：中断处理先清请求再 `poll()`，主循环在临界区外执行 `WFI`。这样即使唤醒发生在休眠前，任务也不依赖主循环再次检查队列。任务在中断上下文运行，勿直接执行阻塞式 SDIO 探测或长计算。

运行 `async_probe` 时，每秒应收到一次 `ASYNC: heartbeat`。`idle_returns` 统计两次心跳之间等待指令返回的次数，首条可能为 0，空闲时应维持较小的值，不代表功耗。长按 BOOT 不应中断心跳；按下、松开各应报告一次，GPIO 中断后用定时器等待 30 ms 再复核电平。

## 本地验证

`just check` 一次执行格式检查、裸机工作区及示例构建、发布构建、主机测试和两端 Clippy。也可以单独执行：

```sh
just fmt             # 格式化源码和 justfile，会修改文件
just examples        # 构建全部示例
just release         # 发布版固件、示例和 p4flash
just test            # 全部主机测试
just test wireless   # 只测指定包
just lint            # 裸机和主机 Clippy
```

以上只验证编译、主机测试和静态检查，不能替代实板验证；需要烧录或访问串口的步骤见上文及无线参考。下载命令的说明仅描述用法与行为，不代表性能或实板验证结论。

ESP32-P4 v3.2 上已通过 `just net` 和 3 轮 `just stress`。一次 30 轮实测连续通过前 21 轮，第 22 轮 HTTP 未取得状态码；尚未验证完整 30 轮。详见[验证状态汇总](docs/wireless.md#验证状态汇总)。
