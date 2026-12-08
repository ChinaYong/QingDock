# 轻坞 QingDock · Rust 0.7.9

原生 Windows 启动器、划词和 AI 工具箱。Rust + Win32，不使用 Tauri、WebView2、Electron 或 .NET。没有后台剪贴板监听、开机自启或自动上传日志。启动器和超级面板共用一套动作注册表，插件只在选中执行时运行。第一版 C# 源码保留在 `src/`，见 [C# 版说明](CSHARP-0.1.0.md)。

## 试用

解压完整 Windows x64 ZIP，双击 `QingDock.exe`。不需要额外安装运行时或管理员权限。当前试用包未签名，建议核对文件哈希；不要为了运行它关闭系统防护。目标是 Windows 10 22H2 / Windows 11 x64。

| 功能 | 动作 |
| --- | --- |
| 快捷启动 | `Ctrl+Shift+Space` 打开；搜索开始菜单应用，方向键选择，Enter 执行。输入 `sys` 查看系统可用内存和轻坞工作集，不需要 PowerShell。 |
| 超级面板 | 在别的窗口选中文字，长按「后退」侧键约 420 ms，或按 `Ctrl+Alt+Q`。短按会尝试保留原按键行为。优先尝试 UI Automation；必要且能确认安全时，用临时复制来取选区。不会持续读取剪贴板。面板在指针附近打开：选中文本时按内容匹配插件动作，有译文时在动作上方显示；未选中文本时只显示固定应用和声明支持空选区的插件入口。双击或按 Enter 执行。也可以通过「更多 → 手动输入文字」粘贴。 |
| 自动翻译 | 默认启用，但只对像外语正文的选区自动使用配置的本机模型。原文和译文留在「选区」，**不会替换「AI 对话」的内容**。可手动指定翻译，也可设置 `AutoTranslate:false`；远程自动发送须另行开启。 |
| AI 预设 | 启动器输入 `rw 要润色的文本`（或 `ask 问题`），也可以在选区里点预设。润色和翻译预设可默认打开「快速结果」：完整答案可滚动、选中、复制，也可一键切回「完整对话」继续追问。可在预设设置里切换。对话页用 `Ctrl+Enter` 追问。在「会话」中可新建或切回近期对话；换预设时保留原会话和草稿，单纯重开草稿不会自行发送。 |
| 网页 AI | `gpt 文本` 和 `gemini 文本` 把内容复制到剪贴板并打开官方网页。在官方输入框手动粘贴、提交，对应原网页账户额度。不开后台网页、不读取 Cookie、不注入文本到别的应用。 |
| 插件 | 启停 AI Anywhere、快捷指令及本地独立插件。选中动作按 `F2`，可在启动器或超级面板分别固定；固定不会让不匹配的动作出现。用户插件按需启动，无需重新编译宿主。插件可选择在轻坞里显示输出，或运行自己的独立窗口。详情见 [插件 API v1](docs/plugin-api.md)。 |
| 快捷指令 | 设置里预设本地的 `.ps1`、`.exe`、`.cmd` 或 `.bat`。可按关键字、正则或 URL 匹配；用启动器或超级面板执行，输出在独立页。默认需要确认，可显式让指令读取 `QINGDOCK_INPUT` 环境变量。 |
| 退出 | Esc 或关闭窗口只是隐藏。右键托盘图标可退出；`--tray` 可直接以托盘模式启动。 |

选区取不到时不要强行调低安全设置。密码框、部分高权限程序、无法确认的输入类型以及正在使用图片、文件或富文本的剪贴板，会触发保守退出。可手动复制和粘贴。Win+V 有可能保留临时复制文本，敏感任务可关闭 `ClipboardFallback` 和自动翻译。

## 验证两个入口共享同一插件

