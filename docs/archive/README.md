# 历史资料：只在追溯时读

仍在生效的口径分别是[需求](../requirements.md)、[架构](../architecture.md)、[路线图](../roadmap.md)和[验收](../workflow-acceptance.md)。这里保存旧材料的**固定版本入口**，避免同一段旧日志在主线和便携包里再维护一份。旧提交可以按原样查看、下载或从 Git 找回；不要把其中的计划、截图说明或 CI 结论当成今天的行为。

| 历史材料 | 保留它是为了什么 | 今天去哪里 |
| --- | --- | --- |
| [原 S1–S5 实施清单](https://github.com/ChinaYong/QingDock/blob/82d35d7c65780a77d938ca4a0bfab9845756bbe8/docs/implementation-plan.md) | 保留旧清单最后状态（13 项勾选、31 项未勾选），含 #546、#549、#553、#555 和 #557 的限定范围证据。旧清单的「下一批」已失效 | [当前队列](../implementation-plan.md#当前队列) · [证据与缺口](../roadmap.md) · [稳定用例编号](../workflow-acceptance.md) |
| [早期 uTools 对照和 0.4–0.7 候选日志](https://github.com/ChinaYong/QingDock/blob/db7ad13df28de76fae1e39d5ee835aa5ee0ee9fe/docs/acceptance-utools.md) | 早期按版本累计的对照、已消失的旧编辑操作、原测量口径 | [同机比较](../quality.md)；便携包中的同名文件只供实测上手 |
| [夜间重构矩阵](https://github.com/ChinaYong/QingDock/blob/db7ad13df28de76fae1e39d5ee835aa5ee0ee9fe/docs/acceptance-refactor.md) | 早期需求截图的文字映射、旧迭代与曾经的升级建议 | [当前整组选区与返回用例](../workflow-acceptance.md)、[保留旧目录的升级办法](../guide.md#升级与退回) |
| [旧架构与构建证据](https://github.com/ChinaYong/QingDock/blob/db7ad13df28de76fae1e39d5ee835aa5ee0ee9fe/docs/architecture.md)、[逐项工程验收记录](https://github.com/ChinaYong/QingDock/blob/db7ad13df28de76fae1e39d5ee835aa5ee0ee9fe/docs/workflow-acceptance.md) | 追溯 H1–H3 的历史运行、曾经覆盖到的窄用例和未解限制 | [现行架构](../architecture.md)和同一提交的实际构建，不引用旧绿灯代验新修改 |
| [旧版完整操作说明](https://github.com/ChinaYong/QingDock/blob/db7ad13df28de76fae1e39d5ee835aa5ee0ee9fe/README.md)、[早期视觉迭代](https://github.com/ChinaYong/QingDock/blob/db7ad13df28de76fae1e39d5ee835aa5ee0ee9fe/DESIGN.md) | 历史界面字段、旧设置路径和更改理由；并非所有建议仍适用 | [使用指南](../guide.md)、[视觉说明](../../DESIGN.md)、[v03 设计稿](../design/QingDock-UI-v03.pen) |
| [按标签的发布说明](../releases/) | 每个版本当时交付了什么；发布工作流按标签名直接读取原路径 | 看某个发行包就查对应标签；看主线进度去[路线图](../roadmap.md) |

今后不在需求、架构和验收表后追加“某晚修复／某 CI 通过”。公共契约发生变化才改正文；日常实现过程留在提交和构建记录里，已发布版本说明保留原址。拼音依赖的[第三方声明](../third-party-pinyin.txt)属于随包材料，不作日志清理。
