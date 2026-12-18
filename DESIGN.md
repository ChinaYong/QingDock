# QingDock launcher design

The launcher is a compact desktop tool drawer: search comes first, familiar app icons
identify results, and management stays in menus rather than competing with the query.
Reference: the user's uTools screenshots for search-first layout and visible icons;
Windows/File Explorer for native selection, scrollbars, DPI, and keyboard control. Keep
the distinct blue-gray QingDock palette and the native Rust shell, without a web runtime.

| Role | Dark | Light |
| --- | --- | --- |
| Backdrop | #111622 | #F4F7FC |
| Input and menu surface | #1B2435 | #FFFFFF |
| Selected surface | #2A3954 | #DBE9FF |
| Control outline | #687A98 | #6C7D97 |
| Main text | #F2F6FD | #13223A |
| Secondary text | #A8B8D1 | #48566B |
| Accent | #91B9FF | #24509F |

- Microsoft YaHei UI, 15 logical px for main text; 16 px gutters, 4 px spacing base,
  12 px search radius and 10 px command radius. Common Controls owns result selection,
  focus visuals and the vertical scrollbar; the app does not paint a replacement thumb.
- Results use native report rows with 26 DIP icons or 84 DIP grouped cards with
  36 DIP icons above the names. Grouped reserves room for the native scrollbar,
  uses up to six columns, and reduces the column count when space is tight.
  Both layouts retain the full native item name for label tips and accessibility.
  The result action and its ranking are shared across layouts.
- Change the result layout through 轻坞 → 设置 → 常规 → 结果布局, then save.
  When opening settings from Home, switching the layout preserves the selected
  target while it still matches, even with identical display names. A removed
  target remains unselected. Resizing never runs an action.
- Blank search shows only applications opened from QingDock; blank history has a clear
  empty state. Pending results share one generic app image slot, preserving layout
  without copying placeholders per row. A ready icon switches only its own row;
  completion never rebuilds rows or repositions the scrollbar.
- Enter opens the selected result; Esc dismisses; opening an app is never triggered by
  hovering or by changing layout. Keep launch/scroll motion native and avoid decorative
  animation. High contrast uses Windows colors. Light/dark/system are launcher options.
- Acceptance: 100% screenshot of list + tile, keyboard activation in both modes, app
  lookup and icons, scroll position across unchanged results, 125/150/200% Windows
  display checks, system contrast, and a physical wheel/thumb drag on a real PC.
  CI fixture captures and native automation do not replace the last three device checks.

Workflow references: [Better Design](https://github.com/Moddingflow/better-design)
for the design contract and real-window validation; [Windows Native](https://github.com/Destro01400/windows-native)
for semantic tokens, DPI, native control behavior and profiling discipline.

## 2026-12-08 workflow refactor

> 历史记录：下文保留当时的重构提案与夹具检查，不是现行规范。视觉以 [v03 原型](docs/design/QingDock-UI-v03.pen) 为准，当前行为以 [需求分析](docs/requirements.md) 和 [双入口验收契约](docs/workflow-acceptance.md) 为准。

- 键盘入口按图 1 和图 2 把输入框置顶，配置入口固定在右侧；输入类型决定候选。空白界面仍遵循「只保留最近使用」。有匹配的插件预览时，候选下方留出 116 DIP，内容限纯文本和一个明确动作；没有预览则让出空间。颜色使用现有轻坞语义色，不复制 uTools 品牌或依赖。
- 鼠标入口保持指针旁小窗。选区匹配与视图渲染分开；有对象时显示对应动作，无对象时显示固定入口。侧键、热键及鼠标长按时长保留原设。窗口唤醒和文本取得分别验证，真实鼠标设备与跨应用场景人工复验。
- 依图 3–8，在同一宿主中管理偏好、模型、预设、指令、本地启动与插件。640 DIP 起固定分类；窄窗切换原生选择框。页脚保存与取消统一；配置不带账号、商店或团队。使用暗、亮、系统以及 Windows 高对比语义色。路径/接口用水平滚动单行编辑，长提示与逐行参数使用多行，密钥遮蔽。
- 本轮明确不使用 Electron/WebView2、不后台运行每个插件，也不重扫磁盘。对照 Better Design 的入口—操作—反馈—恢复流程与 Windows Native 的键盘、焦点和 DPI 检查；100% CI 截图不是多倍率和物理鼠标验收。

Windows fixture review checklist: the search surface intentionally has no legacy caption;
resize borders and a small drag area stay native. Management chrome and panel controls
use their current semantic palette and real labels; high-contrast stays system-owned.
Check text legibility for dark settings toggles, and assert the compact empty state's
Back control is visible inside the window, in addition to inspecting a forced redraw.

Following figure 1, a short native result set keeps the preview immediately below
its last row or tile. Measure native bounds for at most eight unscrolled results;
longer or partially visible results keep the standard scrollable viewport. Layout
changes stay inside the existing window, with unchanged search position and focus.
