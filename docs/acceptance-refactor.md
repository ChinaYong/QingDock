# 随包检查：两个入口能不能用

这份短单随 Windows 便携包分发，保留原文件名以兼容现有打包流程。它给试用者做实机检查，不是功能通过记录。

1. 解压到新目录，运行 `QingDock.exe`。用首页热键（默认 `Ctrl+Shift+Space`）搜 `sys`；切到记事本，确认首页收起。用同一热键回来时应保留原查询，再按 Enter 检查不配模型也能查看本机资源。
2. 在记事本选一段无敏感内容的文字，保持前台、移开指针。分别用 `Ctrl+Alt+Q` 和物理侧键长按试一次。面板摘要应正确，不补按首页热键。侧键呼出时，点窗外应收起面板，实际点到的窗口应收到第一次点击。
3. 在 Explorer 选自己创建的一个文件和一个带点的目录，唤出面板，单击一次「复制路径」。只在本地核对顺序和数量、原窗口是否仍在前台。不要把测试路径发给别人。
4. 若失败，只记录包短提交号、Windows／应用版本、哪种入口、预期与实际；不要发选区原文。浏览器、IME 和显示缩放分别记录，记事本通过不替它们通过。

[现行全部验收用例](https://github.com/ChinaYong/QingDock/blob/main/docs/workflow-acceptance.md) · [旧夜间矩阵及替代说明](https://github.com/ChinaYong/QingDock/blob/main/docs/archive/README.md)
