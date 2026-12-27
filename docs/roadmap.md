# QingDock 路线图与实现现状

**当前优先完成主程序。** 同一个 Windows 候选版本通过[功能清单](implementation-plan.md#主程序功能清单)和 [v08 UI/UX 验收](implementation-plan.md#v08-uiux-验收清单)后，再恢复快捷指令、AI Anywhere 的体验完善及新插件开发。主程序阶段保留现有插件入口，优先修复严重回归，用现有通用测试包验证插件接入和运行。UU 远程仍是独立兼容目标。开发顺序见[实施计划](implementation-plan.md)。

## 当前基线

T1、T2 和 O1 的前次复核基线为 `23600d1`。本地基线 `2a10b17` 补了 v07 设置、结果菜单和主程序翻译连接，之后增加了超级面板自动翻译。下文保留早期托管 Windows 证据的提交范围。[Cargo 版本](../rust/Cargo.toml)仍为 `0.8.0-alpha.19`，试用时用包内短 SHA 区分构建。

### T4/P4 当前进度

本轮已完成 smoke 前置故障修复、确定性自动层全绿修复与回归。`host_foreground` 通过测试入口的前台授权解决，ordinary Anywhere 的 `panel_ready` 路径已能完成面板同帧重开与模型 admission，快捷指令 fixture 已覆盖成功、失败、两种入口和两种布局；另修复了首次打开 Pick 列表首行滚出与独立窗回主窗前台丢失两处 Win32 生产缺陷，并同步更新 v08 对应夹具。`cargo fmt --check`、Release build、398 个 Rust 测试和 `tools/test_verify_portable.py`（6/6）均通过。

ChatGPT Web 输入框、Tabbit Chromium 正文合成页和记事本输入框均已完成一次真实取词闭环。三处都能取得完整英文选区并在本地回环连接展示 `你好，世界`。选区变更会更新请求，空选区回到快捷菜单，切换窗口后旧面板收起。CUA 不能读取当前自绘 Win32 面板的 AX 树，因此面板结果以屏幕截图和回环请求记录核对。物理侧键、真实 ChatGPT 正文、其他引擎及硬件相关行为仍待验收。当前 smoke 通过 `--smoke-test`、`--smoke-desktop` 和 `--smoke-manual` 分为三层，退出码只反映确定性自动层。本机 Release 确定性自动层（`--smoke-test`）现已全部通过（`EXIT=0`），但本次桌面层（`--smoke-desktop`）的自动翻译回执为 `excluded=false captured=false ... loopback=first_accept/pending`，桌面捕获链路仍未闭环，不能替代 P4 实机验收。

Pick 自动翻译的页面层现在以 `session + selection_revision + request_id` 标识请求。新选区清除旧译文，晚到或重复回包在页面边界被拒绝。资格规划器使用纯 Rust 规则验证自动翻译输入，provider、焦点复核和真实第三方交互仍保留在 App 适配层。

| 用户能做什么 | 代码已有的能力 | 还差什么 |
| --- | --- | --- |
| 搜索并打开目标 · L1/L3 | 开始菜单和[本地启动](../rust/src/local_launch.rs)，名称、缩写、拼音、双拼，[固定与最近使用](../rust/src/launcher_history.rs)，列表和聚合，收起后续搜 | 实机核对干净配置下的启动、中文输入、同名目标、跨屏重唤和搜索响应 |
| 就地处理内容 · P1–P4/O1 | [前台取词](../rust/src/native.rs) 已增加 IA2 服务接口优先查询和兼容回退，smoke 的前台、面板和重开路径已回归。[Explorer 活动视图](../rust/src/explorer_selection.rs)、[整组选项](../rust/src/host_candidates.rs)和[首页粘贴](../rust/src/host_clipboard.rs)保持既有边界 | ChatGPT Web 输入框、Chromium 正文合成页和记事本均已完成一次真实选区捕获。物理首击、真实 ChatGPT 正文、窗外点击、切窗晚回包和真实 Explorer 标签交给后续实机验收 |
| 内置翻译 | 已有首页 `>fy`、面板手动翻译、[主程序连接与译向设置](../rust/src/settings_ui.rs)，以及依据有效选区展示的自动翻译条。三类来源均通过本地回环连接得到 `你好，世界`，选区变更请求也已核对 | **仍需用户环境验收。** 在线机翻需要授权凭据，离线引擎需要语言包，物理侧键和真实 ChatGPT 正文需要用户设备操作。远程外发授权绑定到具体连接。[通过条件](implementation-plan.md#超级面板自动翻译验收) |
| 界面、自定义与状态恢复 · v08 | 已有浅深主题、原生列表／聚合、字体设置、本地启动与结果菜单 | **按 Win32 基线推进 v08。** 验首页、超级面板和主页内设置的入口、布局和反馈。补齐或验证字体更换、图标和窗口尺寸自定义及重启记忆。[逐项验收](implementation-plan.md#v08-uiux-验收清单) |
| 快捷指令 · L4/Q1 | [首页用法提示](../rust/src/app.rs)显示选中指令的输入范围与确认策略，另有[设置试匹配](../rust/src/settings_ui.rs)、[工作台](../rust/src/quick_workbench.rs)和[输出](../rust/src/quick_output.rs) | T1 和已实现的[草稿样本试运行](plugins/quick-commands-spec.md#文字样本试运行)待插件阶段做实机验收 |
| AI Anywhere · A1/M1 | [设置试配](../rust/src/settings_ui.rs)可在保存前检查双入口、实际传入范围、模式和目标。已有[文字预设](../rust/src/anywhere_integration.rs)、[独立草稿窗口](../rust/src/anywhere_question_window.rs)、直发和图文路径 | T2 待插件阶段验实机输入、选区和同机性能，真实连接单列 |
| UU 远程划词 · P5 | [现有取词](architecture.md#本机与远程窗口的取词边界)依赖本机前台来源。没有专门的跨机取词通道 | 独立兼容目标，待实测。以本机取得远端本次完整选区为通过条件，手动复制另记 |
| 安装和使用工具 · L2/M1/E1/E2 | [v1 清单及匹配](../rust/src/plugins.rs)、[目录检查](../rust/src/plugin_preflight.rs)、[导入](../rust/src/plugin_import.rs)、默认停用、入口可见性、刷新、确认、Process 输出和 Window 独立开窗 | 主程序阶段用[通用测试包](../tools/fixtures/external-v1/)验证完整宿主流程。随包[网址示例](../rust/assets/sample/url-inspect/plugin.json)另走专用分支。日用工具的独立分发在插件阶段验证 |
| 保持轻快、可退回 · UX/PERF | [图标缓存](../rust/src/app_icons.rs)、后台索引、[只读采样](../tools/Measure-Launcher.ps1)、原生滚动夹具和[便携包校验](../tools/verify-portable.py) | 缺同机基线、与 uTools 的等价任务对照、候选包实机升级和退回。没有得出更快或更省的结论 |

**P5 的需求来源**　用户曾通过 UU 远程在远端划词，由本机 uTools 超级面板识别，后来感觉该能力失效。是否曾依赖预先复制、受哪个版本或设置影响均未核实。以这条操作路径定义目标，不预设竞品的实现或变更原因。

### 哪些有证据

- **代码与测试。** [候选测试](../rust/src/host_candidates.rs)覆盖跨入口身份、整组筛选和无选凭据，[授权测试](../rust/src/action_session.rs)覆盖输入、目录代次及单次消费。H1–H3 覆盖已有路径，`App` 仍有专用分支。
- **托管 Windows。** 早期 [Windows #556 构建日志](https://github.com/ChinaYong/QingDock/actions/runs/50375297279/job/155412522137)记录常规测试 327 通过、0 失败、2 忽略。其中外部 Window 用例另跑 1 项通过，真实 Explorer 用例未跑。原生夹具覆盖 Home 重唤、独立工作台获焦后浮窗收起、部分选区拒绝、通用 v1 五次载荷核对、取消和失焦拒绝、入口隐藏和停用。回环请求、托盘采样、ZIP 解包校验通过。[该次运行](https://github.com/ChinaYong/QingDock/actions/runs/50375297279)跳过发布。
- **两条托管证据的范围。** [#555 · `b39b6d7a`](https://github.com/ChinaYong/QingDock/actions/runs/50365367199/job/155377954305)：Home 切到快捷指令工作台后收起，重唤恢复查询和选中项；Pick 切到 Anywhere 编辑窗口后收起，不执行、不发送。[#557 · `2ee7552e`](https://github.com/ChinaYong/QingDock/actions/runs/50467092612/job/155719573390)：剪贴板回退开、关两种配置下，原生选区未经确认只提示重选，无快捷菜单或手动恢复入口。这两项都不能代验实机、切窗后的选区晚回包或旧确认失效。
- **T1、T2 与 O1。** [后续插件阶段](implementation-plan.md#主程序通过后恢复插件开发)保留 T1、T2 的早期托管验证。O1 的[托管 Windows #568](https://github.com/ChinaYong/QingDock/actions/runs/50487180470)在 `481eafb` 核对了损坏文件组拒收并保留首页状态、无执行，以及合法文件组重试恢复。真实 Explorer 来源仍需单独验证。
- **实机。** 上表待验证项没有对应本基线的通过记录。尤其要区分“确认框失焦后拒绝运行”与“捕获还没返回就切走”。后者的实验夹具[已撤回](https://github.com/ChinaYong/QingDock/commit/e557722078ec07c5ec7ccac60f0bdf6d491de890)，P2 仍待验证，不能从撤回推断产品发生了故障。

## 从预览到可日用

| 里程碑 | 用户能得到的交付物 | 完成条件 |
| --- | --- | --- |
| 主程序功能完整 | 从托盘和热键进入，搜索并启动目标，在本机原地处理文字、路径和图片，能完成设置、手动及自动翻译、插件管理和升级退回 | [功能清单](implementation-plan.md#主程序功能清单)实机通过。核心流程可在两款内置插件停用时使用，宿主调度用现有 v1 测试包验证 |
| 主程序 UI/UX 基本对齐 v08 | 首页、超级面板和主页内设置的布局、入口和状态反馈对齐 v08。字体可更换，结果图标与窗口尺寸可调且记忆 | [UI/UX 清单](implementation-plan.md#v08-uiux-验收清单)以键鼠、浅深主题、中文 IME 和混合 DPI 走查。记录原生控件差异与同机性能基线 |
| 主程序候选可交付 | 同一提交的可校验便携包、功能与 UI/UX 验收结果、升级退回说明 | 同一候选版本通过前两项后才恢复插件开发。发布另行授权 |
| 两个优先插件可日用 | 自定义命令和 AI 预设配置一次，从首页与超级面板复用，附同机测量记录 | 主程序候选通过后续做 T1、T2 和快捷指令样本试运行。确认执行与结果归属正确，草稿与发送清楚可辨 |
| 独立包可分发 | 作者能按公开 v1 交付有实际用途的独立工具 | 插件阶段以实际独立包走通检查、安装、启用、运行、隐藏、刷新和停用 |
| UU 远程兼容 | 在指定远程环境由本机面板处理远端本次选区 | P5 独立验收，只声明实机通过的客户端和设置组合 |

阶段结论或覆盖范围变化时更新本页，逐次修复留在提交和测试中。[产品范围](requirements.md) · [技术边界](architecture.md) · [历史记录](archive/README.md)
