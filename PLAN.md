# 工具箱与桌面对话

## 已完成

- [x] 核对原有会话分组、原生续聊、折叠、排队和中断逻辑。保留 Enter 发送或排队、Shift+Enter 换行、Esc 中断。
- [x] 对照 `vls-add.sh` 和 VideoLoopSaver 的扫描规则，确认输出预设、视频库目录与选片文件的归属。
- [x] 屏保转码。原生窗口输入中文带空格路径，640×480 MPEG-4 + AAC 转成 2560×1664 HEVC Main、hvc1、yuv420p，无音轨。同名文件和 `.selection` 字节不变，换源残留从 True 变成 False，坏文件显示 FFmpeg 原因。输入框在转码期间只读，结束后可编辑。见 `accept.fe2T97/` 和 `after-ojcitekc/`。

- [x] 会话与输入。调整项目分组、选中态、空白页和输入卡。生成时突出停止按钮，底栏显示进度，完成后恢复末轮指标。480 像素离屏窄栏确认发送按钮下方显示 `MCP 2`、`70%`、`30%`。见 `review.OGZ4GQ/final/chat-narrow.png`。
- [x] 消息与代码。参照 Still Glass 调整提问气泡、轮次栏和行号。展开时只显示一次问题，收起后保留摘要与实时状态。正文与侧栏同号，代码小一号。
- [x] 使用说明。`README.md` 已说明屏保转码、续聊、排队、撤回与停止操作。

## 验收记录

- 代码卡片裁剪导致实际高度不足，无障碍树可读到代码，屏幕却不显示。失败见 `review.OGZ4GQ/visible.log` 和 `pi-kg5uc5sw/dark.png`。改由外层绘制一次底色，正文自然撑开。复核 `pi-iiod1wwq/light.png` 和 `dark.png`，两种主题均显示三行代码、行号和后续正文。原生窗口保持 1220×810，窄栏另用离屏测试。
- 本机 Pi 配合回环服务，实窗验证导入、设置返回、换行、发送、收起时显示思考状态、排队展开、撤回修改和继续。按 Esc 后 0.35 秒观测到停止，恢复后按顺序发送两条消息，草稿保留。见 `review.OGZ4GQ/window-final.log`。
- `cargo test --locked --workspace -j 2` 共 382 通过、0 失败、17 忽略。另跑真实 HEVC 转码及 Pi、Claude Code、Codex 原生续聊隔离回环，均通过。见 `review.OGZ4GQ/workspace-final.log`、`review.OGZ4GQ/resume.log` 和 `accept.fe2T97/probe.log`。

本机验证材料保存在 `target/verification/dog-video.Ti5PIH/`，使用独立数据目录和合成样本。

## 全项目性能计划

同一份输入、相同操作对比新旧发布版。先核对业务结果、可见内容和交互，再看响应时间、进程 CPU 时间、峰值 RSS 和单次操作累计申请的堆内存。后两项分开计量，不把减少临时分配当作常驻内存下降。每次只改实测热点，不降低显示质量，不改数据格式、保存时机或权限边界。

1. **会话查找、全局搜索、记账、待办**。已完成四处优化，数据见下。普通长会话滚动单独跟进，先量排版、绘制和节点构建各占多少，再决定改哪里。
2. **桌面启动、切页与空闲**。13 个页面在关闭动效的离屏测试中均未连续请求重绘。显示桌宠时约 35 秒后进入休息，隐藏后设置页的 100 毫秒唤醒也在字体加载完成后停止。接下来分开测加载、首帧和重复切页，解锁后核对原生窗口空闲 CPU、滚动和常驻内存。
3. **工具台、资料库、音视频**。测大文本输入、筛选、预览和媒体任务结束后的资源回收。比对转换结果、筛选顺序和草稿，检查文件句柄及子进程。
4. **用量看板、文件、Git、终端**。区分首次加载、重复打开和增量更新，核对统计值、命中位置、差异顺序和终端输出，检查关面板后的占用。
5. **存储、备份恢复及长时间运行**。用隔离合成库测试读写、备份恢复和反复切页，前后逐项核对数据、内存、句柄和交换空间。单个测试进程超过 512 MiB 或交换空间增长即停。

### 高频操作实测

M2、16 GB，发布版离屏测试，三轮取中位数。以下依次为单帧或单次查询的耗时中位数、平均进程 CPU 时间、测试进程峰值 RSS。累计申请量由单独的计数构建测量。

- 记账首页，1 万笔流水。月度汇总时按原日期、时间和下标顺序只保留最近五笔，不再整表排序。耗时 1.149 → 0.094 毫秒，CPU 1.162 → 0.094 毫秒，RSS 26.67 → 25.98 MiB，累计申请 262985 → 913 字节。
- 待办日历，1 万条不同日期的任务。只统计当前 42 格，仍按筛选后的原始日期字符串匹配。耗时 1.553 → 0.463 毫秒，CPU 1.557 → 0.469 毫秒，RSS 30.08 → 29.67 MiB，累计申请 932369 → 612369 字节。
- 会话查找，100 轮、仅末轮命中。复用当前查询的轮次索引，输入变动而索引尚未刷新时沿用原扫描。耗时 3.731 → 1.514 毫秒，CPU 3.748 → 1.540 毫秒，RSS 32.36 → 32.20 MiB，累计申请 12304347 → 162189 字节。
- 全局搜索，10 条长会话、返回最近 8 条。摘要按字符读取，保留换行归一化和大小写展开后的原文位置。词在回答末尾时，耗时 16.191 → 14.234 毫秒，CPU 16.280 → 14.327 毫秒，RSS 12.25 → 8.20 MiB，累计申请 38001104 → 4708872 字节。仅标题命中时，耗时 2.526 → 0.0025 毫秒。
- 交替运行新旧版各六次，5 笔流水及 12 条待办分别慢 0.65 和 0.90 微秒，日历每帧多申请 2048 字节。未开查找的 1000 轮滚动耗时 17.35 → 17.57 毫秒，每帧仍申请 868396 字节，未确认提速。
- 57344 组摘要对照一致。两种主题下查找逐帧核对 128 组界面及 6 组计数，另核对 14 组日历日期与筛选组合。正式源码定向测试 121 通过、0 失败、5 忽略，发布构建通过。原始记录见 `target/verification/perf-sweep.rQCSODVE/` 的 `stats-final.log`、`pairs.log`、`equiv-last.log` 和 `official/run.log`。以上不代表原生窗口帧率或整应用常驻内存。

## 下一阶段（自用，内存优先、界面丝滑）

参考 winc 0.4.0（`/Applications/winc.app`，GitHub `DEEIX-AI/Winc`，同为 Rust + CPUI）。它是 GPL-3.0-or-later，本项目是 MIT，只借鉴做法，不复制代码。

