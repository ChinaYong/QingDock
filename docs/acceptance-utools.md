# 随包检查：在自己电脑上比较两款启动器

用相同测试内容、相当的插件／手势配置，轮流只运行一款。先做“搜应用并打开”和“在原处划词、选动作”各一遍。记实际完成没有、按键与切窗次数、焦点是否保留；不对等的功能标“不适用”，不写成谁更快。

想看内存，可在本包根目录的 Windows PowerShell 运行：

```powershell
.\tools\Measure-Launcher.ps1 -Names QingDock
# 完全退出轻坞，另开 uTools，在同等状态下单独量第二轮：
.\tools\Measure-Launcher.ps1 -Names uTools
```

脚本只采指定同名进程。记录稳定托盘空闲和完成同一任务收起后的状态；核对两边辅助进程，缺失的 PID 或采样不能算零。Private Working Set 是此刻私有驻留，Private Bytes 是私有提交，普通 Working Set 还含共享页。脚本不测从热键到屏幕的延迟；包体积也不是运行内存。

[完整对照方法及视觉检查](https://github.com/ChinaYong/QingDock/blob/main/docs/quality.md) · [旧版本对照日志](https://github.com/ChinaYong/QingDock/blob/main/docs/archive/README.md)
