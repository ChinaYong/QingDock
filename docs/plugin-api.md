# 轻坞插件 API v1

轻坞分为三层：

1. **宿主**：开始菜单启动、托盘、热键和鼠标手势、取词、统一列表、结果区与授权提示。
2. **动作注册表**：决定动作在哪个入口出现、怎样匹配、向处理程序传什么，以及插件是否启用。启动器和超级面板使用同一注册表，仅 `Surface` 不同。
3. **处理程序**：用户执行动作时才调用。内置 AI Anywhere 与快捷指令使用宿主内置适配器；外部插件可运行一次性处理进程，也可打开自己管理的独立 Windows 窗口，均不需要改动或重新编译宿主。

## 导入和启用

1. 解压插件包。在轻坞打开「设置 → 插件管理 → 导入插件」，选择直接包含 `plugin.json` 和程序文件的本地文件夹，不要选择外面多包的一层。
2. 导入会先复制和校验文件，不会覆盖已安装的插件、启用新插件或运行程序。导入成功后，新插件默认停用。确认信任来源后，再在插件管理里手动启用；执行外部程序时还会要求确认。

目前不支持直接导入压缩包、网络盘或 OneDrive 等带重解析点的目录。如果位置不被支持，可将已完整下载的插件包解压到普通本地目录后再选择。导入保留 Windows 下载来源标记，不会更改任何系统执行策略。

仍可用「打开插件目录」手动把整个插件文件夹放进去，再点「刷新插件」，不必重载全局配置。示例包在便携目录的 `bundled-plugins/url-inspect`，与用户插件目录分开。如果插件没有出现，先看「加载问题」。停用后，插件动作不再参与匹配。

插件以当前 Windows 用户权限运行，**不是沙箱**。宿主不会把 API 密钥作为请求字段传给插件，并剥离当前配置列出的密钥环境变量；独立窗口还会清除继承的环境变量，只保留少量 Windows 基础路径变量。这不是系统级隔离，无法阻止同一用户权限的程序访问本机资源。不要启用来源不明的插件。本版本没有插件市场、自动更新或对 uTools 插件的兼容。

## 作者检查：清单与程序路径

开发时可用 Windows 版轻坞检查一个普通本地插件包文件夹。命令只读取根目录的 `plugin.json`（UTF-8，最大 128 KiB），按实际 v1 规则校验，并检查清单声明的程序是否是包内的普通本地文件。使用磁盘上的完整名称与绝对路径，包含大小写和扩展名；不接受链接路径或路径别名。不会启动程序、复制或导入文件、加载已安装插件、修改配置，也不会替调用者写报告文件。

轻坞是 GUI 程序，调用者须提供标准输出管道。PowerShell 7 示例（把两条路径改成自己的实际路径）：

```powershell
$start = [System.Diagnostics.ProcessStartInfo]::new()
$start.FileName = 'C:\Tools\QingDock\QingDock.exe'
$start.UseShellExecute = $false
$start.RedirectStandardOutput = $true
$start.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false, $true)
$start.ArgumentList.Add('--check-plugin-folder')
$start.ArgumentList.Add('C:\Work\text-stats-windows-amd64')
$p = [System.Diagnostics.Process]::Start($start)
try {
    $report = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    if ($report) { $report | ConvertFrom-Json }
    "退出码：$($p.ExitCode)"
} finally {
    $p.Dispose()
}
```

报告是一个 UTF-8 JSON 对象。退出码 `0` 表示检查通过（`stage: checked`，并给出 `plugin_id` 和 `checked_actions`）；`1` 表示不通过（看 `stage` 与 `message`）；`2` 表示参数或输出管道有问题。没有输出管道时不会打开界面，也不会生成报告。

这不是完整导入检查：不会遍历其他文件、检查完整包的大小和来源标记、检查已安装插件冲突，也不验证程序签名、架构、脚本执行策略或实际运行。通过仍需正常导入和启用。

## 清单

```json
{
  "ApiVersion": 1,
  "Id": "example.url-inspect",
  "Name": "网址拆解",
  "Version": "1.0.0",
  "Description": "本地解析网址，不打开网页。",
  "Actions": [
    {
      "Id": "inspect",
      "Title": "拆解网址",
      "Surfaces": ["Launcher", "Selection"],
      "Match": [
        {"Kind": "Keyword", "Value": "url", "Surfaces": ["Launcher"]},
        {"Kind": "Url"},
        {"Kind": "Regex", "Value": "(?i)^(?:链接|link)[:：]\\s*(https?://\\S+)\\s*$", "Capture": 1}
      ],
      "Run": {"Kind":"Process", "Path":"url-inspect.exe", "Args":[]}
    }
  ]
}
```

