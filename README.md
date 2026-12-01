# HDR 截图

Windows 原生 Rust 截图工具。开启 HDR 玩游戏时，仍可保存或复制普通 SDR（sRGB）图片。截图和标注在本机处理。

## 使用

运行自己编译的 HDR Snip，程序会驻留在 Windows 托盘。默认按 **Alt+S** 冻结鼠标所在的显示器。单击高亮的窗口选择它，或拖动鼠标框选任意区域。

选区工具栏提供 **矩形、椭圆、箭头、画笔、马赛克、文字**。选择工具后在图上拖动。用文字工具时，单击即可在图上输入，编辑边框随文字变化。按 Enter 或点击边框外确认，Shift+Enter 换行，Esc 取消本次输入。下方可换颜色和粗细，文字工具的粗细选项对应字号。切回 **选区** 工具可以移动或缩放选区。标注保留在原画面坐标，输出时裁剪到当前选区。

| 操作 | 快捷键 |
| --- | --- |
| 冻结画面并开始截图 | Alt+S（可自定义） |
| 选择工具 | 1 到 7，顺序与工具栏一致 |
| 撤销或重做 | Ctrl+Z / Ctrl+Y（也可 Ctrl+Shift+Z 重做） |
| 将标注后的截图复制到剪贴板 | C、Ctrl+C 或 Enter；选区工具下也可双击选区 |
| 保存 PNG 并复制到剪贴板 | S 或 Ctrl+S |
| 全屏选区 | F |
| 取消截图 | Esc 或右键 |
| 用键盘操作标注栏 | Tab / Shift+Tab 切换控件，Enter 执行 |

右键托盘图标选择 **设置快捷键**，输入如 Alt+S 或 Ctrl+Shift+F9。配置按 Windows 用户保存在 %LOCALAPPDATA%\HDR Snip\hotkey.txt。注册新组合键失败时，会提示原因并保留原设置。托盘还提供立即截图、暂停快捷键和退出。

## 编译

使用 Rust stable 和支持对应目标的 Windows 构建工具（MSVC 或 GNU）。程序图标由 Windows SDK 的资源编译器生成，GNU 工具链也支持使用 windres。执行 **cargo build --release --locked**。

运行 target\release\hdr-snip.exe 即可使用便携版。如果同时启动了上游旧版，先退出旧版托盘进程。仓库中的安装脚本用于需要全体 Windows 用户自启的场景。

HDR 采集沿用上游的 Windows Graphics Capture，通过 Windows 的 SDR 白点将 scRGB 映射到 sRGB。游戏高亮超过可显示范围时仍可能损失细节。独占全屏采集异常时可尝试无边框窗口模式。

基于 [Junior774 的 HDR Snip](https://github.com/Junior774/hdr-snip)，按 [MIT 许可证](LICENSE) 分发。