1. 补顺对话渲染。现状：`markdown.rs` 的 `prose`、`inline` 每帧重新扫描整段文字，代码块每帧重新分词。做法：参照 winc 的 `winc-typeset`，按内容哈希与排版条件缓存解析和分词结果并设字节上限；补齐 GFM 表格、任务列表、链接、分隔线。验收：先测改动前后长会话每帧耗时与内存，缓存失效行为有回归用例。
   - 已完成实现：`Typeset` 缓存（键含内容哈希、长度、语言、换行、字号与缩放，4 MiB 上限按插入顺序淘汰）+ GFM 四类元素。
   - 基准 `long_answer_frame_cost`（120 段正文 + 300 行代码）：debug 每帧 7.51 ms → 5.39 ms，release 2.24 ms；RSS debug 31840 → 32432 KB，release 25896 KB。
   - 回归：`ai::messages::markdown` 7 通过 1 忽略，消息与输入区 5 条定向回归全部通过。
   - 已看离屏截图 `target/verification/phase1/gfm.png`；原生窗口像素复核待做。
2. Markdown 所见即所得。参照 `winc-app/src/view/preview/markdown.rs` 与 `winc-preview` 的 `SourceMap`（显示文字与原文位置对照），在输入框编辑时实时渲染，光标与选区映射回原文。
   - 现状：cpui 0.4.3 的 textarea 只支持背景高亮，不支持按行内样式重写文字；winc 的就地编辑靠 `ui.custom_area` + 自绘 `cpui_render::Frame` + 自建排版/光标/选区/IME（winc-app `preview/markdown/` 约 1 万行）。
   - 先做（已做）：输入区上方实时渲染草稿的 Markdown 预览，复用消息区渲染与 `Typeset` 缓存；纯文本不显示预览。
   - 后做：若预览不够用，再评估 `custom_area` 就地编辑（自建光标映射），预估工作量大，不与终端等五项并行。
3. 之后五项，参照 Kettu：终端、文件与 artifacts、Git 集成、记忆库、会话生命周期治理。不做浏览器、多会话编排、桌面控制、远程、扩展市场、通知、额度账号、多语言。
   - Git 集成（只读）已做：`src/ai/git.rs` + 会话头部「仓库改动」按钮；分支、上游 `+n −m`、已暂存/未暂存/未跟踪分组，点文件展开 hunk diff（复用 `Change::show`），单文件 64 KiB、合计 256 KiB 上限，后台线程加 `mpsc::try_recv`，只调只读子命令。9 条单测 + 3 条 UI 测试通过，截图 `target/verification/phase3/git-panel-{light,dark}.png`。
   - 原生窗口复核受阻：当前 macOS 会话已锁屏（frontmost 为 loginwindow，AX 只暴露菜单栏，CGEvent 点击不生效），待解锁后补测。
   - 项目文件（只读）已做：`src/ai/files.rs`，懒加载目录树、md 渲染/代码预览、128 KiB 截断、二进制识别、拒绝 `..`/符号链接逃逸；目录树与预览合计不超窗高一半；`open` 走后台线程。7 单测 + 6 UI 测试通过，截图 `target/verification/phase3/files-panel-{light,dark}.png`。
   - 运行命令（非交互）已做：`src/ai/terminal.rs`，`sh -lc` 在会话 cwd 执行，stdout/stderr 合流仅留尾部 64 KiB，停止时 killpg，切会话停旧命令。7 单测 + 2 UI 测试通过，截图 `target/verification/phase3/terminal-panel-{light,dark}.png`。
   - 三个面板改为互斥展开（开一个自动收起另一个和会话操作），且打开时按钮组改为描边态提示当前展开项；release 无编译警告（`terminal::Panel::status` 改为仅在测试可见）。`cargo test --locked --workspace -j 2` 共 428 通过 0 失败 18 忽略。
   - 内存实测（release 二进制，隔离数据目录，空闲 4 秒后 `ps -o rss`）：短对话 98240 KB，120 段加 300 行代码的长对话 96592 KB，长会话不抬高常驻。
   - 不做：记忆库（三家 CLI 各自已有本机记忆，重复注入反而打架）；会话空闲释放（`src/ai/runtime.rs` 每轮结束在 Drop 里 killpg 并 wait，无常驻进程）。
4. 默认窗口与启动页。`src/main.rs` 按 `NSScreen.visibleFrame` 取宽 0.82、高 0.86，夹在 1010×660..1480×960 并 `centered()`；本机 1880×1222 屏实测窗口 1480×960、起点 (200,100)。启动页改为 `chat`，依赖首页初始化的 3 条旧用例显式置回 `home`。布局结构不动：对话页已是 64px 轨道 + 项目会话栏 + 对话区，放大窗口后对话区约 1150px。
5. 三个面板真实环境端到端离屏用例（`src/ai/mod.rs` 测试段）：临时 git 仓库验证分支/分组/展开 diff/刷新/切会话；临时目录验证懒展开、md 渲染、二进制与 128 KiB 截断；真实 `printf` 与 `sleep 5` 验证运行与停止。均未发现实现缺陷。全仓 432 通过 0 失败 19 忽略。

6. 全局搜索（⌘K）纳入 AI 会话。`Assistant::search_chats` 大小写不敏感匹配标题与各轮问答/错误，给命中前后约 20 字的 snippet（去换行、截断加「…」），倒序列最多 8 条并带归档标记；`Assistant::open_chat` 复用 `select_chat`，同时切到对应归档列表、清空侧栏筛选并展开所属项目。`catalog.rs` 在「快捷入口与资料」之后渲染同款卡片，点击进对话页；命中结果按查询词缓存在 `Desktop.chat_search`，同一搜索页重绘时不重扫。离开搜索页时，`Desktop::leave_search` 重置会话结果与项目文件查询。离屏回归确认，恢复归档或新增项目文件后再搜同一词，归档标记和文件列表都会更新。新增 3 条单测 + 1 条 UI 用例（明暗 × 842/480 不溢出，含归档命中）与 1 条 ignored 截图用例（`target/verification/phase4/search-chat-{light,dark}.png`，浅色已核对）。全仓 436 通过 0 失败 19 忽略。

7. 输入区就地 Markdown 所见即所得编辑。新增 `src/ai/editor.rs`，用 `cpui::custom_area` 加 `App::paint` 通道自绘多行编辑器，替换 `src/ai/composer.rs` 的 textarea 与上方只读预览（`Composer::preview`、`markdown::preview_cached`/`has_markdown`/`next_preview_fence` 等不再被引用的代码一并删除）。功能：源码为准、活动行与选区行显示源码、其余行隐藏标记并就地渲染（标题、粗斜体、行内代码、删除线、链接、列表、任务框、引用、分隔线、围栏代码），输入法预编辑与提交、`set_ime_caret`、鼠标点击/拖拽/双击选词、Shift 扩选、按词与上下左右、Home/End、Cmd+A/C/X/V、撤销重做（连续输入合并）、1 到 6 行并按光标滚动、会话切换重置状态。cpui 0.4.3 的 `custom_area` 不提供无障碍 SetValue 通道，`desktop::ai_settings_back_returns_to_chat_on_narrow_window` 改用真实键盘输入路径，其余断言不变。截图 `target/verification/phase5/editor-{light,dark}.png` 已核对（明暗各 842×900）。全仓 443 通过 0 失败 20 忽略，无编译警告。
   - 过程：旧子代理（ltai-copy/NCE-deepseek-flash）额度 403 中断，已写出的 `editor.rs` 由新子代理（tianfu/DeepSeek-Flash）接续编译接入与测试。
   - 实测限制：cpui `custom_area` 无法接收无障碍 SetValue；原生窗口的输入法候选窗位置与真实观感待解锁后复核；编辑器内 Markdown 是轻量解析，不含表格渲染（表格仍按源码显示）。
   - 性能：编辑器加了文档解析与布局两级缓存（各留最近 8 份，键含草稿哈希与长度、活动行集合、宽度、字号与主题色）。`editor_long_draft_frame_cost`（10 KB、180 行草稿，debug 离屏）从 3.19 ms/帧降到 0.26 ms/帧。全仓 444 通过 0 失败 21 忽略。