插件 ID 全局唯一，`qingdock.` 为内置保留前缀。动作 ID 在本包内唯一。两种 ID 均为 1–80 个字符，以小写英文字母或数字开头，其余还可用 `.`、`_`、`-`。`Run.Path` 必须是自身目录中的相对路径，用 `/` 分隔，禁止上级路径和越界链接。程序可用任何能生成 Windows EXE 的语言。只有 `Process` 支持本地 PS1，宿主按 Windows 自己的 PowerShell 执行策略运行它，不会提权或改变策略。

### 匹配和输入

下表的「传入文本」仅适用于 `Process`。对 `Window`，匹配只决定何时显示动作，不会把任何输入或选区内容送到窗口程序。

| 匹配类型 | 举例 | 传入文本 |
| --- | --- | --- |
| `Keyword` | `url https://example.com` | 精确匹配首个词后传入剩余内容；部分匹配只展示该候选 |
| `Regex` | `链接：https://example.com` | 默认传入整段；设置 `Capture:1` 传入第 1 捕获组 |
| `Url` | `https://example.com` | 只匹配整个有效 HTTP(S) URL |
| `AnyText` | `任意非空文本` | 全文，优先级低于特定匹配 |

每条规则可指定自己的入口，且仍受动作的 `Surfaces` 限制。一个动作有多条规则时，选优先级最高的匹配。启动器输入大于号 `>` 可只检索插件动作。超级面板按本次前台选区匹配，须选择动作并通过既有确认后才启动外部程序。

例如，一个处理文本的工具可以在 `Launcher` 上用 `Keyword`，在 `Selection` 上用 `AnyText`。在主页键入命令时，插件收到去掉命令词的参数。在面板选中同样以命令词开头的一段文字时，插件收到整段选区。普通主页查询会去除首尾空白，面板的 `AnyText` 保留非空选区的原始空白。只需处理特定格式时，可用 `Regex` 收窄匹配，避免占用其他文字的候选位置。

### `Process`：进程协议

宿主向标准输入发送一个 UTF-8 JSON 对象，并关闭 stdin。这里的内容是数据，不会插入进程命令行或变成脚本：

```json
{"ApiVersion":1,"Action":"inspect","Surface":"Selection","Text":"https://example.com/path"}
```

插件将待展示文本写到 UTF-8 stdout；错误写到 stderr 并返回非零退出码。宿主把输出放在「指令输出」页并附退出码。保护上限：清单 128 KiB、单包至多 64 个动作、每个动作至多 12 条规则、启用动作总量受限、输出分流有长度上限。运行最多 60 秒；取消会终止直接启动的子进程，不能保证它另行创建的进程退出。

