# Pick 的代码驱动测试 seam

Pick 的业务规则、会话过期和自动翻译竞态需要在代码测试中快速、确定性地验证，真实侧键、IME、DPI、第三方应用和跨应用焦点仍由实机交互验收负责。我们在 `pages/pick/translation.rs` 建立无 HWND 的自动翻译计划与 `PickTranslationTicket`，由 `App` 保留 provider、线程、焦点复核和 Win32 适配，并使用进程内可控 fake provider 测试状态转换，使用现有 HTTP loopback 测试协议接线。

## 约束

- 页面测试从 `PickPage` reducer 进入，宿主测试从 `HostShell` 事件路由进入。
- 选区每次被接受时递增 `selection_revision`。翻译结果必须同时匹配 `session`、`selection_revision` 和 `request_id`。
- fake provider 通过 `start(request) -> pending_id` 和显式 `complete(pending_id, result)` 控制异步时序，不使用 sleep 或随机延迟。
- hosted smoke 支持稳定场景 ID，例如 `pick`、`pick-translation` 和 `pick-stale`。Rust 单测不暴露为命令行协议。
- 测试回执统一写入 `target/qingdock-test/`。标准输出只显示摘要，失败时再保留完整回执和截图。
- 自动测试输出 `manual-followups.json`，列出实机交互待验项目，但不因这些项目未完成而失败。

## 结果

测试可以直接断言翻译资格、请求次数、启动次数、会话归属、结果消费、翻译区状态和旧回包的零副作用。provider、线程、Win32 焦点和真实第三方应用仍有独立的适配层，代码测试不会被网络凭据、模型延迟或桌面状态拖慢。

## 考虑过的方案

- 继续从完整 `App` smoke 验证所有规则，定位慢且难以稳定复现竞态。
- 将所有翻译工作迁入 `PickPage`，会把 provider、线程和平台复核带入无 HWND 页面，扩大迁移范围。
- 让所有测试走 HTTP loopback，协议证据较强，但页面和会话单测仍然受序列化和线程成本影响。