8. 原生窗口真实启动复核与编辑器表格。release 二进制在隔离数据目录启动，CGWindowBounds 实测 1480×960、原点 (200,100)，截取整窗 `target/verification/phase6/native-launch-half.png` 核对：启动直接进 AI 对话空状态，输入卡、会话栏、底栏与比例正常。编辑器补 GFM 表格就地渲染：非活动表格隐藏管道与分隔行、按列宽对齐并遵守列对齐，表头加粗；列数不一致或总宽超限退回源码；光标进入整块显示源码。`build_layout` 标为测试专用，release 构建零警告。截图 `target/verification/phase6/editor-table-{light,dark}.png`；全仓 450 通过 0 失败 22 忽略。

## 后续需求（对照 Kettu 32 个本地化命名空间与 winc 排版引擎，2026-12-31 定）

按推荐顺序，一项一项做，做完一项全仓测试并通过后进下一项。

1. 编辑器查找替换与草稿全屏展开（winc 路线）。Cmd+F 查找条：输入查找词、高亮全部命中与当前命中、Enter/Shift+Enter 上下跳转、显示 n/m、Esc 关闭；替换行支持替换当前与全部并可一次撤销；草稿可全屏展开编辑（输入卡拉伸、编辑器内滚动），发送与停止按钮仍可用。
   - 已完成。`src/ai/editor.rs` 查找状态、大小写不敏感的字符边界匹配、首尾循环、当前命中选区、替换当前与全部替换一步撤销、展开行数（窗口高约 66% 扣开销）；`src/ai/composer.rs` 查找条与替换条、Cmd+F/Ctrl+F/Cmd+Alt+F、工具栏 Expand 按钮。截图 `target/verification/phase7/find-replace-{light,dark}.png`、`expanded-editor-{light,dark}.png` 已核对。全仓 461 通过 0 失败 25 忽略，release 零警告。
   - 未实测：运行态（加入队列/停止）下展开高度，测试环境无可控 Run 夹具。
2. 每轮请求明细（Kettu `requests` + `usage`）。用量看板里能点开某一轮，查看 token 拆分、缓存读取、耗时与所用 Agent/模型。
   - 核对现状后取消：用量看板的「明细」已逐条列出来源、Agent、模型、项目、时间、净输入/缓存读/缓存写/输出 Token、请求数与费用（上限 20 条可导出 CSV）；对话消息里每轮已通过 `metrics.show` 显示 Token 拆分与耗时（`Turn.metrics`、`Turn.elapsed_ms`）。没有额外缺口，不做重复入口。
3. Git 面板补只读 PR/CI 状态（Kettu `git.json` 的 checks/PR 卡片），只调只读命令，不引入写操作。
   - 已完成。`src/ai/git.rs` 新增 `PullRequest`/`CheckCounts`/`ReviewDecision`，后台线程只读执行 `gh pr view --json ...`（PATH 补常见目录、10 秒超时 kill 并回收、输出限 64 KiB），面板打开与刷新时取，切会话清空；`src/ai/workspace.rs` 在分支行下方渲染紧凑 PR 卡片（编号标题、生命周期与检查徽章、评审中文状态、四类计数），无任何写操作按钮。截图 `target/verification/phase7/git-pr-{light,dark}.png` 已核对。全仓 469 通过 0 失败 25 忽略。
   - 未实测：真实 GitHub PR（测试用假 `gh` 样本）与 Finder 极简 PATH 下的手工验证。
4. 交互式终端（winc-pty、Kettu `terminal.json` 标签页与输出搜索）。把「运行命令」从单条非交互命令升级为可交互、可开多标签、可搜索输出的终端；进程组管理与切换会话停止保留。
   - 已完成。`src/ai/terminal.rs` 常驻伪终端会话 `/usr/bin/script -q /dev/null /bin/sh -i`（独立进程组、stdin 常开、输出尾 64 KiB、killpg 回收、Drop 兜底）；`src/ai/workspace.rs` 改为标签栏（切换/关闭/新建）、搜索框与命中行数、状态行与重新启动/中断 Ctrl+C 按钮、行式说明、历史回翻。截图 `target/verification/phase8/terminal-tabs-{light,dark}.png`、`terminal-search-{light,dark}.png` 已核对；切会话按 pid 校验无遗留 `script`/`sh`。全仓 477 通过 0 失败 25 忽略，release 零警告。
   - 取舍：行式交互，不支持 vim/htop 全屏光标寻址应用；不捕获真实 Ctrl+C 组合键，只提供按钮写入 0x03；伪终端未设 TIOCGWINSZ 尺寸；搜索按行匹配且包含回显的命令行。
5. 定时例行任务（Kettu `routines`）。会引入后台常驻调度，与「内存越小越好」冲突，最后评估。
   - 评估结论：不做。应用只在打开时存在且不常驻后台，定时任务只能开机期间触发，漏触发不补；无人值守自动发起 Agent 请求会产生额度与费用，且当前没有本地审批兜底；实现需要持久化计划、调度线程与结果落盘（未读/归档），成本高于个人自用收益。若以后确实需要，最小形态是打开应用时检查 `下次到期时间` 并在对话里标一条待发消息，由用户点发送。

不做或已排除：记忆库、会话空闲释放、浏览器、桌面控制、远程/SSH、插件市场、通知、账号额度、多语言、artifacts 产物归类、多代理编排。


## 参考项目需求调研汇总（2026-12-31，五份源码报告）

报告与调研对象（均为浅克隆到 `/tmp/research-*` 后读源码，未修改本项目）：

- `target/verification/research/kettu.md`：KettuAI/Kettu，提交 `6073550`（v0.2.4），18 条。
- `target/verification/research/arcmd.md`：Ciao1019/ArcMD，提交 `c4494cb`（Go + MyGo），19 条。
- `target/verification/research/mungbean.md`：znnz-api/Little-Mungbean，提交 `0c91b62`（v1.2.0，模型网关），17 条。
- `target/verification/research/pi-desktop.md`：vastsa/pi-desktop，提交 `c927796`（0.26.0-beta.6），20 条。
- `target/verification/research/winc.md`：DEEIX-AI/Winc，提交 `7344c3e`（0.4.408），20 条。

每条需求带来源文件行号、与本项目现状的关系、落点、成本（S 半天内 / M 1-2 天 / L 多天）与推荐级别；下面是去重后的执行批次。

### 批次 B1：低成本高收益（S 为主，先做）——已完成

实现与验收结果：

