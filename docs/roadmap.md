# QingDock 路线图与实现现状

**当前优先补齐 AI Anywhere 和快捷命令两个内置插件的日用体验。** 搜索框通过命令和预设扩展，基座提供输入、匹配、预览和调度。两者都能在同一宿主中使用各自的工作窗口。独立安装的外部插件继续走 v1。开发顺序只看[实施计划](implementation-plan.md)。

## 当前基线

整表基线为 [`b39b6d7a`](https://github.com/ChinaYong/QingDock/commit/b39b6d7a910d7e4c318169b481b87523952056e8)，T1、T2 和 Home 文件粘贴按[后续实施证据](implementation-plan.md)更新。试用时按短 SHA 区分，不把下表整份套到下载包上。[v07 原型](design/README.md)的资产已入库，不代表原生功能同步落地。

| 用户能做什么 | 代码已有的能力 | 还差什么 |
| --- | --- | --- |
| 搜索并打开目标 · L1/L3 | 开始菜单和[本地启动](../rust/src/local_launch.rs)，名称、缩写、拼音、双拼，[固定与最近使用](../rust/src/launcher_history.rs)，列表和聚合，收起后续搜 | 实机核对干净配置下的启动、中文输入、同名目标、跨屏重唤和搜索响应 |
| 快捷命令 · L4/Q1 | 界面名「快捷指令」。已有[关键字、网址和正则匹配](../rust/src/plugins.rs)、[设置试配](../rust/src/settings_ui.rs)、[工作台](../rust/src/quick_workbench.rs)和[输出](../rust/src/quick_output.rs)。默认有 `echo` 示例 | 主页有用法和传入摘要，默认及自定义指令已在托管 Windows 验证。实机输入法、布局和同机性能待验 |
| AI Anywhere · A1/M1 | 已有[文字预设](../rust/src/anywhere_integration.rs)、[独立草稿窗口](../rust/src/anywhere_question_window.rs)、直发、翻译和图文路径。直发已可提示目标 | 保存前可本地试配两入口；同一已保存预设的双入口、草稿零请求及显式回环发送已在托管 Windows 验证。真实模型与实机待验 |
| 就地处理内容 · P1–P4/O1 | [前台取词](../rust/src/native.rs)、[Explorer 活动视图](../rust/src/explorer_selection.rs)、[整组选项](../rust/src/host_candidates.rs)，侧键与热键，复制文字和路径。Home 支持显式粘贴；读不全的文件列表不回退为图文，合法列表可重试。已有离线文本和图片处理 | 区分记事本、Tabbit 普通页和 ChatGPT 正文／编辑区。真实 Explorer 标签、物理首击、切窗时晚回包和图像返回分项验证 |
| UU 远程划词 · P5 | [现有取词](architecture.md#本机与远程窗口的取词边界)依赖本机前台来源。没有专门的跨机取词通道 | 待实测。目标是在 UU 远程里选中另一台电脑上的文字，直接唤出本机轻坞处理。手动复制另记 |
| 安装和使用工具 · L2/M1/E1/E2 | [v1 清单及匹配](../rust/src/plugins.rs)、[目录检查](../rust/src/plugin_preflight.rs)、[导入](../rust/src/plugin_import.rs)、默认停用、入口可见性、刷新、确认、Process 输出和 Window 独立开窗 | 随包只有一个[网址示例](../rust/assets/sample/url-inspect/plugin.json)，它有专用分支。[通用测试包](../tools/fixtures/external-v1/)用于回归。还需用日用工具检验作者接入、用户安装和停用全过程 |
| 保持轻快、可退回 · UX/PERF | [图标缓存](../rust/src/app_icons.rs)、后台索引、[只读采样](../tools/Measure-Launcher.ps1)、原生滚动夹具和[便携包校验](../tools/verify-portable.py) | 缺同机基线、与 uTools 的等价任务对照、候选包实机升级和退回。没有得出更快或更省的结论 |

**P5 的需求来源**　用户曾通过 UU 远程在远端划词，由本机 uTools 超级面板识别，后来感觉该能力失效。是否曾依赖预先复制、受哪个版本或设置影响均未核实。以这条操作路径定义目标，不预设竞品的实现或变更原因。

### 哪些有证据

- **代码与测试。** [候选测试](../rust/src/host_candidates.rs)覆盖跨入口身份、整组筛选和无选凭据，[授权测试](../rust/src/action_session.rs)覆盖输入、目录代次及单次消费。H1–H3 覆盖已有路径，`App` 仍有专用分支。
- **托管 Windows。** 同一提交的 [Windows #556 构建日志](https://github.com/ChinaYong/QingDock/actions/runs/50375297279/job/155412522137)记录常规测试 327 通过、0 失败、2 忽略。其中外部 Window 用例另跑 1 项通过，真实 Explorer 用例未跑。原生夹具覆盖 Home 重唤、独立工作台获焦后浮窗收起、部分选区拒绝、通用 v1 五次载荷核对、取消和失焦拒绝、入口隐藏和停用。回环请求、托盘采样、ZIP 解包校验通过。[本次运行](https://github.com/ChinaYong/QingDock/actions/runs/50375297279)跳过发布。
- **两条托管证据的范围。** [#555 · `b39b6d7a`](https://github.com/ChinaYong/QingDock/actions/runs/50365367199/job/155377954305)：Home 切到快捷指令工作台后收起，重唤恢复查询和选中项；Pick 切到 Anywhere 编辑窗口后收起，不执行、不发送。[#557 · `2ee7552e`](https://github.com/ChinaYong/QingDock/actions/runs/50467092612/job/155719573390)：剪贴板回退开、关两种配置下，原生选区未经确认只提示重选，无快捷菜单或手动恢复入口。这两项都不能代验实机、切窗后的选区晚回包或旧确认失效。
- **实机。** 上表待验证项没有对应本基线的通过记录。尤其要区分“确认框失焦后拒绝运行”与“捕获还没返回就切走”。后者的实验夹具[已撤回](https://github.com/ChinaYong/QingDock/commit/e557722078ec07c5ec7ccac60f0bdf6d491de890)，P2 仍待验证，不能从撤回推断产品发生了故障。

## 从预览到可日用

| 里程碑 | 用户能得到的交付物 | 完成条件 |
| --- | --- | --- |
| 基座可复用 | 同一宿主处理 Home 和 Pick，按需调用内置或外部动作 | 已有 H1–H3 的限定范围证据。后续随改动回归相关用例，不再从头立项 |
| 两个优先插件可日用 | 自定义命令和 AI 预设都能配置一次，从首页与超级面板复用，附同机测量记录 | 换一条命令不改宿主。预设的草稿和发送区别明确。预览零执行，未授权或已失效的输入不外发 |
| 独立包可分发 | 作者能按公开 v1 交付有实际用途的独立工具 | 清单检查、安装、启用、运行及停用在真实包上走通。两款内置插件的独立窗口不算独立包证据 |
| 扩展划词覆盖 | 本地应用、网页和指定远程环境分别列明可用范围 | P1–P5 逐项记录直接取词、不可读或需额外操作。缺少具体环境只影响对应的支持结论 |
| 主力工作可替换 | 搜目标、原地处理选区、配置并复用工具，离线启动无需模型 | 按[用例](workflow-acceptance.md)列出实机通过范围和仍失败的环境。按[质量协议](quality.md)给出任务成功率、步骤、响应和资源数据，分别判断是否满足日用 |
| 候选可交付 | 同一提交的可校验便携包、升级退回办法和已知限制 | 复验核心工作、兼容及退回。授权发布单独决定，普通构建不发版 |

这些里程碑描述交付结果。实机取证、性能测量和独立插件实现可以分别推进。阶段结论或覆盖范围变化时才更新本页，逐次修复留在提交和测试中。[产品范围](requirements.md) · [技术边界](architecture.md) · [历史记录](archive/README.md)