可参考 [示例清单](https://github.com/ChinaYong/QingDock/blob/main/rust/assets/sample/url-inspect/plugin.json) 和 [Rust 示例实现](https://github.com/ChinaYong/QingDock/blob/main/rust/examples/url-inspect.rs)。

#### 作者上手：构建一个可导入的 Windows 示例

便携包已附带 `bundled-plugins/url-inspect`，包 ID 为 `example.url-inspect`。试用便携包时，在「设置 → 插件管理」启用已有示例，不要将同一 ID 再导入。需要从源码练习打包时，在 Windows 的仓库根目录运行以下 PowerShell 命令（使用 Cargo 默认的输出目录）：

```powershell
cargo build --locked --release --example url-inspect --manifest-path rust/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw 'url-inspect build failed' }
$package = Join-Path $env:LOCALAPPDATA ('qingdock-url-inspect-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $package -ErrorAction Stop | Out-Null
Copy-Item -LiteralPath 'rust/assets/sample/url-inspect/plugin.json','rust/target/release/examples/url-inspect.exe' -Destination $package -ErrorAction Stop
$package
```

这两个文件与 [Windows CI 打包步骤](https://github.com/ChinaYong/QingDock/blob/main/.github/workflows/windows.yml) 相同。无同 ID 插件的测试配置中，导入显示出的普通本地目录，确认默认停用，再按上面的步骤启用。在主页输入 `url https://example.invalid/a?x=1`，或从其他应用选中同一网址后打开超级面板。选择「拆解网址」并确认后才运行，核对输出中的域名、路径和参数；查询或预览不会启动程序。

写自己的插件时，不必链接或编译轻坞宿主。用你熟悉的语言生成本地 Windows EXE，连同代码需要的运行文件和 `plugin.json` 一起打包；换成自己的全局唯一包 ID、包内唯一动作 ID，并让 `Run.Path` 指向包内程序。`Process` 按上文读取 UTF-8 stdin JSON、输出 UTF-8 stdout；源码和清单本身不等于已构建、已在轻坞验证的插件包。

### `Window`：独立窗口

在动作中声明：

```json
"Run": {"Kind": "Window", "Path": "bin/my-tool.exe", "Args": ["--theme", "dark"]}
```

- 仅支持自身包目录内的本地 Windows GUI EXE。不能用脚本、网络路径、外部路径或提权选项。建议将依赖随 EXE 一起打包。
- 插件可以自行选择界面框架。作者负责打包所需依赖，并验证目标 Windows 上能正常启动、显示和退出。
- 插件仍默认停用；启用后，用户显式选择动作并确认才会启动。搜索、划词、重载和固定动作本身不会运行 EXE。
- 宿主直接启动 EXE，不经过 shell。只提供清单中写死的参数，不读取选区后传给它，也不经标准输入、命令行、剪贴板或 `QINGDOCK_INPUT` 传入匹配文本。程序可以按自身逻辑读取剪贴板或本机数据，不应把这项约定当作权限隔离。
- 插件创建并管理自己的顶层窗口、任务栏图标、单实例与退出行为。宿主不会嵌入窗口、处理插件输出、跟踪进程或在停用插件时关闭已打开的窗口。若 EXE 自身不创建窗口，宿主也不会替它创建。

## 从原来的快捷指令升级

现有 `config.json` 继续可用。快捷指令无需改成独立插件包也能添加 `Match`。例如：

```json
{
  "Name": "链接存档",
  "Keyword": "archive",
  "Path": "scripts/archive.ps1",
  "UseInput": true,
  "Confirm": true,
  "Match": [
    {"Kind":"Url"},
    {"Kind":"Regex","Value":"^链接：(.+)$","Capture":1}
  ]
}
```

设置了适用于超级面板的条件后，快捷指令不会再在所有选区出现；仍可以通过启动器的 `archive 内容` 主动调用。快捷指令支持 PS1、EXE 和 Windows CMD/BAT，沿用 `QINGDOCK_INPUT` 环境变量；独立插件仍用 EXE/PS1 及 stdin JSON。宿主不将文本拼进指令代码。批处理的固定参数使用保守字符规则，且脚本本身也不应把不可信输入当成命令解释。


## 结构化输入与内嵌预览

启动器与超级面板共享 `None`、`Text`、`Image`、`FileList` 四种输入；`NoInput`、`Image`、`Files` 是可选的新匹配规则，不接受文本参数。旧清单旧文本规则与旧 JSON 保持兼容。输入对象不会隐式变成文本，也不会因类型匹配而启动插件。

动作可以声明 `"Preview":{"Heading":"本地预览","Lines":["说明文本"]}`；也可提供 `"QueryRows":[{"Key":"test","Line":"test：测试"}]` 来匹配输入文本的前缀。最多声明 128 条，预览只显示前 3 条，无匹配时用静态说明。不执行插件程序、脚本、HTML 或网络请求；普通动作显示「执行操作」，独立窗口动作显示「进入应用」，两者仍走确认。

`Process` 只有在用户执行明确支持该类型的动作并确认后，才附加结构化 `Input`。图片仅包含 `Kind:Image`、`Width`、`Height` 与 `Format`；文件包含 `Kind:FileList` 和 `Paths`，不含文件数据。旧字段 `Text` 在这些对象入口为空。窗口动作仍不接收输入。轻坞不会自动把图片、文件路径或内容发给模型。

本地 `Process` 动作接收文件列表时，确认框会显示总数及最多四条完整路径。过长的路径不显示，控制和方向字符会转成可见标记；选择确认后仍会按原顺序传入全部原始路径。默认选中「取消」。无法无损传递的 Windows 路径会在弹窗和运行前被拒绝。