- 侧栏状态槽与悬停操作、标题内联重命名与面包屑、终端查找大小写/正则/当前计数：`src/ai/workspace.rs`、`src/ai/terminal.rs`（乙）。
- 输入历史、草稿暂存、队列上移/下移/设为下一轮/移出撤销、上下文占用浮层、运行中改下一轮模型、模型候选过滤、自动配对：`src/ai/editor.rs`、`src/ai/composer.rs`、`src/ai/mod.rs`（甲）。
- 每轮用量胶囊与比例条/悬停明细、24 小时最忙小时与 9 小时带、请求明细「总耗时」列与 CSV：`src/ai/messages.rs`、`src/ai/dashboard/*`、`src/ai/usage.rs`（丙）。
- 全局搜索多词 AND 与命中高亮、AI 设置页复制诊断摘要、字号 12–28 与行距 1.2–2.2 步进器：`src/desktop/catalog.rs`、`src/desktop.rs`、`src/desktop/appearance.rs`、`src/ai/messages/markdown.rs`（丁）。
- 验证：全仓 `cargo test --locked --workspace -j 2` 510 通过 0 失败 26 忽略；`release` 构建零警告；新增 `b1_usage_capsule_hover_and_sidebar_status_snapshot` 覆盖胶囊文案、悬停明细（跨 500ms 打开阈值）、侧栏完成/失败状态与 842 宽布局，截图 `target/verification/phase10/b1-capsule-{light,dark}.png`；字号行距前后对比 `target/verification/phase9/{before,after,large,settings}-*.png`。
- 顺手修的回归：`ai::terminal::tests::ctrl_c_interrupts_foreground_job_and_keeps_shell` 在并行负载下偶发失败，根因是测试在 `echo` 标记行刚输出、`sleep` 尚未成为前台 job 时写入 ^C（且 ^C 后第一条输入可能被终端驱动丢掉首字节），改为 `sleep 30` + 300ms 启动窗口 + 先发一条牺牲命令，连续 15 次与 3 轮全仓均稳定通过。
- 已知取舍：终端正则为自实现受限子集（不支持反向引用与前后查找）；全局搜索中的会话先匹配全部关键词，再按从新到旧的顺序取前 8 条，关键词可分布在标题和不同轮次的问答或错误信息里；正文字号 14 pt/行距 1.25 时像素与改动前完全一致。

### B1 条目（原计划）

1. 侧栏会话行状态与悬停操作 — S — K12 / P2。状态槽只显示一个标记（运行中、等待授权、完成对勾、失败告警），行尾显示最近活动时间（今天 `HH:MM`、昨天、`N 天前`），悬停时时间换成归档/删除图标。证据 K `session-indicator.tsx:24-32`、P `SidebarSessionRow.tsx:92-130` 与 `sidebar-threads.css:56-74`。落点 `src/ai/workspace.rs`（侧栏行），时间由 `Turn.Ts` 推导。
2. 标题栏内联重命名与项目面包屑 — S — P1。头部标题点一下就地编辑（Enter 提交、Esc 取消、失焦提交、输入法合成期间不提交），标题左侧显示「项目名 / 标题」。证据 `ConversationTopbar.tsx:46-320`。落点 `src/ai/workspace.rs`（`header`）。
3. 输入历史 ↑/↓ — S — K2。光标在偏移 0 时 ↑ 回溯已发送问题、↓ 前进，浏览中越过末行恢复原草稿。证据 `use-input-history.ts:54-86`。落点 `src/ai/editor.rs`（让出按键 + `recall_*`）、`src/ai/composer.rs`。
4. 草稿暂存（Prompt Stash）— S — K4。工具栏按钮：非空即存入，为空打开菜单取回/互换，绝不自动发送。证据 `prompt-stash-menu.tsx:1-8,50`（`Alt+Shift+S`）。落点 `src/ai/composer.rs`、`src/ai/mod.rs`（按会话暂存）。
5. 队列卡片补齐「设为下一轮」与移出撤销 — S — K3 / P4。每项一行，上移/下移/设为下一轮/撤回编辑/移出；设为下一轮左侧 2px 强调竖条；移出后 8 秒内可撤销。证据 `queue-stack.tsx:145-150,358-390`、`ComposerStatus.tsx:33-145`、`composer.css:91-180`。落点 `src/ai/composer.rs`（`queued_messages`）、`src/ai/mod.rs`（队列排序与撤销暂存）。
6. 每轮用量胶囊与构成比例条 — S — P3。把 muted 文字行改成单个胶囊：30×4px 四段比例条（缓存读/输入/输出/缓存写）+ 速度 + 总 Token，悬停/键盘聚焦弹明细（缓存命中率条与图例）。证据 `TurnUsageCapsule.tsx:54-235`、`messages.css:1400-1486`。数据已齐，落点 `src/ai/messages.rs`（`Metrics::show`）。
7. 输入区上下文占用浮层 — S — P10 / K16。底栏圆环改成按钮，弹出当前会话 `used / limit`、输入/输出/缓存拆分与命中率；只复用 `Metrics`，不做按工具聚合。证据 `ContextUsageInspector.tsx:40-120`。落点 `src/ai/composer.rs`（底栏）、`src/ai/messages.rs`（明细行复用）。
8. 运行中可预选下一轮模型与思考档位 — S — P5。运行中仍可改模型/档位，显示「下一轮生效」，当前轮沿用快照，导入会话仍锁 Agent。证据 `ModelSwitchIndicator.tsx:5-15`、`ComposerModelPicker.tsx:90-140`。落点 `src/ai/composer.rs:674-676` 与 `src/ai/mod.rs`（`Flight`）。
9. 全局搜索多词 AND 与命中高亮 — S — K7 / A8。查询拆词后每个词都要命中，结果内命中词高亮；不做拼音表（体积与收益不匹配）。证据 `global-search.ts:74-286`、`internal/fuzzy/fuzzy.go:13-64`。落点 `src/desktop/catalog.rs`、`src/ai/mod.rs:483`（`search_chats` 返回命中区间）。
10. 终端输出查找补大小写与正则选项 — S — K9。现有「命中 n 行」保留，补大小写敏感、正则与当前/总数；非法正则就地警示。证据 `terminal-search-bar.tsx:16-40`。落点 `src/ai/terminal.rs`、`src/ai/workspace.rs`（`terminal_panel`）。
11. 用量看板 24 小时分布标出最忙小时与 9 小时工作带 — S — K13。最忙小时用强调色柱，最忙连续 9 小时加底色带，轴只标 0/6/12/18。证据 `time-of-day.tsx:20-30`。落点 `src/ai/dashboard/charts.rs`。
12. 请求明细补「总耗时」列 — S — M1。复用 Pi `durationMs` 与内部轮次 `elapsed_ms`，缺失留空。证据 `src/usage.rs:305-322`、`src/gui.rs:4092-4185`。落点 `src/ai/dashboard/logs.rs`、`src/ai/usage.rs`、`src/ai/dashboard/mod.rs`（`Row` 加字段，`serde(default)`）。
13. 模型候选过滤非对话模型 — S — M2。排除 embedding/image/tts 等，仍允许手填。证据 `src/catalog.rs:650-664`。落点 `src/ai/`（模型候选列表）。
14. AI 设置页「复制诊断摘要」— S — M3。只读白名单输出（版本、平台、Agent 及命令可用性、模型、思考档位、桥接状态、有无失败），不复制命令路径、错误原文或密钥。落点 `src/desktop.rs`（AI 设置页）。
15. 正文字号 12–28 步进与行距 1.2–2.2 — S — A10 / K14。设置页步进器（− / + 用 24px 高按钮），行高进排版缓存键。证据 `settings.go:1238-1247`、`theme.css:531-551`。落点 `src/desktop/appearance.rs`、`src/desktop.rs`、`src/ai/messages/markdown.rs`。
16. 编辑器自动配对括号与引号 — S — A2 / W2。`()` `[]` `{}` `"` `'` `$` 与全角 `「」『』（）【】《》`，闭合键已匹配则跳过。证据 `internal/editor/autopair.go:21-41`。落点 `src/ai/editor.rs`（字符输入路径）。

