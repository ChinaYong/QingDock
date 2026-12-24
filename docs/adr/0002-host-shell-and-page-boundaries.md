# 宿主壳与 Win32 页面边界

QingDock 的宿主前端继续使用 Rust、Win32、Direct2D 和 DirectWrite。目标结构把窗口编排、页面状态、平台适配和执行规则分开，页面使用无 HWND 的状态、类型化事件和语义渲染模型。

## 迁移期所有权

第一阶段仍由 `App` 作为 Win32 组合根，保留窗口句柄、同步安全护栏和未迁移工作流。`HostShell` 只拥有已迁移的 Home 页面状态，并负责 Home 事件到页面命令的路由。`AppHomeCompatibility` 是临时适配器，用于调用旧的 Win32 行为。它不得成为后续页面的默认模式。下一阶段开始前需要先移除 `std::mem::take(&mut self.shell)` 循环，并确定宿主壳与平台组合根的最终所有权。

## 页面与视图

`View` 是现有 Win32 视图标识，不等同于最终的 `HostPage` 清单。当前的九个视图按迁移目标暂作以下归类。

| 现有视图 | 迁移归属 |
| --- | --- |
| `Home` | Home 页面，第一阶段迁移 |
| `Pick` | Pick 页面，后续迁移 |
| `Answer`、`Quick` | 对话与快速结果工作流 |
| `Log`、`Translation` | 结果展示工作流 |
| `Plugins`、`Settings` | 管理页面 |
| `QuickWorkbench` | 快捷指令工作台 |

`QuestionWindow` 等独立顶层窗口仍由宿主生命周期管理，不把它们伪装成当前窗口的页面状态。每个后续页面切片需要单独写出状态、事件、渲染模型和兼容边界。

## 契约粒度与安全护栏

`PlatformEvent` 和 `HostEvent` 只表达宿主级生命周期、平台输入和异步身份。页面专属副作用使用页面本地命令，例如 `HomeCommand`，不把所有页面动作堆进一个全局枚举。异步命令与结果必须携带同一请求、会话或配置版本身份，页面更新前由宿主核对身份。

当前 Home 迁移使用 `HostContext` 为每个宿主会话分配 `SessionId`，为每次结果重建分配 `RequestId`。`HomeResults` 同时携带会话、请求和查询代次，三者任一不匹配都不得更新页面模型。

所有后台 Worker 通过带 `SessionId` 的 Bridge 消息进入 `App::workers`，宿主会话校验先于具体 Worker 分支执行。Worker 自身已有的动作、选区、配置或任务代次继续作为第二层请求校验。

`InputEpoch`、`ActionStamp`、`Consent` 一次性消费、IME 组字拦截以及 `WM_ACTIVATEAPP`、`WM_ENABLE` 的焦点校验属于同步安全护栏。它们在迁移期间继续由 `App` 和 Win32 平台层执行。把它们改成异步事件前必须有对应夹具和回归测试。

## 第一阶段范围与验收

本决定选择渐进迁移。第一阶段建立 `host`、`platform/win32`、`pages/home` 和 `rendering` 的边界，迁移 Home 的状态、输入转换、预览刷新和拖放兼容副作用。插件协议及 `Registry → host_candidates::plan → action_session/external_home` 纯逻辑链保持不变。

阶段完成需要满足以下条件。

- Home 状态不持有 HWND，原生句柄集中在 `HomeView`。
- Home 的最近项展开状态和查询代次只存在一份，并分别由页面事件更新。
- 页面命令路由测试覆盖查询重建、预览刷新和拖放兼容回调。
- `HomeResults` 携带查询代次，只有与当前 Home 状态相同的结果才能更新渲染模型。请求或会话身份仍需在异步工作流迁移时补齐。
- `HomeRenderModel` 的语义数据与 Win32 `ActionVisual` 投影关系有明确的过渡说明，不能把两套模型误称为同一事实源。
- `cargo test --locked --manifest-path rust/Cargo.toml` 通过，真实 GUI 验证单独记录。

## 考虑过的方案

- 继续扩展单体 `App`。迁移成本较低，但页面、平台和业务耦合会继续扩大。
- 引入 WebView、Tauri 或新的 UI 框架。会改变现有 Win32 交互和资源基线，也不能解决宿主状态与执行编排的归属问题。
- 只按绘制、事件和状态建立横向目录。文件位置会变化，但同一页面的修改仍需跨多个目录追踪。

## 结果

新增 Win32 页面主要修改对应的 `HostPage`、事件处理和视图适配器。迁移期间会保留兼容转发和少量重复胶水，页面边界与平台端口需要额外测试，`App` 的完全移除不属于第一阶段目标。

第一阶段的 `HomeRenderModel` 仍是文本语义模型。现有 Direct2D 路径继续从 `App.items` 投影为 `ActionVisual`，直到渲染适配器能够覆盖图标、标记、选择和布局信息。两者在此之前不得作为同一个数据源使用。

## 第二阶段切片：Pick 生命周期

第二阶段迁移超级面板的生命周期和语义输入状态。`PickPage` 持有当前会话、选区回执、候选动作摘要和自动翻译结果，并通过无 HWND 的 `PickPageEvent` 产生布局刷新、可见性检查、自动翻译启动和首击收起命令。`AppPickCompatibility` 负责把这些命令交给现有 Win32 工作流，并在执行前再次核对 `View::Pick` 与 `pick_session`。

这一切片的结构验收如下。

- 旧会话的定时器、翻译启动和首击事件在 reducer 层直接丢弃，不进入 Win32 兼容层。
- Pick 页面模型只表达会话和语义状态，`PickGrid`、`HWND`、焦点监视和实际 UIA／Shell 读取仍由 `App` 管理。读取请求的会话与请求号由页面状态记录并单次消费。
- HostShell 测试覆盖当前会话的命令路由及失效会话的零副作用路径。
- 候选动作的执行对象仍由兼容层按当前行映射，页面模型只保存候选摘要，避免把 `Action` 和原生句柄带入页面模块。

### 第二阶段切片：移除选区镜像

Pick 的文字、错误、对象和 Shell 类型集合已从 `App` 字段移除。生产路径通过 `PickPage` 的语义快照访问选区，外部动作、AI Anywhere、文件候选和布局判断共享同一来源。兼容层仍保留原生读取任务、焦点、窗口、PickGrid 和执行对象。合成 fixture 使用显式页面快照替换接口注入状态，不再写入宿主的重复选区字段。

页面展示的候选数量、空态判断和翻译卡片可见性也从 `PickRenderModel` 读取。`App` 仍保留候选到执行对象的原生行映射，以及翻译引擎、取消票据和来源复核所需的兼容状态。翻译正文和状态不再复制到兼容层的执行结构。

Pick 会话号现在只由 `PickPage` 模型保存。`App` 通过页面访问器取得当前会话，读取请求、焦点、PickGrid、动作代次和原生执行对象仍属于兼容层。会话失效继续先发送 `SessionInvalidated`，旧会话的读取、翻译、候选和首击命令会在页面 reducer 或兼容层入口被拒绝。

选区读取回包现在先由 `PickPage` 的会话与请求票据校验，只有页面成功消费单次票据后才会取出 `App` 的原生读取上下文。上下文仍保存来源窗口、焦点和取消句柄，用于 UIA／Shell 工作的撤销与焦点核对，不作为页面状态的第二份票据。
