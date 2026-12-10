# QingDock 开工规则

- 当前阶段：**架构评审，不做功能实现或框架迁移**。等产品边界确认后再实施。现有 Rust + Win32 保留；不要恢复旧 C# 或自行选择 WinUI 3。
- 开工先读 [架构草案](docs/architecture.md)、[验收契约](docs/workflow-acceptance.md) 对应的用例；涉及已发布扩展协议才读 [插件 API v1](docs/plugin-api.md)，涉及视觉才读 [DESIGN.md](DESIGN.md)。先说清目标、非目标和验收编号，不要求全量加载所有参考。
- 改动按单条工作流纵切。一个动作可经不同入口匹配；区分发现、预览、执行、界面和管理。不要把业务规则分别写进两个页面，也不要因追求对照就复制 uTools 内部实现或兼容其插件包。
- 业务边界优先加 Rust 可测试用例；适配 Win32 焦点、IME、DPI、UIA 或打包时，按需引用 [windows-native](https://github.com/Destro01400/windows-native)；界面布局和状态审查按需引用 [better-design](https://github.com/Moddingflow/better-design)。两者是评审参考，不是要求运行第三方脚本或采用模板。默认不安装、不加载无关 Skill。
- 保留数据边界：查询、预览、刷新或启用不执行第三方程序、不上传选区；执行前检查候选仍有效并使用本次输入。不得让密钥进入配置导出、日志或 CI；测试只使用合成数据或获明确授权的范围。
- 改完先验证 `cargo test --locked --manifest-path rust/Cargo.toml` 并检查 Windows CI。需要实机的鼠标、跨应用划词、Explorer、DPI 和同机性能，要写明尚未验证，不把合成测试当实机。提交应可回退，不强推；无独立授权不打标签或发 Release。