### 批次 B3：消息区与导航——已完成

- 消息区：`⌘F` 查找条（`messages::find_hits` 与高亮共用规则，大小写不敏感、不跨行；打开时 Esc 只关查找不中断生成；切会话清空）、右侧轮次大纲轨道（`messages::outline`，点击或 `find.active` 变化由 messages 内部 `scroll_into_view` 滚动）、超长代码块 200 行分页、工具调用行结构化（状态图标 + 名称 + 状态 + 耗时，不显示参数）、错误分类卡片（五类 + 展开原文 + 复制诊断）。落点 `src/ai/messages.rs`、`src/ai/messages/markdown.rs`、`src/ai/workspace.rs`、`src/ai/composer.rs`。
- 面板：项目文件与 Git 面板内 `⌘F` 查找（项目文件按源码行定位，切换标签后跳到新文件的第一处命中），Git 逐 hunk 步进（`@@` 头解析、`第 k/n 块`、`n`/`p` 跨文件往返，手动展开文件从首块开始）。落点 `src/ai/workspace.rs`、`src/ai/files.rs`、`src/ai/git.rs`。
- 实时状态：桥接层每 500ms 节流上报思考摘录（≤120 字、多字节安全、只发文本），`Flight.excerpt` 仅内存、开始输出与结束即清；工具行补耗时（`已完成 · 1.2s`）。落点 `sdk/bridge.mjs`、`src/ai/mod.rs`。
- 验证：全仓 565 通过 0 失败 29 忽略；release 零警告；`node --test sdk/bridge.test.mjs` 通过；截图 `target/verification/phase12/*.png` 已核对（含额度不足错误卡、4 次工具分组、第 1/5 页长代码、查找条、Git 分块）。
- 已知取舍：Markdown 文件查找期间显示源码，关闭查找后恢复排版，不在排版视图内高亮；大纲不足 3 轮不显示；思考摘录不落库。
- **项目文件预览与查找**：原先每帧都排版全文。`code_preview_list` 复用分词缓存，按可见范围排版可换行代码；`ensure_find` 扫描时记录行起点，`find_rows` 只绘制视口附近的源码行。切换标签时保留跳转请求，等新文件加载完成再定位。普通 Markdown 阅读和消息区代码分页不变。
- **文件面板离屏实测**：M2、16 GB、发布优化、842 × 700 窗口、预览限高 300 像素、4000 行（94890 字节）。每次输入 51 帧滚动，取 3 次测量的中位数。代码预览与查找的滚动单帧中位耗时分别从 50.785、16.454 毫秒降至 0.379、0.195 毫秒，平均每帧进程 CPU 时间从 51.890、16.752 毫秒降至 0.375、0.196 毫秒，测试进程峰值 RSS 从 46.45、46.39 MiB 降至 14.11、14.45 MiB。12 行文件能完整显示，输入滚动事件时，预览与查找的单帧中位耗时分别从 0.035、0.013 毫秒升至 0.102、0.029 毫秒，峰值 RSS 分别增加 0.08、0.19 MiB。以上不是原生窗口帧率或整机内存数据。
- **长会话查找已修复，待原生窗口复核**：`View::rail` 将固定外距改为刻度内部留白，避免 500 和 1000 轮时大纲撑高消息区。842 × 900 离屏窗口上翻到首轮后查找末轮唯一命中，100、257、350、400、500、1000 轮的正文均落在 `y=699–715`，消息区底边约为 `723`。优化版运行三次，1000 轮短问答每次采样 15 帧，单帧耗时中位数为 8.87 至 8.97 毫秒，不代表实窗帧率。
- **流式查找计数已修复**：`Assistant::message_find` 在末轮回答变化时只更新该轮的命中。追加内容和新增轮次保留当前命中序号，重试后命中减少则限制到有效范围。回归覆盖等长替换、跨轮命中保留和大纲高亮。

### 批次 B2：编辑器与写作（M 为主）——已完成

- Markdown：删除线、`==高亮==`、`<details>` 折叠、脚注与定义；链接悬停显示地址、⌘+点击打开 http/https 与 mailto（其它协议拒绝）；宽表格横向滚动；代码卡语言标签与复制；`![alt](path)` 图片渲染（相对会话 cwd、拒绝 `..` 与越界符号链接、最大 420×320、最多缓存 3 张位图）；代码块「在终端运行」接线到终端 `run_snippet`，端到端用例验证真实 shell 输出。落点 `src/ai/messages/markdown.rs`、`src/ai/messages.rs`、`src/ai/workspace.rs`、`src/ai/terminal.rs`。
- 编辑器：Markdown 感知 Enter/Tab（列表/引用/任务项续写与退出、围栏回车闭合、表格 Tab/Shift+Tab 跳格、Tab 缩进与反缩进），多行粘贴按行前缀缩进对齐，均进现有撤销组。落点 `src/ai/editor.rs`。
- 草稿：`Chat.draft`/`draft_caret` 落库，防抖备份、重启恢复、发送后清理；选区上下文条与润色/改写/翻译/总结（`insert_snippet` 进撤销栈，不自动发送）。落点 `src/ai/mod.rs`、`src/ai/composer.rs`、`src/ai/editor.rs`（仅新增 `set_caret`、`insert_snippet`）。
- 文件：已打开文件与展开目录按 mtime 每 2 秒轮询刷新（保留展开与滚动、不轮询超过 128 KiB 文件），Markdown 预览标题目录可折叠跳转。落点 `src/ai/files.rs`、`src/ai/workspace.rs`。
- 验证：全仓 `cargo test --locked --workspace -j 2` 连跑两次 545 通过 0 失败 27 忽略；release 构建零警告；新增 `code_block_runs_in_terminal_end_to_end`；截图 `target/verification/phase11/markdown-{light,dark}.png`、`selection-chip-*.png`、`files-toc-*.png`、`draft-restore.png` 已核对。
- 已知取舍：宽表在 5 列以内按比例压缩而非滚动（cpui 无横向滚动原语）；代码块「复制富文本」未做，仅纯文本复制；图片查看器缩放/同轮切换留到 B5。

### B2 条目（原计划）

