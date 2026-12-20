# QingDock 实施计划

**首批优先做快捷命令和 AI Anywhere。** 搜索框通过插件扩展，开发时同步测响应和占用。两者已有内置实现，快捷命令在当前界面叫「快捷指令」。以下先排快捷命令，以便直接改善搜索框。两项同等优先，可以分别交付。

这里统一维护开发顺序。[路线图](roadmap.md)记录已有能力和证据，[验收用例](workflow-acceptance.md)定义通过条件。用户指定的工作优先。只说「继续」时，选第一条还缺交付物且当前能做的任务。

T1 的主页用法提示、T2 的预设试配是首批可试成果，不等于两个插件已可作为主力。完整范围和验收见[快捷命令规格](plugins/quick-commands-spec.md)、[AI Anywhere 规格](plugins/anywhere-spec.md)；[功能矩阵](feature-matrix.md)逐项区分已实现、已验收和已知问题。矩阵里的优先级说明重要性，当前实施顺序以此处队列为准。

## 当前队列

| 任务与状态 | 交给用户的结果 | 开工依据 | 怎样结束 |
| --- | --- | --- | --- |
| **T1 · 快捷命令，已合入** | 在首页找到命令，知道怎样输入、会传入什么，运行后可复制结果 | 托管 Windows 已验两条不同配置 | L1/L4/Q1/H1。实机输入法、布局和同机性能待测 |
| **T2 · AI Anywhere，已合入** | 配置一个文字预设，保存前可检查两个入口怎样使用，保存后能从两端提问 | 托管 Windows 已验本地试配和同一已保存预设的双入口 | A1/M1/E2。实机输入法、布局和同机性能待测 |
| **T3 · UU 远程，待实测** | 在远程电脑划词，本机呼出超级面板并处理原文 | 有获准的 UU 远程会话即可测，独立于 T1/T2 | P5 记录可用组合或阻塞点。只有本机取得远端本次选区才算支持 |
| **T4 · 已有实现，分项待验** | 用户从干净配置开始，能完成自己最常做的操作 | 下方每行可单独验，先做有反馈或能复现的一行 | 可完成、可取消，重开后仍可用。已通过的路径只回归受影响部分 |
| **T5 · 待候选版本** | 用同一提交的 ZIP 验证安装、升级、退回和限制 | 有要交付的候选版本时执行 | 交付核验记录和限制说明。发布另需明确授权 |

**怎样避免卡住**　例如 T1 已实现、缺中文输入法实测，就把该行改为「已实现，待 IME 实测」，下一次从 T2 开始。有新环境、失败样本或改到相关代码时再回到待验项。发现误执行、误发、错对象或数据丢失时，优先修复受影响的路径。

