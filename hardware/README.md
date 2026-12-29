# ESP32-P4 Mini 屏幕后背板

**R0 是试装样板，未实物确认，不是投产文件。** 背板将 Spotpear ESP32-P4 Mini 和原厂 EXT 固定在 Waveshare 4-DSI-TOUCH-A 背面。只放两组排母和四个安装孔，全部触点独立悬空，无走线、铺铜或额外供电。右侧留空供后续扩展。

## 从同一份描述生成两种输出

在仓库根目录运行，首次需要联网获取 Nix 和 Cargo 依赖：

```sh
just pcb-jlc     # 生成并测试嘉立创扩展，同时输出 KiCad 副本
just pcb-kicad   # 只生成 KiCad 副本和 JSON
just pcb-check   # 还会逐项比对仓库内的 eda/ 参考板
just pcb         # 只打开 eda/ 参考板，不重新生成
```

- `ESP32P4.zen` 定义器件、封装和空接引脚，`layout.toml` 定义毫米坐标、板框、开窗和丝印。角度逆时针为正，`sockets.angle` 会绕两座中点同时旋转两座及其连线基准；独立丝印不随器件转动。`origin` 只影响 KiCad 图纸偏移。
- `tools/pcb-bridge` 展开并校验机械参数。`generate.py` 在独立临时目录调用 `pcb layout`，`kicad.py` 放置标准库封装并读回真实焊盘和丝印，生成 `build/board.json`。它不读取已画好的板作为生成输入。首版仅支持这里的两组 2×17 排母、四个机械孔、圆角板框和窗口、正面丝印，不支持网络、走线、过孔或铺铜。
- `build/` 是可覆盖的输出目录。打开生成板用 `nix develop .#pcb -c pcbnew hardware/build/eda/ESP32P4.kicad_pcb`。若有意修改设计，先对比并检查生成板；确认无误后将 `build/eda/` 的板文件、工程文件和 `fp-lib-table` 一起更新到 `eda/`，再运行 `just pcb-check`。不要在两个编辑器中分别维护布局。

### 嘉立创 EDA 专业版

1. 使用支持命令组和图元查询的专业版（API 文档要求 ≥ 4.1.93）。在扩展管理中本地安装 `hardware/build/ESP32P4.eext`。扩展内嵌当前设计，无需手动导入 JSON；重新生成后要更新安装包。
2. 在自己的工程中新建**空白双层 PCB**，使用 **P4 背板 → 在空白 PCB 生成背板**。不要在执行中切换文档。扩展拒绝在非空画布上叠画，使用一个命令组，不自动保存或下单。
3. 用 **P4 背板 → 核对背板** 读回轮廓、孔、焊盘和丝印。运行客户端 DRC 并在 3D/制造预览确认内轮廓实际铣空、4 个孔为 NPTH、68 个引脚孔为 PTH、Pin 1 和窗口方向正确，再保存工程。板厚和生产工艺需在客户端确认。

这是生成可编辑 PCB 图元的扩展，不是 `.epro` 文件。排母用独立的多层焊盘和丝印表示（`J1.1` 等），没有关联嘉立创器件库、原理图或 BOM。`pcb-check` 使用官方类型和离线模拟 API 核对绘图调用及失败回滚，不能替代真实客户端试装。扩展方式不保证满足 EDA 专用券规则，R0 长边也超过 100 mm。

## R0 布局

面对屏背，从排母安装面看，屏幕接口在左，Mini 的 USB 朝上。下表坐标以 PCB 外框左上角为原点，向右、向下为正，单位 mm。

| 项目 | 位置及尺寸 |
|---|---|
| 板框 | 106 × 62，四角 R3，两层 FR-4 |
| H1–H4 | 从左上顺时针 (3, 3)、(103, 3)、(103, 59)、(3, 59)，Ø2.7 非金属化通孔 |
| 屏线及电源窗口 | 左上 (6, 10)，26 × 42，四角 R2；按厂商图估算，待试装 |
| J1、J2 | 连接器中心 (43.84, 31)、(64.16, 31)，各 2×17，1.27 间距，Ø0.7 焊孔 |

**先断电试装**：按下文导出 PDF，横向 A4、实际大小（100%，不缩放）打印，先量外侧孔中心距是否为 100 × 56。将纸样叠到屏背，核对穿线、螺柱和 USB 插拔空间；再用实物核对两排插针。纸样不能验证高度。用绝缘支撑隔开屏幕金属背壳和焊脚，避开未使用的内侧螺柱。确认排针能可靠插接、固定后不压迫按键和排线，再定排母和铜柱高度。