17. 消息区行内元素补齐：删除线、`==高亮==`、`<details>` 折叠块、脚注 — M — A6 / W6。高亮底色用正文色低透明度（浅 0.15 / 常规 0.35），details 折叠状态仿现有 `code_folds`。证据 `internal/editor/menus.go:1577-1582`、`internal/editor/style.go:362-374`。落点 `src/ai/messages/markdown.rs`、`src/ai/messages.rs`。
18. Markdown 感知的 Enter / Tab — M — A4 / W2。列表续写与空项退出、引用续写、代码围栏回车闭合、表格 Tab 跳格、列表重编号。证据 `internal/document/engine.go:1002-1053`。落点 `src/ai/editor.rs`（`apply_key`）。
19. 链接可点击 — S — A1。⌘+点击打开默认浏览器，悬停显示地址并可复制；只读页里 `[[Name]]` 型链接需 ⌘。证据 `internal/app/links.go:25-29`、`internal/editor/linkpopover.go:144-188`。落点 `src/ai/messages/markdown.rs`（`InlineKind::LinkLabel` 带 URL 区间）、`src/ai/messages.rs`、`src/ai/editor.rs`。
20. 编辑器选区上下文条与四个快捷改写 — S — A3。选区 chip「已选中 · “前 24 字…” · N 字」，附润色/改写/翻译/总结四个动作，点击把提示词插入草稿而不是直接发送。证据 `internal/app/qaview.go:232-237,745-783`。落点 `src/ai/composer.rs`、`src/ai/editor.rs`（选区通知）。
21. 宽表格横向滚动 — S — A5 / W8。≥5 列、最小列宽 104（乘阅读缩放）改横向滚动容器，保留圆角 8 与边框。证据 `internal/app/qa_math.go:25-27,479-536`。落点 `src/ai/messages/markdown.rs`（`render_table` 分流）。
22. 草稿备份与退出恢复。只有已有会话自动备份文字和光标，停手 1.5 秒后写库，切换会话、离开对话页（含进入搜索）和正常关窗时提前写入。`Assistant::flush_draft_backup` 保留写失败状态，`Window::close_requested` 在主窗关闭前重试，失败时提示并阻止关闭。离屏测试中只读库连续两次关窗均被拦截，恢复可写后再次关窗成功，重新读库可见最后一次编辑。系统强制退出不在此保证内。
23. 粘贴处理 — M — W5。多行粘贴按当前缩进对齐，图片/文件转 Markdown 链接，HTML 转 Markdown。落点 `src/ai/editor.rs`、`src/ai/composer.rs`（图片粘贴已有）。
24. 代码块增强 — M — W3。语言标签、复制为纯文本/富文本、在终端运行当前代码块（中文说明「在终端运行」）。落点 `src/ai/messages/markdown.rs`、`src/ai/messages.rs`、`src/ai/terminal.rs`。
25. Markdown 图片渲染与缩放查看 — M — W13。消息与预览内渲染图片（本地路径需在会话 cwd 内白名单），点击放大 0.25–4.0、可拖动切换。证据 `internal/editor/imageviewer.go:14-45`。落点 `src/ai/pictures.rs`、`src/ai/messages/markdown.rs`。
26. 文件变化监视 — S/M — W9。项目文件面板按 mtime 轮询（不做 notify 常驻线程）刷新已打开文件与目录。落点 `src/ai/files.rs`。
27. 标题 TOC 与锚点跳转 — S — K11 / W7。文件预览与长回答抽出 H1–H6 列表，可折叠，点标题滚动到对应行。证据 `markdown-toc.tsx:1-60`。落点 `src/ai/files.rs`、`src/ai/messages/markdown.rs`。

### 批次 B3：消息区与导航（M）

28. 会话内查找条 ⌘F — M — P9 / K1。搜索当前会话各轮问答（大小写不敏感），显示 `n/m`，Enter/Shift+Enter 循环跳转并滚动到命中轮，Esc 只关查找条。证据 `ChatFind.tsx:10-160`、`find-in-session.tsx:45-687`。落点 `src/ai/messages.rs`、`src/ai/workspace.rs`、`src/ai/composer.rs`（Esc 优先级）。
29. 会话大纲轨道 / minimap — M — K5 / A7 / P16 合并。消息区左缘（或右缘）竖轨，每轮一条短杠，当前轮加长；悬停展开列表或预览卡片，点击跳到该轮并暂停跟随。证据 `message-outline.tsx:72-160`、`internal/app/qa_toc.go:17-155`、`ConversationMinimap.tsx:19-360`。落点 `src/ai/messages.rs`、`src/ai/workspace.rs`。
30. 超长代码块虚拟滚动与块内查找 — M — K6。**会话查找已支持代码行定位，虚拟滚动未实现**。`⌘F` 命中代码正文时，展开轮次与代码块，按每页 200 行翻页，滚到目标行并保留语法色。流式围栏闭合后按分页布局重新定位，普通追加不抢手动翻页与折叠。离屏验证覆盖 480 行跨页往返、同帧重试和 350 行代码闭合后第 250 行仍在视口内，待原生窗口复核。超过 1500 行或 6 万字符时只渲染视口切片仍为候选方案。参考 `code-highlight-limit.ts:2-3`、`code-body.tsx:8-31`。落点 `src/ai/messages.rs`、`src/ai/messages/markdown.rs`、`src/ai/workspace.rs`。
31. 文件/Markdown 预览查找条 — M — K8。文件面板内 ⌘F，命中滚动后距顶留 56px、距底 36px，浮在阅读区右上角。证据 `markdown-find-bar.tsx:29-41`。落点 `src/ai/files.rs`、`src/ai/workspace.rs`、`src/ai/editor.rs`（共用匹配函数）。
32. Git 变更逐块步进与差异概览条 — M — K10。**已支持跨文件步进，固定 64px 顶距与右侧增减概览条尚未实现**。按已暂存、未暂存的面板顺序前进或后退，按需读取相邻文件，跳过空差异，不进入未跟踪文件。遇到读取错误或仅剩截断占位时提示并停止。切换会话、关闭或刷新面板、切换页签、手动展开或收起文件时取消待定位操作。离屏验证用两个真实文件的 15 个变更块往返核对 29 个位置，另测 480px 深色和 1024px 浅色窗口，原生窗口待复核。参考 `diff-stepper.ts:1-40`、`diff-overview.tsx:1-6`。落点 `src/ai/git.rs`、`src/ai/workspace.rs`。
33. 工具调用行（图标 + 中文动词 + 状态点 + 耗时）— S/M — P6。行高 24px；动词映射读取/写入/搜索/运行/委派；6px 状态点；严格不显示参数与返回。需要桥接补 `durationMs`（Pi 事件已带）。证据 `ToolRow.tsx:155-514`、`messages.css:2865-3130`、`sdk/bridge.mjs:416-418`。落点 `sdk/bridge.mjs`、`src/ai/mod.rs`、`src/ai/messages.rs`。
34. 实时思考摘录 — S/M — P7。状态行追加最近一行思考（单行截断、≤200 字符、仅内存、可关闭），桥接节流 ≥100ms；不写历史与数据库。证据 `ThinkingRow.tsx:15-120`、`use-thinking-excerpt.ts:26-100`。落点 `sdk/bridge.mjs`、`src/ai/mod.rs`（`Flight`）、`src/ai/messages.rs`。
35. 结构化错误卡 — M — P8。危险色 7% 底、12px 圆角、等宽错误码胶囊，可展开原始错误（最高 180px、可复制），配置类错误给「打开设置」，「忽略」只隐藏本次。不做破坏性重发确认（本项目重试是追加新一轮）。证据 `shared.tsx:226-360`、`messages.css:2127-2262`。落点 `src/ai/messages.rs`、`src/ai/mod.rs`、`sdk/bridge.mjs`（可选错误码）。

### 批次 B4：工具台、看板与其它（M）——已完成

实现与验收：