1. 在「插件」里启用「网址拆解（示例）」。它默认停用。
2. 打开启动器，直接输入 `https://example.com/path?x=1` 或 `链接：https://example.com/path?x=1`，无需任何命令前缀。会出现「拆解网址」。
3. 把同一个字符串写进记事本、划选，并长按鼠标后退侧键。超级面板应显示同一插件动作。选择它并确认，输出应显示 `example.com`、`/path`、1 个查询参数，不打开网站。

如 uTools 或鼠标驱动已绑定同一个侧键，先在其中关闭冲突手势。可以在配置中把 `MouseSideButton` 改为 `Forward` 或 `Off`，或调整 `MouseHoldMs`（230–1600 毫秒）。有些厂商侧键会被映射为键盘按键，此时用快捷键测试即可。侧键短按的实际兼容性仍需在自己的设备上验证。

## 第一次试用：不用配模型

1. 解压整个 ZIP，运行里面的 `QingDock.exe`。默认 `Ctrl+Shift+Space` 呼出轻坞（回到当前页），输入 `sys` 后按 Enter，能查看本地系统信息。
2. 将一段普通文本写进记事本并选中，再长按鼠标后退侧键约半秒；也可用 `Ctrl+Alt+Q`。如果 uTools 正绑定同一侧键，先临时取消那一项再试。用上面的「拆解网址」示例可验证插件匹配，全程不需要模型。
3. 想验证 AI 时再去「设置」配置模型。快速结果内按 Enter 展开同一次回答；从对话输入框按 `Ctrl+Enter` 继续提问。在选区输入框，`Ctrl+Enter` 执行列表中选中的动作，普通 Enter 仍换行。

### 窗口与菜单

轻坞只有一个主窗口入口：全局呼出键和托盘的「打开轻坞」都回到当前页。设置从「更多 → 设置」进入，不另开阻塞主窗口的对话框。编辑一半可切到其他应用，回来继续；「返回搜索」保留设置草稿，「取消」放弃。这不改变可选的划词手势和快捷键，它们只是直达超级面板的快捷操作。启动器、超级面板和快速结果切到其他应用时自动收起；设置或完整对话保持内容，不会因切换丢弃。

### 启动器搜索与应用操作

「更多 → 设置 → 外观与搜索」可切换深色、浅色与跟随 Windows，选择单列列表或聚合卡片，以及小鹤、微软、自然码或关闭双拼。全拼与拼音首字母始终可用。列表和卡片都显示应用图标，加载失败时显示通用图标。保存即可生效；只有手动编辑配置文件或安装本地插件时才需要重新读取配置。

聚合模式可用 ↑/↓、Tab 或在查询末尾按 → 进入结果导航，再用 ↑↓←→ 按格子移动；编辑查询时 ←/→ 仍移动光标。空白搜索只显示通过轻坞最近打开的应用；没有记录时显示空状态。应用仍可通过搜索找到。直接输入应用名、英文缩写（例如 `VSC` 或 `VSCode`）、汉语全拼、拼音首字母或已选的双拼方案。中文索引在后台随应用扫描生成，不需切换 Windows 输入法。右键应用可定位文件、固定到启动器或超级面板、从最近使用移除，并可通过 Windows UAC 以管理员身份打开。

## 配置

启动器右上角「更多 → 设置」可图形化新增与编辑 AI 预设、模型连接和脚本规则，并修改侧键及翻译选项。在「快捷指令」内点「写脚本…」可新建 PowerShell 模板，或用记事本编辑已选的本地脚本；打开或保存规则不会自动执行。托盘的「编辑 config.json」保留给高级规则；手动修改 JSON 后点「重新读取配置文件」。带有 `portable.flag` 的包把配置放在程序旁，否则默认在 `%LOCALAPPDATA%\QingDock`。可拷贝 C# 版的标准 JSON 配置；旧版若有自定义 `sys` 快捷指令，它会覆盖 Rust 版的原生同名工具。提供商和预设数组会替换默认数组，不是追加。修改密钥环境变量后须彻底退出再启动。也可直接在「模型连接 → API 密钥」粘贴：界面隐藏输入，保存到当前 Windows 用户的凭据管理器，不写入 JSON 或便携包。改模型连接地址、搬动便携目录或换 Windows 用户后，需要重新填写；环境变量仍可作为备用。

