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
- Results use native report rows with 28 px application icons or compact 152 × 56 px tiles.
  The two layouts share the same ranking, keyboard, right-click, and activation rules.
  At narrower widths there are fewer columns, rather than smaller labels. When needed,
  the full name remains available to the native control and its accessibility provider.
- Blank search shows only applications opened from QingDock; blank history has a clear
  empty state. While icon extraction is pending, a small generic app icon preserves
  layout, and icon completion never rebuilds rows or repositions the scrollbar.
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