- 看板把可判定请求归为成功、取消、失败，外部日志状态未知时不猜测；成功率只以已知终态为分母；请求日志只读浮窗复用现有筛选记录，支持滚动与复制。
- 工具台新增 MCP 配置只读校验/跨 Agent 转换预览与技能目录/ZIP 安全检查；不写入 Agent 配置，不执行技能内容。
- 项目内容搜索限制单文件 256 KiB、总读取 8 MiB、2000 文件、200 条结果，跳过隐藏与构建目录并拒绝越界符号链接；发现并修复并行 worker 预留整块单文件预算导致的小文件漏读，改为按文件实际大小预留。
- Git 面板新增只读提交历史图，最多 4 条泳道；文件面板支持多个只读标签及拖动排序；⌘K 支持项目文件搜索，输入 `>` 进入只搜导航与工具的命令模式，空命令列最近使用项。
- 会话新增从成功回答创建分支（只复制截至该轮的前缀并清除原生绑定）、排队消息和图片引用持久化（重启后暂停并要求确认）、阅读宽度拖拽、长问题折叠与上下文压缩序号标记。
- 集成回归定位并修复：阅读带固定宽度子节点撑大窄窗父容器；轮次用量显示块被误删；新增工具后目录计数和工具描述测试仍用旧值；并行搜索过度预留读取预算；命令面板测试将异步完成状态误当成加载态必然存在。
- 验证：`cargo test --locked --workspace -j 2` 615 通过、0 失败、30 忽略；SDK 桥接隔离回环用例通过；`cargo build --locked --release -j 2` 47.17 秒完成且无 release 警告。测试构建仍报告 `src/ai/git.rs::inject_history_for_test` 未使用；`cargo fmt --all -- --check` 未通过，报告 `src/ai/workspace.rs`、`src/desktop.rs` 等格式差异，本批未做全文件格式重排。当前前台应用是 Kettu，狗狗工具箱进程未检测到，原生窗口像素验收暂未执行。

36. 请求结果三态与成功率 — M — M4。已完成：内部轮次按持久化结束状态判定成功、取消或失败；外部日志缺少可靠终态时标为未知，不计入成功率分母。落点 `src/ai/dashboard/mod.rs`、`model.rs`、`src/ai/usage.rs`。
37. 用量「请求日志」只读浮窗 — M — M7。超过 20 条记录可滚动阅读与复制，样式沿用看板卡片。落点 `src/ai/dashboard/mod.rs`。
38. MCP 配置校验与跨 Agent 转换 — M — M5。工具台里只读检查 MCP 配置并按真实兼容规则转换，输出到面板，不自动写配置。落点 `crates/tools/`。
39. 技能包/目录安全检查 — M — M6。检查名称、路径、大小、符号链接、压缩包内容，只读不执行。落点 `crates/tools/`。
40. 项目内容搜索 — M（无依赖纯文本版）— W15。支持多文件查找、过滤、并行读取、复制及导出。点击导出时按当前结果生成文本，不重读源文件。重新搜索、关闭搜索或切换会话会使未确认的保存请求失效。选定路径后在后台新建 `.txt` 文件，不覆盖已有文件或符号链接，关闭面板或切换会话仍会提示写入结果。离屏操作与实际文件对账通过：普通结果与复制内容一致，201 条命中导出 200 条并注明结果不完整。原生保存窗口待验。落点 `src/ai/files.rs`、`src/ai/mod.rs`。
41. Git 提交历史图 — M — K17 / A15。只读 `git log --graph`，泳道最多 4 条、行高 26、圆点 4.4。证据 `git-history-graph.ts:9-17`、`internal/app/gitview.go:79-194`。落点 `src/ai/git.rs`、`src/ai/workspace.rs`。
42. 文件面板多文件标签栏 — M — K15。已打开文件成标签，可拖拽排序、批量关闭、未保存确认。证据 `file-tabbar.tsx:1-45`。落点 `src/ai/files.rs`、`src/ai/workspace.rs`。
43. 统一命令面板 — M — W12 / A16。⌘K 里文件快速打开、`>` 只搜命令、最近优先；暂不做拼音与快捷键重绑。证据 `internal/app/keymap.go:534-580`。落点 `src/desktop/catalog.rs`、`src/ai/files.rs`。
44. 从回答分支新对话 — M — P14。把截至该轮的问答复制成新会话，清空原生会话绑定并标「分支自」。证据 `AssistantTurn.tsx:254-372`。落点 `src/ai/mod.rs`、`src/ai/messages.rs`。
45. 排队消息持久化 — M — P17。队列随会话落库（文本 + 图片引用），重启后标「上次未发送」由用户确认，不自动发送。落点 `src/ai/mod.rs`、`src/ai/pictures.rs`。
46. 会话阅读宽度拖拽 — M — P15。默认 760、最小 560，两侧 16px 隐形命中区，拖拽实时生效并写入偏好。证据 `chat-content-width.ts:9-63`。落点 `src/ai/workspace.rs`、`src/desktop.rs`。
47. 长用户问题折叠 — S — P18。超过 1024 字符默认折叠，底部展开/收起；不做破坏性编辑重发。证据 `MessageRow.tsx:50,150-400`。落点 `src/ai/messages.rs`。
48. 上下文压缩成行标记 — S — P12。压缩发生时在消息流插入「上下文已压缩 · 第 N 次」分隔行；摘要文本待 CLI 证实后再展开。证据 `CompactionRow.tsx:24-76`。落点 `src/ai/mod.rs`、`src/ai/messages.rs`。

### 批次 B5：可选小件