**v07 对齐的入队规则。** [最终原型](design/README.md)用于对照一条要交付的原生用户流程。先查[当前实现和证据](feature-matrix.md)，再选对应[验收用例](workflow-acceptance.md)。[待决功能](../DESIGN.md#v07-对齐与待决范围)不因原型可点击就加入当前优先级；先明确边界和授权，不用 CSS 或浏览器弹窗替代 Win32 行为。

## v07 交付记录

以下已合入主线。托管 Windows、规则测试与实机分开记；不据此判定相邻流程已验收。

- **本地文档和独立布局**（`f111db2`，[#571](https://github.com/ChinaYong/QingDock/actions/runs/50517732716)、[#572](https://github.com/ChinaYong/QingDock/actions/runs/50518496152)）：Home 和 Pick 支持单个 TXT/MD 离线只读预览，显式复制正文；Home 返回恢复原搜索，Pick 关闭后下次重新取选区。原生烟测核对 Home 正文复制与返回，以及「外观与搜索」分别设置两处布局、面板就地切换、保留搜索目标；不代替真实 Explorer。
- **独立对话临时换模型**（`4f82211`，[#573](https://github.com/ChinaYong/QingDock/actions/runs/50519199880)、[#574](https://github.com/ChinaYong/QingDock/actions/runs/50519838419)）：搜索连接和模型，键盘选中只影响本次对话；取消或选择不发请求，不改已保存的预设。
- **编辑预设时搜索模型**（`1967db3`，[#575](https://github.com/ChinaYong/QingDock/actions/runs/50520193768)、[#576](https://github.com/ChinaYong/QingDock/actions/runs/50521076237)）：选择只改草稿，换目标清除原目标的附件允许项；取消不改绑定、不发送。另验显式保存和重开后的绑定。
- **本地启动选择与自动取名**（`a47ab554`，[#580](https://github.com/ChinaYong/QingDock/actions/runs/50524273506)）：可选单个文件或文件夹，或手填本地绝对路径；可留空自动取名，显式保存才提交。托管设置烟测用模拟选择结果验证暂填、取消、拒收无效路径、保留自定义名称及自动取名后的保存草稿；未实测系统选择框或保存后从主页搜索并打开。Windows 主测试 335 通过、0 失败、2 跳过，单独的外部 v1 原生用例 1 通过、0 失败；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50524273506/artifacts/17324527171)已校验，Release 作业跳过。
- **快捷指令分类**（`39916ee`，[#578](https://github.com/ChinaYong/QingDock/actions/runs/50523025428)）：在分类内按名称／关键字找回原条目；验了保存配置后的重开、清除分类、取消和未完成新增的草稿保护。Windows 主测试 333 通过、0 失败、2 跳过；单独的外部 v1 原生用例 1 通过、0 失败。[同提交便携测试包](https://github.com/ChinaYong/QingDock/actions/runs/50523025428/artifacts/17323892345)通过校验，Release 作业跳过。
- **文字草稿的预设失效恢复**（`7338cba`，[#585](https://github.com/ChinaYong/QingDock/actions/runs/50528242379)）：托管 Home 文字 Compose 验证旧绑定拒发、问题与背景保留、「检查此预设」定位原条目及设置草稿保护。明确保存新连接不让旧草稿恢复发送；重新选择后显式发送到回环连接 B 一次。真实模型、Pick、图像／文件未验。Windows 主测试 336 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过、0 失败；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50528242379/artifacts/17326266663)已校验，Release 跳过。合入后 [#586](https://github.com/ChinaYong/QingDock/actions/runs/50529125019) 此项仍通过，整跑在既有托盘菜单选择夹具失败；[#587](https://github.com/ChinaYong/QingDock/actions/runs/50529353883) 托盘和 NoInput Process 均通过，根因未确定。
- **单条快捷指令可见性与最近应用展开**（`febac04`，[#587](https://github.com/ChinaYong/QingDock/actions/runs/50529353883)）：快捷指令规则测试核对 Home／Pick 独立、整包切换保留偏好、工作台不受影响；托管夹具验证确认期间隐藏时旧确认零启动，既有插件启停冲突诊断通过。未实际点选入口设置菜单。主页列表与聚合均从 12 项展开至 18 项，夹具截获第 13 项的准确路径，收起不误开；未实测 Shell 启动、DPI 或输入法。Windows 主测试 342 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过、0 失败；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50529353883/artifacts/17326338054)已校验，Release 跳过。
- **录制主页和超级面板快捷键**（`e7df284a`，[#590](https://github.com/ChinaYong/QingDock/actions/runs/50530840028)）：托管原生验录入只改对应草稿，Esc 不改原值，失焦后旧消息无效；录制已登记的键不呼窗、不改原注册。真实键盘、桌面热键冲突及保存后实机唤起待验。Windows 主测试 342 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过、0 失败；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50530840028/artifacts/17326893142)已校验，Release 跳过。
- **工作台查看已保存指令**（`b07011b`，[#592](https://github.com/ChinaYong/QingDock/actions/runs/50532273799)）：托管原生验同名非首项显示正确的配置路径、确认策略和固定参数项数；匹配文字只示字节数，不检查脚本文件、不回显参数或原文。返回原查询和选中项；旧运行通知及磁盘变更后的旧详情无效。查看不运行、不改配置、剪贴板或最近记录，不是样本试运行。Windows 主测试 343 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过、0 失败；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50532273799/artifacts/17327981519)已校验，Release 跳过。
- **TXT/MD 直发前查看实际内容**（`d374c396`，[#594](https://github.com/ChinaYong/QingDock/actions/runs/50533716918)）：仅已获准的单个 UTF-8 TXT/MD。托管原生验只读核对预设指令、完整正文至末行及接收主机、模型与连接别名；320×300 DIP 窄窗仍可滚动查看。预览、取消和旧发送消息均零请求；返回短确认后明确操作，只向回环接收方发送一次准确指令和正文，不附路径。真实 Explorer、模型、物理键盘与混合 DPI 待验。Windows 主测试 343 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过、0 失败；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50533716918/artifacts/17328860308)已校验，Release 跳过。
- **快捷指令分开查看与复制输出**（`49a6012c`，[#596](https://github.com/ChinaYong/QingDock/actions/runs/50534895931)）：托管原生验主页退出码 0、超级面板退出码 7 两例，标准输出和标准错误独立；实际剪贴板保留 JSON 内的字面 `[stderr]` 和原 LF，空通道不可复制，旧复制请求拒绝，切换和复制不重跑。另存仍将原完整报告交给模拟选择器。Windows 主测试 345 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过、0 失败；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50534895931/artifacts/17327884283)已校验，Release 跳过。用户实机未验。
- **超级面板图片直发前核对实际图像**（`8919dda6`，[#600](https://github.com/ChinaYong/QingDock/actions/runs/50537344029)）：托管原生用合成 PNG、原尺寸 JPEG 和缩小的 JPEG 核对只读预览中的冻结图像、接收方和预设。预览、取消和旧确认均零请求；重新明确确认后回环服务只收到一次准确载荷。真实 Explorer 和模型未验。同提交主线 [#601](https://github.com/ChinaYong/QingDock/actions/runs/50537906965) 的原生烟测整体超时，未产出缩小 JPEG 的直发验收记录，原因未确定。后继提交的 [#602](https://github.com/ChinaYong/QingDock/actions/runs/50539929879) 和 [#603](https://github.com/ChinaYong/QingDock/actions/runs/50568567881) 均再次通过该用例，不改写 #601 的结果。
- **主页搜索 Windows 注册应用**（`3783df43`，[#602](https://github.com/ChinaYong/QingDock/actions/runs/50539929879)、[#603](https://github.com/ChinaYong/QingDock/actions/runs/50568567881)）：无传统快捷方式的当前用户注册应用可参与搜索和最近使用。规则测试核对同名身份、旧记录兼容、过期结果和粘贴尚未完成时拒启动；托管原生另验同名开始菜单快捷方式的目标保持正确，未实测 MSIX 的系统发现与实际启动。测试分支和同提交主线各 350 通过、0 失败、2 跳过，独立 v1 原生用例各 1 通过。[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50539929879/artifacts/17331076185)已校验，未正式发布。
- **从快捷指令工作台编辑选中的指令**（`7ce49d7`，[#604](https://github.com/ChinaYong/QingDock/actions/runs/50569576192)）：托管原生验同名非首项从详情进入编辑，改名保存并返回原查询、选区和正确指令；再次修改确认选项时原参数逐项保留。取消不改磁盘，已有草稿不被覆盖，编辑不运行指令、不改剪贴板或使用记录。改名后不再匹配原查询的清选中分支仅静态核对，用户实机未验。Windows 主测试 351 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50569576192/artifacts/17342479425)已生成，Release 跳过。 同提交主线 [#605](https://github.com/ChinaYong/QingDock/actions/runs/50570239836) 再次通过这六项原生验收。
- **安全移除 AI Anywhere 的共享模型连接**（`c9b6856`，[#609](https://github.com/ChinaYong/QingDock/actions/runs/50579560094)）：托管 Windows 用原生控件和注入的菜单／确认选择，验同名预设按关键词定位；取消不改草稿，换绑未成功保存时不可移除，明确保存换绑后才可确认移除。规则测试核对原提示词和入口策略保留、换绑后文字预设在两个入口可匹配。真实供应商、实机操作未验。Windows 主测试 353 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50579560094/artifacts/17346669826)已校验。同提交主线 [#610](https://github.com/ChinaYong/QingDock/actions/runs/50580223673) 构建通过，两次 Release 均跳过。
- **快捷指令工作台按分类运行**（`c57f194`，[#611](https://github.com/ChinaYong/QingDock/actions/runs/50581257402)）：托管原生用注入的分类和确认选择，验分类筛选先于 80 项上限；取消或分类切换后的旧确认零启动。明确确认后只运行选中测试指令一次，得到准确输出；返回保留分类、查询和选中项，分类消失后回到「全部」而不选中同名项，不改磁盘配置。Windows 主测试 354 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50581257402/artifacts/17347523081)已校验，Release 跳过。实体下拉操作、输入法、DPI 和性能未实测。 同提交主线 [#612](https://github.com/ChinaYong/QingDock/actions/runs/50581943318) 构建通过，Release 跳过。
- **单独管理 AI Anywhere 的文字预设入口**（`796f29f0`，[#613](https://github.com/ChinaYong/QingDock/actions/runs/50582922328)）：主页、超级面板独立隐藏，不改预设配置或扩大可用入口；规则验整包开关保留偏好，托管验保存重开、冲突拒写、两入口旧选择被拒（零请求、未开草稿）。原有文字草稿／直发继续通过。Windows 主测试 356 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50582922328/artifacts/17347584914)经 CI 校验，Release 跳过。未实测实体菜单或真实供应商。 同提交主线 [#614](https://github.com/ChinaYong/QingDock/actions/runs/50583533475) 再次通过两入口旧选择拦截，Release 跳过。
- **快捷指令可限制为超级面板仅文件**（`da68127`，[#616](https://github.com/ChinaYong/QingDock/actions/runs/50584559271)）：托管 Windows 验默认关闭、必填有效后缀、文字试配区分两入口、保存与重开；整组文件与既有确认路径回归通过，主页和工作台关键字策略不变。Windows 主测试 357 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50584559271/artifacts/17349242744)已校验。同提交主线 [#617](https://github.com/ChinaYong/QingDock/actions/runs/50585288883) 构建通过，两次 Release 均跳过。真实 Explorer、物理侧键未验。
- **超级面板的文件快捷指令按最近成功使用排序**（`b8b3b610`，[#618](https://github.com/ChinaYong/QingDock/actions/runs/50586120768)）：仅整组适用的动作参与；规则和历史重读用例验同名身份、默认项不变、失败不加记录，文字与文件历史分开。不记录路径或文件名。Windows 主测试 358 通过、0 失败、2 跳过，独立 v1 原生用例 1 通过；[同提交测试包](https://github.com/ChinaYong/QingDock/actions/runs/50586120768/artifacts/17349379821)已校验，Release 跳过。尚未单独验证真实文件指令执行后再次呼出面板的排序闭环。 同提交主线 [#619](https://github.com/ChinaYong/QingDock/actions/runs/50586755261) 构建通过，Release 跳过。

## 每项同时测性能

改之前留一组样本，改后同条件复跑。按[质量协议](quality.md#随功能开发测什么)，T1 测候选和提示延迟，T2 测到草稿可编辑的时间，T3 区分触发、取词和动作执行。用[现有采样](../tools/Measure-Launcher.ps1)对照空闲、启用未调用、使用后收起三种状态。没有同机数据就标待测。首次留下基线和复跑命令，不单独搭监控平台。

## T1　快捷命令从配置到搜索框

**首个可试结果**　以默认配置的 [`echo`](../examples/read-selection.ps1) 为例。在首页用 `>` 浏览，选中「统计并回显输入」就能看到关键字和用法。输入 `echo 轻坞` 后，提示「传入关键字后的文字 · 执行前确认」。确认后在输出页核对并复制结果，取消零启动。提示只展示匹配摘要，不回显正文、路径或静态参数。

1. **复用已有数据。** [配置](../rust/src/core.rs)中的 `Shortcut` 定义关键字、匹配、传入开关与确认策略。[Registry](../rust/src/plugins.rs) 的 `shortcut_entry` 已生成匹配规则，设置已有「测试匹配」。为已选的 `Run::Shortcut` 生成通用提示，区分未启用传入、空参数、非空参数。命中正则时按实际捕获范围说明，不能总写「关键字后的文字」。依据已有匹配，不为每次按键重读清单、打开脚本或重跑正则。
2. **接到首页。** 沿用[候选合成](../rust/src/host_candidates.rs)和 [App](../rust/src/app.rs) 的 `refresh_inline_preview`、`invoke_home_preview`。切换结果或改输入立即更新，触发时继续走现有执行复核和确认。保留普通应用搜索、中文组字、对象筛选、`sys` 及外部插件预览。
3. **证明能复用。** 在隔离配置中另建一条不同关键字的可信测试指令，试正则捕获、关闭传入、隐藏主页和停用。对照设置试配、Home、Pick 与[工作台](../rust/src/quick_workbench.rs)各自的输入和执行结果。只有明确执行才启动程序。保留旧配置，不为 `echo` 或其他工具写特判。

**交付记录（托管 Windows）**　[提交 `9ab4087`](https://github.com/ChinaYong/QingDock/commit/9ab4087514e90b2cdf87f7453bcecad5eec5a744) 的 [#562](https://github.com/ChinaYong/QingDock/actions/runs/50480049276) 通过 329 项、跳过 2 项。验证了主页用法提示、默认 `echo` 和自定义捕获组指令的单次执行、准确输出与返回，取消或触发旧预览均不执行。流程中的复制按钮可用；另有独立用例核对系统剪贴板。合入后同提交的 [#563](https://github.com/ChinaYong/QingDock/actions/runs/50480872644) 失败在旧 Home PNG 用例，T1 用例仍通过，不据此判断 PNG 实机表现。

## T2　AI Anywhere 从配置到第一次成功提问

**首个可试结果**　在「AI Anywhere 设置 → 预设」把 `rw` 润色预设设为「打开草稿」，勾选两个文字入口。保存前用合成文本查看两端是否适用、模式、目标连接和输入范围。保存后从 Home 输入 `>rw 今天开会`，或从 Pick 选中「今天开会」使用同一预设，两次分别打开可编辑草稿，正文相同，均不发请求。

1. **设置里先看效果。** 基于[设置草稿](../rust/src/settings_ui.rs)和[实际文字预设规则](../rust/src/plugins.rs)试配，不保存、不读密钥、不请求模型。指出入口未勾选、连接缺失等具体原因。保留「保持原行为」、网页预设和专用翻译入口 `>fy` 各自的语义。
2. **沿用现有提问链。** [提问策略](../rust/src/anywhere_question.rs)、[双入口调度](../rust/src/anywhere_integration.rs)和[模型请求](../rust/src/network.rs)已有实现。用回环服务核对草稿修改后发送一次、预设直发一次、取消和换连接后旧操作零请求。结果可复制、可返回，不用真实密钥。
3. **控制范围。** 本次先完成文字预设。图像、文件正文、翻译仅回归受影响的路径。不要重做工作台、另建模型客户端或扩展聊天历史。

**交付记录（托管 Windows）**　[提交 `b9cec50`](https://github.com/ChinaYong/QingDock/commit/b9cec50185ab8f83eb36cbeb69d2e4eb991f50db) 的 [#564](https://github.com/ChinaYong/QingDock/actions/runs/50482180608) 通过 330 项、跳过 2 项。分别验证了设置试配不保存、不发请求，以及同一已保存的 Compose 预设在 Home 和 Pick 带入相同原文、各自可编辑。取消或换连接不发送；手动发送一次回环请求，回复可复制、返回不重发。旧 Home PNG 用例本次通过。便携测试包同提交已校验，不是发布；实机和真实模型连接未验。

## T3　UU 远程中从本机处理远端选区

1. **还原操作。** 本机运行轻坞，通过 UU 远程在另一台电脑的记事本中划词，保持 UU 窗口在前台，直接呼出本机超级面板。按 [P5](workflow-acceptance.md) 给本机、远端和剪贴板不同的合成文字。记录手势到达哪一端、来源是否正确、是否取得完整原文、首击是否只执行一次。手动复制另作对照。
2. **只改失败的那一步。** 手势未到看 [mouse](../rust/src/mouse.rs) 和 [hotkeys](../rust/src/hotkeys.rs)。已触发但无原文，查 [native](../rust/src/native.rs) 的焦点、UIA、文档兼容接口与受限临时复制。原文正确却未弹出，再看 `capture_origin_for_reply` 和过期判断。对可复现的问题修一个来源，回归 P1/P2/P4/P5。
3. **明确能力上限。** 本机无法核验远端选区时，记录客户端、部署端、共享设置和缺失能力。不得盲发复制快捷键、读取旧剪贴板或自动截图。若必须引入远端组件、额外数据通道或图像识别，先说明用户操作、权限和资源代价，另行决策。不要循环改全局等待时间。

## T4　按用户工作选择实机任务

| 场景 | 最短验收路线 | 发现问题先看 |
| --- | --- | --- |
| 搜应用、常用目录、续搜 · L1/L3 | 干净配置搜 `sys` 和真实应用。给临时目录命名，保存后搜到并打开。切换布局、失焦、重唤，检查同名目标及输入法组字 | [本地启动](../rust/src/local_launch.rs)、[搜索](../rust/src/search.rs)、`App::request_app_index`、`reveal_launcher` |
| 划词到动作 · L2/P1/P2/P4/E2 | 记事本与 Tabbit 各表面分开测。热键、物理侧键、首击、外点、读取中切窗分别记。无选、拒读和过期不能混用 | [原生读取](../rust/src/native.rs)、[按压](../rust/src/pick_click.rs)、`App::capture_origin_for_reply` |
| 处理文件和图片 · P3/O1 | Explorer 双标签混选，首击复制完整路径。另用同一 PNG 对照 Home 粘贴图片和 Pick 选文件，检查像素、返回和过期 | [Shell](../rust/src/explorer_selection.rs)、[剪贴板](../rust/src/host_clipboard.rs)、[离线图片](../rust/src/offline_image.rs) |
| 独立插件接入 · M1/E1/E2/H1–H3 | 需要独立分发时，选一项有实际需求的工具按公开 v1 组包。检查、导入、启用、确认、隐藏、刷新、停用，确认无需修改宿主 | [作者指南](plugin-api.md)、[导入](../rust/src/plugin_import.rs)、[通用执行](../rust/src/external_home.rs) |

**Home 整组文件粘贴（O1，托管 Windows 已验）**　[提交 `481eafb`](https://github.com/ChinaYong/QingDock/commit/481eafbf98c74d1b95c6ded024e975de6419bcf1) 的测试分支 [#567](https://github.com/ChinaYong/QingDock/actions/runs/50486552007) 和主分支 [#568](https://github.com/ChinaYong/QingDock/actions/runs/50487180470) 均通过。规则测试验证文件列表无法读取、不完整或超限时不回退为图片或文字；原生夹具验证拒收损坏列表时提示重试，保留原对象和筛选、不执行动作，重新粘贴合法列表时按原顺序进入整组动作。真实 Explorer、Tabbit 和物理鼠标未验。

实机按[用例原文](workflow-acceptance.md)验，含中文 IME、侧键短长按、混合 DPI 和真实 Explorer 首击。缺某设备只影响对应结论。不要为等待设备而循环改夹具、扩大全局超时或调整其他入口。

## T5　交付前复核

1. 在获准范围核对同一 SHA 的[构建](../.github/workflows/windows.yml)、锁定测试、原生冒烟、独立 v1 和 ZIP 校验。核对 `build-info.json`、标签候选和 ZIP 哈希。单独分发的插件分别列版本及安装方式。
2. 用合成配置按[升级与退回](guide.md#升级与退回)验证干净安装、保留旧目录和退回。列明核心实机结果、质量数据与未测限制。核心场景失败或待验不能标稳定。
3. 交付记录后停止。未经明确授权不推送、合并、打标签或发布。

## 下一次怎样接手

先查代码、产物和最近提交。如果已完成，更新队列对应行，选择下一条。只在结果或阻塞改变时维护一行交接，已有证据链接到提交、测试或构建，不粘贴整段日志。

> 任务与用例｜改了什么，怎样试｜纯逻辑、托管 Windows、实机各自结果｜还缺什么、下次从哪一步接

可直接交给下一次 AI 的指令：

> 按 AGENTS.md 和 docs/implementation-plan.md，完成队列里第一项能做的交付。先核对已有实现，按相关用例做出用户能试的结果并验证。缺设备时标清未测范围，继续不依赖该设备的部分。不要重写计划或自行发布。
