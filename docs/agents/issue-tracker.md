# 任务跟踪

任务、缺陷和规格使用 `ChinaYong/QingDock` 的 GitHub Issues。开发顺序见[实施计划](../implementation-plan.md)。首次写入前核对目标仓库，使用 `gh` 时可通过 `--repo ChinaYong/QingDock` 显式指定。

## 常用操作

- 查找任务用 `gh issue list`，按状态或标签筛选。读取详情用 `gh issue view <编号> --comments`。
- 技能要求发布任务时创建 Issue。多行正文用 `gh issue create --title "标题" --body-file <文件>`。
- 分诊使用[标签映射](triage-labels.md)。关闭 Issue 前先评论处理结果。
- 拆分任务时使用 GitHub 子 Issue，前置依赖使用 GitHub 原生依赖。相关功能不可用时，在正文用 `Part of #<编号>` 或 `Blocked by: #<编号>` 记录关系。前置任务全部关闭后，依赖任务可开始。
- `wayfinder` 用带 `wayfinder:map` 标签的 Issue 记录计划，用子 Issue 记录各项任务。按计划顺序选择首个未分配、未关闭且前置任务已完成的子 Issue。

## PR 分诊入口

**PRs as a request surface: no.**