49. **已完成**：消息轮次空白处右键可复制问题、回答或整段纯文本；选中文字仍由 CPUI 原生菜单处理。纯文本复用 Markdown 渲染解析结果，去掉语法标记并保留代码正文与链接地址。消息区定向回归 43 通过、0 失败、4 忽略。
50. **已完成**：会话列表密度可在紧凑（28px / 13pt）、标准（32px / 13.5pt，默认）、舒适（36px / 14pt）间切换并持久化。验证密度定向用例 3 通过、主题用例 1 通过；浅色与深色截图保存于 `target/verification/b5-density/`。
51. **已完成**：助手回复跟随可设智能（上翻暂停）、始终（新内容到达贴底）或手动（不自动跟随），默认智能并随外观偏好持久化。「始终」按轮次、末轮回答长度、运行记录数和错误卡片出现判断新内容，不再依赖布局高度。离屏复测中，追加一个不换行的字符后回到底部，展开代码块前后视口锚点均为 `-1166`。回归还覆盖工具、步骤、摘要、思考、错误、文件差异和运行中占位错误，原生窗口待复核。
52. **评估后不做**：中英文自动间距（渲染期 1/8 em）— CPUI 0.4.3 的 `RichText` 没有 run 级间距；插入细空格会污染选区复制与无障碍文本。若不改 CPUI 或重做文本选择，无法满足原文保持不变的要求，因此不扩大依赖与架构范围。
53. **已完成**：生成中的回答正文与代码块按到达顺序逐块淡入，已显示内容不重播；流式结束或停止后立即落定，开启「减少动态效果」时新内容直接显示。定向流式淡入用例 3 通过；全仓回归 633 通过、0 失败、32 忽略；release 构建零警告。
54. **已完成**：正文图片点击后打开右侧查看器，按窗口适配并可在 0.25–4.0 倍缩放，支持上一张/下一张、序号、关闭与 Esc；同轮图片沿正文顺序展示并去重，复用会话 cwd 校验与既有图片解码缓存。定向查看器 2 通过、图片收集 1 通过；全仓 636 通过、0 失败、32 忽略；release 构建零警告。
55. **已完成**：快捷键设置可按名称、说明、标识或组合键搜索；可捕获新组合，Esc 取消、Backspace/Delete 恢复平台默认，变更即时保存。绑定集中由 `src/desktop.rs` 的 `SHORTCUT_BINDINGS` 管理，调用处读取用户覆盖并在缺省时回退默认；设置界面与捕获测试位于 `src/desktop/appearance.rs`，待办页按绑定表接线于 `src/tasks/views.rs`。两个定向测试通过；单线程全仓 638 通过、0 失败、32 忽略；release 构建 49.41 秒完成。默认并行全仓测试曾有 `viewer_opens_turn_gallery_and_closes_on_escape_close_and_cwd_change` 一次失败，单独重跑与单线程全仓均通过，判为并行 UI 测试抖动，保留为后续待复核项。
56. **已完成**：Git 改动按行并排显示，宽度不足 560px 时上下堆叠；每行用 Unicode 字符区间标记逐词改动。比较单侧最多 512 字符，LCS 最多 4096 格，超限时只标差异中段或整行，避免超预算计算。定向界面用例 2 通过、算法用例 10 通过；最终全仓 650 通过、0 失败、32 忽略；release 构建通过且无警告。
57. **已完成**：仅识别独占行 `$$...$$` 块公式，支持上下标、分式、根号、求和与括号；不支持的命令、未闭合标记和超长公式按原文显示，代码围栏内不解析。公式画布把原始公式作为无障碍名称，复制回答时保留公式源码；不新增依赖。定向公式测试 6 项通过；单线程全仓 657 通过、0 失败、32 忽略；release 构建 50.33 秒完成且无警告。

### 批次 B6：参考仓库刷新后保留的改进

源码基线：Magpie `a6d6fdf1871e`、Kettu `6073550c93e2`、Winc `889482d9e277`、pi-desktop `97d0d7c67d22`、Little-Mungbean `a02de0188ae0`、ArcMD `da0c4840ad7a`。Kettu 与上一轮是同一提交；Little-Mungbean 只变更两份 README；pi-desktop 本轮主要变更远程宿主与配对，不引入这些能力。Winc、Kettu 和 pi-desktop 只对照行为，不复制代码。

58. **实现已修复，定向测试通过，待原生窗口复核**：消息正文中的裸 `http://` 或 `https://` 地址可用 ⌘＋点击打开。参照 Winc `crates/winc-preview/src/markdown/autolink.rs:18`；复用现有链接样式与打开动作，不自动预览或联网，不识别文件路径。支持中英标点，代码围栏、行内代码、复制、查找和显式 Markdown 链接保持原行为；拒绝候选后不漏掉括号内链接，方括号与圆括号前瞻统一预索引，并缓存下一个行内标记位置，避免候选重复扫描长后缀。裸网址定向回归 16 项通过，包含畸形候选、共用中文结尾和格式标记边界的扫描次数检查。
59. **现有解码器已覆盖，不重复实现**：`src/images.rs:25-28` 调用的 CPUI 0.4.3 在分配解码位图前已限制尺寸：PNG 通过 `cpui_render::png::decode` 限制 64 Mi 像素，JPEG 和 WebP 检查 `宽 × 高 × 4` 是否超过 256 MiB。应用层继续限制输入文件为 20 MiB，并串行解码。不新增第二套图片头解析；位图尺寸限制不等于整个解码的峰值内存限制。
60. **定向验证通过，待原生窗口复核**：行式终端从显示及搜索文本中移除完整的 ANSI CSI 颜色码和光标控制码，保留普通文本、换行、制表符与最近 64 KiB 原始输出；不模拟光标操作。真实 PTY 已复现旧行为，修复后跨读取块和文本搜索用例共 2 项通过。缓冲恰好从控制序列中间截断时，开头可能残留参数字符。
61. **定向验证通过，待原生窗口复核**：会话行悬停可看该会话的用量摘要。参照 Little-Mungbean `src/gui.rs:6727` 和 `src/gui_layout.rs:253`，沿用标题提示，仅在气泡可见时汇总该行的 `Turn.metrics`，未知值不写成 0。汇总和悬停交互 2 项通过；还需在原生窗口复核窄栏中的气泡和行尾操作。
62. **隔离桥接通过，待原生窗口验收**：参照 pi-desktop `CompactionRow.tsx:24-76`，基于 Pi `compaction_end.result.summary` 追加仅运行期的 `compaction_summary` 内部事件，沿现有 `{type,text}` 结构传递并限制为 16 KiB。摘要按需展开，`Turn` 字段跳过序列化，重试和分支清空，不进入工具箱数据库、备份或后续提示；每次收到压缩完成事件时先清掉旧摘要，避免无摘要的新标记沿用旧内容。没有摘要或重启还原时只显示原分隔线。Rust 摘要生命周期定向 8 项通过；Node 脚本语法检查通过。隔离桥接脚本 `sdk/bridge.test.mjs` 已通过，使用合成 Pi 事件核对成功与未完成状态、摘要字段白名单及 UTF-8 截断。真实 Pi 压缩事件到原生窗口的完整链路尚未验收。

暂不排期：Winc 的终端路径跳转、Git 历史筛选，ArcMD 的围栏语言补全与 Markdown 标记跳出，先保住现有终端、只读 Git 和 Enter 发送入口；不引入独立日志体系、阻止系统睡眠、Mermaid 引擎或额外 Git 缓存。原生窗口像素验收欠项单独保留，不因自动测试通过而关闭。

### 评估后不做

- 本机网关 / 渠道路由 / 协议转换 — L — M14。需要常驻 loopback 服务并接管客户端配置，与内存目标和「本机 CLI 原生配置」定位冲突。
- 一键安装 Agent / 账户模式恢复 / Claude Desktop CDP 注入 — L — M15。违反不自动安装、不改原生配置约束。
- 供应商历史与 API Key 管理界面 — M/L — M16。与本机原生配置及资料库凭证页重复。
- README 声称但源码未实现的环形图/热力图/额度查询 — M17。
- 子代理卡片与底栏任务面板 — L — P19。本项目一轮一个 CLI 进程，没有相应事件源，做卡片等于重写代理编排。
- 会话上下文卡自动弹出 — P20。与现有三面板重复且打扰阅读。
- 消息区选中段落引用 — L — K18。需自绘消息区选区与引用注入，收益低于成本。
- 运行记录升级为步骤时间线 — M — A18。与「工具状态只暴露安全工具名」的既有约定冲突。
- 图片批注（笔/箭头/矩形/椭圆/文字）— L — A19。
- 多光标与列选择、分栏与多标签窗口 — L — W19 / W20。

### 执行顺序建议

B1 全做完再进 B2；B2 内按 17→21→18→19→20→22→23→24→25→26→27；B3 按 28→29→33→34→35→30→31→32；B4 按 36→37→38→39→40→41→42→43→44→45→46→47→48；B5 按需挑。每项做完跑定向测试，批次结束跑全仓 `cargo test --locked --workspace -j 2` 并补截图。
