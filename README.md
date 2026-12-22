# 轻坞 QingDock

轻坞的目标是做一款**轻量、高性能的 Windows uTools 替代品**。Rust + Win32 主程序提供搜索、选区识别、插件管理和调用。具体工具通过内置插件和按需运行的本地插件扩展。常用操作可离线完成，无需账号或模型，不兼容 uTools 插件包。

**知道要做什么，就呼出首页搜索。已经选好文字或文件，就用超级面板在原地挑动作。** 两个入口共用动作目录。

[下载 Windows x64 便携预览版](https://github.com/ChinaYong/QingDock/releases)。在对应版本的 **Assets** 下载 `QingDock-win-x64.zip`，不是 `Source code`。目标系统为 Windows 10 22H2 / Windows 11 x64。本文说明主线；下载版有哪些功能，以该版说明和包内版本为准。

## 试用

把整个 ZIP 解压到新目录，双击 `QingDock.exe`，不需要管理员权限。预览包未签名，不要为运行它关闭系统防护。可用 `Get-FileHash .\QingDock-win-x64.zip -Algorithm SHA256` 对照同批 `.sha256`；哈希匹配不是数字签名。

### 第一次试用：不用配模型

1. **从键盘出发。** 默认 `Ctrl+Shift+Space` 唤起轻坞。第一次在主页输入 `sys`，按 Enter 看本机系统资源；平时也可搜应用名、简称或拼音。空输入只显示最近从轻坞打开的应用。
2. **从选区出发。** 在记事本选一段普通文字，保持它在前台，把指针移开。长按鼠标后退侧键（默认约 420 ms），或按 `Ctrl+Alt+Q`。面板显示摘要；选择「复制所选文本」才复制。也可在资源管理器先选中文件和目录，再选「复制路径」。
3. **试同一个离线插件。** 主页右上「轻坞」→ 设置 → 插件管理，启用随包的「网址拆解（示例）」。在主页输入 `https://example.invalid/a?x=1`，再把相同网址在记事本中选好唤出面板。两处都应看到「拆解网址」；确认后查看本地输出，不打开网站。

首页和超级面板都是无边框浮窗，切到其他应用时收起。再呼出首页可接着刚才的搜索；处理资源管理器里的项目，先选好再开面板，不用把文件拖到首页。

若已用 uTools 或鼠标驱动占用同一按键，请改成不冲突的组合。热键失效可从托盘打开轻坞；侧键完全无反应可在托盘选「测试侧键长按」，先区分未收到手势和没有读到选区。所有快捷键均以上述默认值或你保存的设置为准。

## 配置

点主页右上「轻坞」进入设置。常用外观与搜索选项确认后立即生效；模型、预设和快捷指令等表单需显式保存。在插件管理中分别打开 **AI Anywhere 设置**（连接、预设、草稿或直发）与**快捷指令设置**（可信本地程序与匹配）。超级面板可在「快捷键与翻译」选择微软 Translator 在线机翻、已绑定的 AI 模型或可选离线语言包。在线机翻使用独立密钥，并在授权后才发送有效选区。托盘可彻底退出，关闭窗口不等于退出进程。

[使用指南：图文提问、本地图片处理、快捷指令和升级退回](https://github.com/ChinaYong/QingDock/blob/main/docs/guide.md) · [本地插件 v1 作者指南](https://github.com/ChinaYong/QingDock/blob/main/docs/plugin-api.md)。反馈只需设置页版本／短提交号、Windows 及应用版本、哪一步预期什么／实际怎样，不发划词原文、私有路径或密钥。

## 项目文档

**继续开发先看[实施计划的当前队列](https://github.com/ChinaYong/QingDock/blob/main/docs/implementation-plan.md#当前队列)。** 已有能力和待验证范围见[主线现状](https://github.com/ChinaYong/QingDock/blob/main/docs/roadmap.md)。要接入自己的工具，可直接看[插件作者指南](https://github.com/ChinaYong/QingDock/blob/main/docs/plugin-api.md)。

| 要回答的问题 | 读这里 |
| --- | --- |
| 要替代哪些日常任务，哪些事有意不做？ | [产品需求](https://github.com/ChinaYong/QingDock/blob/main/docs/requirements.md) |
| 配置、插件、基座怎么选，在哪里改？ | [宿主架构与扩展边界](https://github.com/ChinaYong/QingDock/blob/main/docs/architecture.md) |
| 这次改动要验哪些成功和失败场景？ | [工作流验收用例](https://github.com/ChinaYong/QingDock/blob/main/docs/workflow-acceptance.md) |
| 怎么判定更快、省资源、好看？ | [同机任务与质量对照](https://github.com/ChinaYong/QingDock/blob/main/docs/quality.md) · [视觉与交互](https://github.com/ChinaYong/QingDock/blob/main/DESIGN.md) · [认可的 v03 原型](https://github.com/ChinaYong/QingDock/blob/main/docs/design/QingDock-UI-v03.pen) |

## 构建与验收

Windows 安装 Rust stable（MSVC）和 C++ Build Tools；在仓库根目录运行 `cargo test --locked --manifest-path rust/Cargo.toml`。详见[构建、运行和证据范围](https://github.com/ChinaYong/QingDock/blob/main/docs/architecture.md#构建与核对)及 [Windows 构建记录](https://github.com/ChinaYong/QingDock/actions/workflows/windows.yml)。普通 CI 的便携包不是正式发布；真实 Tabbit、Explorer、物理输入以及同机性能不能用托管绿灯代替。[旧文档与版本说明](https://github.com/ChinaYong/QingDock/blob/main/docs/archive/README.md)

宿主界面统一使用 Win32，当前交互目标为 v08。[技术选型](docs/adr/0001-win32-frontend.md) · [v08 交互原型](docs/design/README.md)

组装可选 Windows x64 离线语言包时，运行 `python tools/build-offline-translation.py <QingDock.exe 所在目录> --cache <下载缓存目录>`。脚本下载并校验固定版本的运行时和模型，在程序旁生成 `offline-translation/`。Python 仅用于组装，语言包自带运行时。
