# QingDock 开工规则

- 当前里程碑与实现、验收进度见 [实施路线图](docs/roadmap.md)，技术边界与阶段证据见 [宿主架构](docs/architecture.md)。保留 Rust + Win32、公开 v1 协议及既有验收边界；独立功能扩张、框架迁移、发布按架构决策门和授权执行。
- 开工先读 [架构路线与现状](docs/architecture.md)、[验收契约](docs/workflow-acceptance.md) 对应的用例；改动用户可见行为时，再核对 [需求分析](docs/requirements.md) 对应的入口、优先级和非目标；涉及已发布扩展协议才读 [插件 API v1](docs/plugin-api.md)，涉及视觉才读 [DESIGN.md](DESIGN.md)。先说清目标、非目标和验收编号，不要求全量加载所有参考。
- 改动按单条工作流纵切。一个动作可经不同入口匹配；区分发现、预览、执行、界面和管理。保留 H1 的 Home/Pick 共用纯 Rust 候选合成，不另建注册表或在两个窗口里重写排序。参考 uTools 的实际操作体验并独立实现；插件包不要求兼容，见 [需求边界](docs/requirements.md#不做什么)。
- 业务边界优先加 Rust 可测试用例；适配 Win32 焦点、IME、DPI、UIA 或打包时，按需引用 [windows-native](https://github.com/Destro01400/windows-native)；界面布局和状态审查按需引用 [better-design](https://github.com/Moddingflow/better-design)。两者是评审参考，不是要求运行第三方脚本或采用模板。默认不安装、不加载无关 Skill。
- 保留数据边界：查询、预览、刷新或启用不执行第三方程序、不上传选区；执行前检查候选仍有效并使用本次输入。不得让密钥进入配置导出、日志或 CI；测试只使用合成数据或获明确授权的范围。
- 改完按对应阶段记录纯 Rust、托管 Windows 与实机三类证据。先验证 `cargo test --locked --manifest-path rust/Cargo.toml`；只在获准范围运行 Windows CI。物理鼠标、跨应用划词、Explorer、DPI 和同机性能未实测就标注未验证。提交可回退，不强推；无独立授权不合并、不打标签、不发 Release。