## 核心板对接

依据 [Spotpear 资料页](https://spotpear.com/wiki/ESP32P4-C6-MINI-32MB-PSRAM-32MB-Flash-OV5647-4.3inch-480x800-10.1inch-800x1280.html)的 [Mini 原理图](https://cdn-static.spotpear.com/uploads/picture/learn/ESP32/ESP32-P4-MINI-A/esp32p4-mini.pdf)、[EXT 原理图](https://cdn-static.spotpear.com/uploads/picture/learn/ESP32/ESP32-P4-Pico/esp32-p4-ext.pdf)和 [Mini STEP](https://cdn-static.spotpear.com/uploads/picture/learn/ESP32/ESP32-P4-MINI-A/esp32p4-mini.step)：

- Mini 底边 `P3`（2×18，1.27 mm）留给 EXT，不在背板上分接 MIPI 或 SDIO。
- Mini 两侧 `P1`、`P2` 各为 2×17。由 STEP 孔位算得两组连接器中心距约 20.32 mm，最内两列孔中心距约 19.05 mm。68 个触点包含电源、地和专用信号，并非 68 个空闲 GPIO。
- `J1`、`J2` 使用标准库直立排母，**焊盘编号不是 Mini 的引脚映射**。当前视角方焊盘 1 在每组右上角，2 在其左侧。核对实物插接面、镜像、Pin 1、针脚截面和露针长度；若只有短焊脚，不能直接插排母。排母用于定位，频繁插拔 USB 时需要另设支撑。
- 按外设清单分配信号和供电。Mini `P2` 的 GPIO7/8 已用于屏幕 I²C（SDA/SCL），如需共用，先核对地址、总线上拉与电平。不得将不同电源直接并联。

## 屏幕安装

以[厂商尺寸图](https://docs.waveshare.com/4-DSI-TOUCH-A#dimensions)的背视图为准（长边水平，接口在左）：

- 屏幕外形 108.30 × 65.10 mm，不是 PCB 板框尺寸。外侧四孔中心距 100 × 56 mm，内侧四孔中心距 58 × 49 mm，均为 M2.5 螺纹孔。两组孔位不共中心，勿按同心矩形放置。
- 布局时留出左侧屏幕电源插头、排线弯曲和锁扣操作空间。按实物核对支撑高度、螺纹深度、核心板 USB 插拔空间和天线位置，再确定板框和开槽。
- 保留[现有接线](../docs/p4-revisions.md)：屏幕排线直连 EXT 的 `P2`（Display，与 Mini 的 `P2` 不是同一连接器），供电线接 EXT 的 `P30`（5V/GND）。
- 对照 [EXT STEP](https://cdn-static.spotpear.com/uploads/picture/learn/ESP32/ESP32-P4-MINI-A/esp32-p4-ext.step) 和实物检查紧固件及元件间隙，不假定 EXT 有可用的螺丝孔。

## 画板环境

从仓库根目录进入独立的 Nix shell（x86_64 Linux）。首次需要联网获取工具；R0 使用随编译器提供的标准库。

```sh
nix develop .#pcb
cd hardware
pcb build --offline -D warnings ESP32P4.zen
pcb layout --offline --check ESP32P4.zen

# 导出 1:1 试装纸样
mkdir -p build
kicad-cli pcb export pdf --layers Edge.Cuts,F.Cu,F.Silkscreen \
  --mode-single --scale 1 --no-property-popups --black-and-white \
  --output build/fit.pdf eda/ESP32P4.kicad_pcb
```

在桌面环境运行 `pcb layout ESP32P4.zen` 可同步布局并打开 KiCad。只想打开已有布局时用 `pcbnew eda/ESP32P4.kicad_pcb`。修改 `.zen` 后可用 `pcb fmt ESP32P4.zen` 格式化。

- `pcb` 直接运行 `flake.nix` 固定的 [Diode PCB](https://github.com/diodeinc/pcb) 编译器 `pcbc`，使用配套标准库，不用 `pcb toolchain` 管理版本。`pcb.toml` 中的 `0.4` 表示兼容系列。
- 单独运行 `pcb layout` 只同步 Zener 器件，不应用 `layout.toml`；机械布局请用上面的生成命令。
