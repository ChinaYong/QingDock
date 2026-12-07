# 轻坞 QingDock · 0.1.0

一个原生 Windows 启动器与划词工具箱。没有 Electron、WebView、账户登录、剪贴板监听或开机自启。空闲只驻留托盘、等待系统快捷键。模型服务（如 Ollama）是独立进程，不计入轻坞自身资源；目前没有 Windows 真机内存实测数据。

## 双击开始

解压 **整个** Windows x64 包，双击 `QingDock.exe`。包已内置运行时，不依赖管理员权限。窗口右上角关闭或 Esc 只是隐藏，托盘菜单可彻底退出。程序未签名；如果系统提示，应先核对 SHA-256 和来源，不要关闭 Windows 防护。Windows 10 22H2 / Windows 11 x64 是此试用版目标，未做两者的实机兼容测试。

| 入口 | 怎么用 |
|---|---|
| 启动器 `Ctrl+Shift+Space` | 搜索开始菜单快捷方式，↑↓ 选中，Enter 打开。输入 `rw 需要润色的内容` 或 `ask 问题` 调用预设，`>` 前缀只搜索预设和指令。 |
| 划词 `Ctrl+Alt+Q` | 在别的窗口选择文本，然后按键。轻坞先试 Windows 无障碍选区，再按安全条件临时复制。面板显示原文、翻译、AI、网页和脚本。也可手动复制并粘贴。 |
| 自动翻译 | 默认只对一次划词捕获、看起来像非中文正文且不超过 4,000 字符的文本，自动发给配置好的**本机**翻译模型。中文、混有汉字、常见 URL 和代码形态会跳过；规则不保证识别机密，请勿在不信任的模型中处理机密。远程自动翻译另外显式开启。 |
| AI 结果 | 可滚动、选中部分、复制最近完整回答、保存本次会话文本、取消，以及 `Ctrl+Enter` 追问。切换到启动器不结束当前会话，另选预设则开启新会话。默认不自动保存原文或答案。 |
| 网页预设 | `gpt 内容`、`gemini 内容` 将文本复制到剪贴板并打开官方网页；在浏览器里按 `Ctrl+V` 后自己提交，沿用网页账户。不读取 Cookie，不自动往未知窗口注入内容。 |
| 快捷指令 | 搜索 `sys` 运行只读系统速览；`echo 文本` 运行文本输入示例。输出和退出码留在面板。可添加本地 PS1 或 EXE，支持参数、确认和显式传入文本。 |

### 模型连接

默认示例是 Ollama 本机 `qwen2.5:3b`，需要用户自己安装/启动和拉取模型。没有模型时，启动、网页预设和脚本照常可用，AI 操作会提示无法连接。也能配置现有的 OpenAI Chat Completions 兼容网关（包括自己使用的 OmniRoute 实例，地址和模型 ID 以其控制台为准）。使用接口可能按各自服务计费；程序不附带账户或赠金额度。

点「设置」以记事本打开配置，保存后在启动器点「重载」，或用托盘重载。带 `portable.flag` 的包把配置放到程序旁，删除该标记后使用 `%LOCALAPPDATA%\QingDock`（如移动配置，请先退出）。不建议将便携配置存入公用或共享目录。

默认配置的节选举例：

```json
{
  "LauncherHotkey": "Ctrl+Shift+Space",
  "SelectionHotkey": "Ctrl+Alt+Q",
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
    {"Name":"系统资源速览", "Keyword":"sys", "Path":"@app/examples/system-summary.ps1", "Confirm":false},
    {"Name":"我的脚本", "Keyword":"my", "Path":"scripts/my-task.ps1", "Args":["-Mode","Summary"], "UseInput":true,"Confirm":true}
  ]
}
```

数组是替换而不是追加。密钥用 Windows 用户环境变量；修改变量后彻底退出再打开轻坞。普通 API 预设只有用户选择/回车才发送；使用 HTTPS 或回环 HTTP，不跟随重定向。可在配置关闭 `AutoTranslate` 或 `ClipboardFallback`。如果选区不支持、目标以更高权限运行、剪贴板含截图/文件/富文本，或原窗口在复制期间发生变化，优先手动复制粘贴。个别应用用独立进程写剪贴板时也会保守退出；这不保证 Win+V 历史不记录复制，不建议对敏感文本使用回退。

脚本必须是已存在的本地文件，默认弹确认。相对路径相对配置目录，`@app/` 相对程序目录。固定参数按独立参数传入；选中文本只会在勾选 `UseInput` 后作为 `QINGDOCK_INPUT` 环境变量传入，不会拼进代码。请勿运行不认识的脚本。轻坞不提升权限、不绕过 PowerShell 执行策略。

## 构建 / 自检

需要 .NET 10 SDK。使用 Windows x64：

```powershell
dotnet run --project tests/QingDock.Tests -c Release
dotnet publish src/QingDock -c Release -r win-x64 --self-contained true -o dist/QingDock
```

验收建议：先在记事本用一句英文测试划词和剪贴板还原；再用浏览器测试 `gpt 内容`，打开但不会发送；然后输入 `sys` 看输出。连接本机模型后测试自动翻译、长回答滚动、取消与追问。可从任务管理器查看 **QingDock.exe** 的托盘空闲内存和 CPU，不混入浏览器或 Ollama。当前不兼容 uTools 插件，不包含鼠标手势、全量 Windows 应用索引、跨进程持久聊天、一键粘贴或 Markdown 渲染。
