# Pick 代码驱动测试设计

## 目标

Pick 的业务规则、会话过期、自动翻译资格和异步结果归属由可重复的代码测试完成。真实侧键、中文 IME、混合 DPI、第三方应用、Explorer 和跨应用焦点由实机交互验收完成，自动测试输出待验清单供后续统一处理。

本设计的长期边界记录在 [ADR 0003](adr/0003-pick-code-driven-test-seam.md)。术语见根目录 [GLOSSARY.md](../GLOSSARY.md)。

## 分层结构

| 层级 | 入口 | 覆盖内容 | 运行方式 |
| --- | --- | --- | --- |
| 页面规则 | `PickPage` reducer | 状态转换、会话失效、命令产生 | Rust 单元测试 |
| 翻译规则 | `pages/pick/translation.rs` | 资格判断、计划、票据和跳过原因 | Rust 单元测试 |
| 宿主路由 | `HostShell` 与 `AppPickCompatibility` | 事件路由、兼容层命令、结果消费 | hosted smoke |
| provider 接线 | `smoke.rs` loopback | HTTP 请求形状、请求次数、回包接线 | loopback smoke |
| 真实交互 | Windows 实机 | 侧键、IME、DPI、浏览器、Explorer、UU 远程 | 用户统一验收 |

## 模块边界

```text
rust/src/pages/pick/translation.rs
    PickTranslationInput
    PickTranslationTicket
    PickTranslationPlan
    TranslationDecision
    plan_automatic_pick_translation(...)

rust/src/pages/pick/mod.rs
    selection_revision
    publish_selection(...)
    begin_translation(...)
    publish_translation(ticket, ...)
    clear_translation(ticket)

rust/src/app.rs
    provider 适配
    worker 和取消
    选区来源复核
    焦点、窗口和 Win32 交互

rust/src/smoke.rs
    pick 场景
    loopback 请求计数
    测试回执
```

### 结果身份

每次接受新的 `PickSelectionModel` 都递增 `selection_revision`。自动翻译结果必须匹配以下三项：

```text
session + selection_revision + request_id
```

同一 Pick 会话中换选区、切窗、取消或配置失效时，旧结果进入零副作用路径。

## 确定性 provider

页面和会话测试使用进程内 fake provider。provider 记录请求并由测试显式释放结果：

```rust
let pending_id = provider.start(request);
page.change_selection(next_selection);
provider.complete(pending_id, Ok("旧译文"));
```

测试不依赖 sleep、随机延迟、真实网络、密钥或模型延迟。HTTP loopback 保留给协议和 provider 接线测试，并增加请求计数。

## 第一批场景

1. 当前会话读取成功
2. 空选区进入快捷菜单
3. 读取失败或部分读取
4. 旧读取回包被丢弃
5. 旧翻译回包被丢弃
6. 选区变化使旧翻译失效
7. 切窗或取消后不启动翻译
8. 合格选区只产生一次翻译请求
9. 翻译失败时普通动作仍可用
10. 同一结果不会被重复消费

每个场景断言会话、选区版本、请求身份、请求次数、启动次数、翻译状态、结果消费和旧回包副作用。

## 测试回执

回执写入 `target/qingdock-test/`：

```text
receipts.jsonl
manual-followups.json
```

回执字段如下：

```text
scenario
step
session
selection_revision
request_id
input_digest
decision
request_count
launch_count
translation_state
side_effects
passed
manual_followups
```

标准输出只显示摘要。失败时保存完整回执，必要时附带截图。

## 命令

```powershell
cargo test --locked --manifest-path rust/Cargo.toml pages::pick
cargo test --locked --manifest-path rust/Cargo.toml pick_translation

.\rust\target\release\qingdock.exe --smoke-test --scenario pick
.\rust\target\release\qingdock.exe --smoke-test --scenario pick-translation
.\rust\target\release\qingdock.exe --smoke-test --scenario pick-stale

.\tools\Test-QingDock.ps1 -Tier Fast
.\tools\Test-QingDock.ps1 -Tier Smoke -Scenario pick-translation
.\tools\Test-QingDock.ps1 -Tier Release
```

`--scenario` 只暴露稳定的 hosted smoke 场景。Rust 内部测试名称继续由 Cargo 管理。

## 实施顺序

1. 增加 `selection_revision` 和 `PickTranslationTicket`
2. 补齐 Pick reducer 和结果归属测试
3. 抽取 `TranslationPlan`、跳过原因和资格判断
4. 增加显式完成的 fake provider
5. 将 App 自动翻译流程接入 planner
6. 给 loopback 增加请求计数和 JSONL 回执
7. 增加 `--scenario` 和 `Test-QingDock.ps1`
8. 运行完整 Rust 测试与 hosted smoke
9. 生成实机待验清单，由用户统一完成真实交互验收

## 实机待验范围

- 物理侧键短按、长按、首击和窗外点击
- 中文 IME 组字
- 混合 DPI、多显示器和跨屏
- 真实 ChatGPT Web 正文
- Explorer 多标签和真实文件选择
- 其他浏览器、UU 远程和在线翻译凭据

这些项目由 `manual-followups.json` 列出，不改变自动测试退出码。
