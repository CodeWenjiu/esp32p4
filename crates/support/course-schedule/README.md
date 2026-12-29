# 课程调度核心

`no_std`、无堆，每个实例管理单个账号当天最多 `N` 个排期。[`service::Service<N>`](src/service.rs) 集成了 [原项目](https://github.com/CodeWenjiu/ucase_course_signin) 的登录、课表查询、校时和提交协议，应用提供已验证服务器身份的 HTTPS 传输、凭据、时钟和缓冲区。重启后先读服务端课表恢复状态。

## 运行服务

在网络会话外创建一个 `Service::<16>::new()`，更换账号时重新创建。每轮调用 `step(&mut transport, credentials, request, response, clock).await`。建议提供 2 KiB 请求缓冲和 32 KiB 响应缓冲。操作结束或取消时清空两块缓冲。时间闭包返回 `Option<Time>`，没有有效时间时不发请求。

- `Transport::exchange` 仅向固定的 `iclass.ucas.edu.cn:8181` 发送完整 HTTP/1.1 请求，返回完整的成功响应正文。不可自动跟随重定向或重放写入。实现 `exchange_before` 时将连接、请求和读取的总时长限制在传入的剩余秒数内。
- `Step::Wait(s)` 表示可以等待至多 `s` 秒，遇到时钟修正或租约变化时提前唤醒。其他结果可立即驱动下一轮。通过 `on_stage` 接收不含账号和令牌的阶段通知。断网、取消或租约变化时调用 `disconnect()`，恢复后先回查。
- 登录成功后原样保留非空的 `sessionId`，允许 ASCII 字母、数字及 `-._~+/=`。本地最多容纳 1024 字节，超限或含非法字符时拒绝整条会话。课表和签到请求都只发送实际长度，不补零、不截断。
- `service::check` 可以单独验证一次登录或时间查询。`service::check_schedule` 登录后只读一次指定日期的课表，验证会话和课表格式。两者均不保留会话，不启动调度器。
- 普通断线保留有效会话，认证过期时重新登录。登录请求至少间隔 60 秒，明确拒绝或登录回包异常后等待 15 分钟。提交前重新读取服务器毫秒时间，沿用原客户端的 3 秒偏移。仅当修正后的服务器时间和本地时间都落在同一课程窗口内、日期一致且相差不超过 120 秒时才会发出提交请求。修正后仍差 1–3 秒才开课时，等窗口打开再校时。
- 只有 `STATUS="0"` 且 `result.stuSignStatus="1"` 才确认提交。提交结果不明时先回查，避免因丢失回包而直接重发。测试使用合成凭据和模拟传输，不访问学校服务。

## 时间与课表

- `service.courses(now)` 按服务端顺序返回当日课程、课程名、教师和实时调度状态。同一天查询失败时保留最近一次成功的课表，跨日后隐藏旧行。用 `service.last_refresh()` 的 `day()` 和 `second()` 判断最近的成功查询时间，只有成功查询过当天且列表为空时才能显示“今日无课”。
- [显示字段](src/service/display.rs)仅在排期校验通过后读取。课程名和教师分别最多保留 96、48 个 UTF-8 字节，按字符边界截断。缺失或无效的文字用空串表示，不影响调度。课程名和教师仅供本机显示，不写入诊断日志。
- `Time::new(day, second, uptime_s)` 的前两项对应 Mini 的 `Clock::local`，分别为 UTC+8 本地日期距 1970-01-01 的天数和当天零点起的秒数。超时与重试用单调运行秒数 `uptime_s`。时钟未同步或已失效时暂停调度。`parse_day` 和 `format_day` 在日序与 `yyyyMMdd` 之间转换。
- 原项目解码出的 `id`、`classBeginTime`、`classEndTime`、`signStatus` 可依次传给 `Course::from_fields(day, ...)`。仅当服务端或应用策略明确允许时，才用上下课时间作为签到窗口。窗口包含起点、不含终点，时间格式为 `yyyy-MM-dd HH:mm:ss`，不自动提前。
- 排期 ID 须为无前导零的十进制 `u32`。状态 `1` 表示已确认，`0` 表示未签，其余值等待回查。解析失败时整批报错，避免丢掉个别课程或把失败当作空课表。

## 单独使用调度器

1. 将调度器保留在网络会话外。调用 `poll(now)`，按 `WaitSeconds` 安排唤醒，或执行 `Start(request)` 给出的单个动作。启动、跨日和断线恢复后先 `Refresh`，正常每小时刷新一次。
2. 用 `finish(now, request, response)` 交回原请求及结果。刷新成功传完整的 `Schedule`。仅在窗口内收到 `Submit(id)` 时才考虑提交，明确成功传 `Confirmed`，读取失败或确定未生效传 `Retry`，结果不明传 `Unknown` 并先回查。
3. 对于原项目接口的完整 HTTP 成功响应体，可直接调用 `finish_json(now, request, body)`，无需再调 `finish`。课表要求 `STATUS="0"` 和完整的 `result` 数组，或 `STATUS="2"` 明确表示当天无课。解析或业务状态错误会返回错误并安排重试或回查。解码限制为 6 层嵌套，直接借用关键字符串，超过容量时拒绝整批课表。
4. 请求超时为 30 秒，重试间隔为 60 秒。应用负责唤醒并取消超时的 I/O，断网时调用 `disconnect(now)`。过期回调会被拒绝。界面可用 `status(now, id)` 查询状态。

在仓库根目录加载 Nix 开发环境后运行离线验证。

```sh
cargo test --locked -p course-schedule --target host-tuple
cargo build --locked -p course-schedule
cargo test --locked -p firmware-spotpear-mini --target host-tuple --lib --tests clock::
```
