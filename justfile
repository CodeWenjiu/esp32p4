set positional-arguments

host_libs := '--locked --target host-tuple -p bluetooth -p board -p board-core -p coprocessor -p course-schedule -p demo-ui -p display -p firmware-common -p firmware-coprocessor -p firmware-spotpear-mini -p led -p network -p p4-graphics -p p4-runtime -p p4-system -p p4-tls -p p4-v1 -p panel-profiles -p power-management -p ram-hot -p settings -p slint-backend -p slint-window -p touch -p wireless'
firmware := '--locked --workspace --exclude p4 --exclude pcb-bridge'
host_tools := '--locked --target host-tuple -p p4 -p pcb-bridge'

[private]
_default:
    @just --list

# 板型、镜像和设备操作；不带参数时列出子命令
[no-cd]
p4 command='--help' *args:
    @cargo run --quiet --release --locked -p p4 --target host-tuple -- "$@"

# 用 KiCad 打开 ESP32-P4 Mini 屏幕背板，不同步布局
pcb:
    @nix develop .#pcb -c pcbnew hardware/eda/ESP32P4.kicad_pcb

# 从 Zener 和几何描述生成 KiCad 试装副本（不覆盖原板）
pcb-kicad:
    @nix develop .#pcb -c python3 -B hardware/generate.py kicad

# 生成嘉立创 EDA 专业版扩展及其板数据
pcb-jlc:
    @nix develop .#pcb -c python3 -B hardware/generate.py jlc

# 比对现有板、生成板及嘉立创扩展绘图指令，运行 DRC
pcb-check:
    @nix develop .#pcb -c python3 -B hardware/generate.py check

# 构建裸机工作区及示例
build:
    cargo build {{ firmware }} --lib --bins --examples

# 构建发布版固件、示例和主机工具
release:
    cargo build {{ firmware }} --release --bins --examples
    cargo build --release {{ host_tools }}

# 格式化 Rust 源码和 justfile
fmt:
    just --fmt
    cargo fmt --all

# 主机测试，可追加测试过滤条件
test *args:
    cargo test {{ host_libs }} --lib --tests "$@"
    cargo test {{ host_tools }} "$@"

# 检查裸机及主机代码，警告视作错误
lint:
    cargo clippy {{ firmware }} --bins --lib --examples -- -D warnings
    cargo clippy {{ host_libs }} --lib --tests -- -D warnings
    cargo clippy {{ host_tools }} --all-targets -- -D warnings

# 完整本地验证，不访问设备
check: _format build release test lint

[private]
_format:
    just --fmt --check
    cargo fmt --all -- --check