如果是从 uTools 的 AI Anywhere 迁移，先在「模型连接」配置一个兼容端点，然后只手动重建一个常用预设：名称、关键字和提示词，勾选「优先显示快速结果」，再用一段不敏感的文字从启动器与划词各试一次。不需要导出整个旧插件，也不要共享 API 密钥。

从旧便携版升级：先从系统托盘退出旧版，把新 ZIP 解压到新目录。只迁移自己的配置、固定动作、本地插件及相对路径脚本；保留新包的内置插件，旧文件夹可作回退。新目录不迁移时使用默认配置。

默认示例连 Ollama 的本机 `qwen2.5:3b`。模型需自行启动及安装，软件不附带模型、账户或 API 额度；没有模型也能试应用启动、网页预设和指令。可接任意实现所需 Chat Completions 流式或 JSON 响应格式的网关。只允许 HTTPS 或回环 HTTP，不跟随重定向，也不启用 WinHTTP Cookie。示例：

```json
{
  "LauncherHotkey": "Ctrl+Shift+Space",
  "SelectionHotkey": "Ctrl+Alt+Q",
  "MouseSideButton": "Back",
  "MouseHoldMs": 420,
  "AutoTranslate": true,
  "AllowRemoteAutoTranslate": false,
  "TranslationProvider": "local",
  "Providers": [
    {"Id":"local", "Url":"http://127.0.0.1:11434/v1/chat/completions", "Model":"qwen2.5:3b"},
    {"Id":"gateway", "Url":"https://your-gateway.example/v1/chat/completions", "Model":"your-model", "TokenEnv":"QINGDOCK_AI_KEY"}
  ],
  "Presets": [
    {"Name":"润色", "Keyword":"rw", "SystemPrompt":"只输出润色后的全文。", "Provider":"local"},
    {"Name":"ChatGPT 网页", "Keyword":"gpt", "SystemPrompt":"帮我解释以下内容：", "WebUrl":"https://chatgpt.com/"}
  ],
  "Shortcuts": [
    {"Name":"我的脚本", "Keyword":"my", "Path":"scripts/my-task.ps1", "Args":["-Mode","Summary"], "UseInput":true, "Confirm":true}
  ]
}
```

路径相对于配置目录；`@app/` 相对于程序目录。仅支持本地已有的文件，轻坞不会提权、下载脚本或绕过 Windows PowerShell 策略。脚本的取消尝试结束直接子进程，不能保证脚本启动的其他程序会退出。AI 取消是合作式，若 WinHTTP 正在阻塞读取，可能要等本次读超时。会话默认不落盘；退出程序会清空未保存的结果。

## 构建与验收

Windows 安装 Rust stable（MSVC）与 C++ Build Tools，在仓库根目录运行：

```powershell
cargo test --locked --manifest-path rust/Cargo.toml
cargo build --locked --release --bins --examples --manifest-path rust/Cargo.toml
$p = Start-Process .\rust\target\release\qingdock.exe -ArgumentList '--smoke-test' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw 'Win32 UI smoke test failed' }
```

普通包也可在 Linux 用 LLVM-MinGW + `x86_64-pc-windows-gnullvm` 交叉编译。开发构建可运行 EXE；便携包另附托盘图标、独立网址插件和指令示例。

试用建议：在记事本选英文试划词，确认原剪贴板仍在；开启本机模型后，先保留一次润色回答，再到记事本划词，确认独立译文和原对话都还在；之后试浏览器、中文输入法、多屏与托盘。对比 C#、Rust 和 uTools 时，关闭另一个版本、使用同样配置和同样前台状态，不要把浏览器和模型进程算进轻坞。文件体积不等于内存。可用 [只读进程采样脚本](tools/Measure-Launcher.ps1) 轮流测量两个启动器。
