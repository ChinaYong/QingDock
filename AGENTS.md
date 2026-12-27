# QingDock 开工规则

目标是轻量、高性能的 Windows uTools 替代品。Rust + Win32 主程序提供基座，插件按需扩展。优先做出一个用户能试的结果。

## 选择任务

1. 新的代码修改任务先运行 `git status --short --branch`。工作区干净时执行 `git pull --ff-only`，成功后再修改。未提交改动、分支分叉或拉取失败时先报告，保留现场。
2. 用户点名的工作优先。只说「继续」时，从[实施计划的当前队列](docs/implementation-plan.md#当前队列)选第一项可交付的工作。查[主线现状](docs/roadmap.md)、相关代码、测试和近期提交，已有实现直接复用。逐项完成度和缺口查[功能矩阵](docs/feature-matrix.md)。历史清单和单次 CI 结果不决定下一项。
3. 开工读[架构分工](docs/architecture.md#新需求放在哪里)和[验收契约](docs/workflow-acceptance.md)相关用例，简述目标、非目标与验收编号。改用户行为看[需求](docs/requirements.md)，做插件看[v1 协议](docs/plugin-api.md)，改视觉看[设计](DESIGN.md)，测性能看[质量协议](docs/quality.md)。按需读对应章节。

AI 任务的读取顺序、任务卡、证据分层和交接格式见[AI 开发接手与交接](docs/agent-workflow.md)。它是流程入口，不替代产品规则和验收条件。

## 实现与停止条件

- 一次完成一条用户工作流。搜索框扩展先看快捷命令（界面名「快捷指令」）的规则和 AI Anywhere 的预设。需要独立分发且公开 v1 能满足的工具按包交付，避免为单条命令或插件 ID 增加宿主分支。保留既有验收边界，独立功能扩张、协议或框架变化按[架构决策条件](docs/architecture.md#目标结构与演进条件)和授权执行。
- Home 和 Pick 复用 `Registry` 和 `host_candidates::plan`（H1）。区分发现、预览、执行、界面和管理。参考 uTools 的操作体验并独立实现，不兼容其插件包。
- 查询、预览、刷新和启用不执行第三方程序、不上传选区。执行前复核目标和本次输入。密钥不得进入配置导出、日志或 CI。测试只用合成数据或明确获准的范围。
- 业务规则优先用 Rust 测试。修改搜索、插件加载或取词时，同步按[质量协议](docs/quality.md#随功能开发测什么)记录相关成本。Win32 焦点、IME、DPI、UIA 或打包按需参考 [windows-native](https://github.com/Destro01400/windows-native)，布局和状态按需参考 [better-design](https://github.com/Moddingflow/better-design)。两者仅供评审参考，默认不安装、不加载无关 Skill。
- 达到本项交付条件就收尾。没有复现的相邻问题、通用重构和新测试框架不自动加入。缺实机就注明哪一步待验，继续不依赖它的部分。没有新环境、失败样本或相关变更时，跳过已实现的待验项。发现错对象、误执行、误发或丢数据时优先处理相关路径，保留失败证据。

## 验证与交接

- 先验证 `cargo test --locked --manifest-path rust/Cargo.toml`，独立插件另跑自身测试。仅在获准范围运行 Windows CI。区分纯 Rust、托管 Windows、真实交互。物理鼠标、跨应用划词、Explorer、DPI 和同机性能未实测就写未验证。
- 用户可见改动由非作者从实际入口独立审查；同一问题连续两次尝试仍无新证据，就记录阻塞、恢复条件，继续不依赖它的任务。误执行、错对象、误发或丢数据未解决时，不验收受影响的路径。
- 汇报变更、验证结果、遗留问题。任务状态变化才更新实施计划对应行，阶段结论变化才改路线图。无需反复改写全部文档。
- 提交可回退，不强推。推送、合并、打标签和发布均需明确授权。

## Agent skills

### Issue tracker

任务和缺陷在 `ChinaYong/QingDock` 的 GitHub Issues 跟踪。见 [任务跟踪](docs/agents/issue-tracker.md)。

### Triage labels

使用工程技能的五个默认分诊标签。见 [标签映射](docs/agents/triage-labels.md)。

### Domain docs

采用单一领域（single-context）布局。见 [领域文档](docs/agents/domain.md)。
