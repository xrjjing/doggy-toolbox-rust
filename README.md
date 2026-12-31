# 狗狗百宝箱

Rust + CPUI 0.4.3 原生桌面工具台。常规工具和资料库由 Rust 运行，只有 AI 桥接依赖 Node.js，实际对话调用对应已安装的本机 Pi、Claude Code 或 Codex CLI。已在 macOS 15.7.2、Apple Silicon 上验证开发构建和原生窗口。

## 启动

在项目根目录执行。需要支持 Rust 2024 edition 的稳定版工具链和 macOS 开发命令行工具。

```sh
cargo run --locked -j 2
```

日常使用可执行 `cargo run --release --locked -j 1`。首次构建耗时较长，`-j 1` 限制的是编译并发，不影响运行时的任务并发。

如需 AI，使用 Node.js 22.19 或更高版本，并安装要使用的本机 Agent 命令（`pi`、`claude`、`codex` 按需选择，不必三家都装）。`sdk/bridge.mjs` 只使用 Node 内置模块和 `sdk/` 内的自有 `.mjs` 脚本，不加载 `sdk/node_modules`，因此无需运行 `npm --prefix sdk ci` 安装依赖。开发态保留源码目录的 `sdk/`，打包后从 `.app/Contents/Resources/sdk/` 读取；单独复制可执行文件不会带上桥接脚本。缺少 Node.js 22.19 或更高版本时，读取 Pi 模型或发送请求会提示「未找到本机 Node.js 22.19 或更高版本，请先安装」；缺少所选 Agent 命令时发送请求会提示对应名称，不会自动下载或切换。

从首页进入「AI 对话」。会话按最近的 Git 根目录分组，没有 Git 时按完整文件夹路径分组，同名目录不合并，并保留会话实际工作目录；可以搜索标题和消息。普通会话可在输入区选择 Agent、模型和工作目录；导入会话沿用原 Agent 且原目录只读，仍可调整模型和思考强度。右上角「AI 设置」管理新会话默认值和系统提示，点击「保存 AI 设置」后生效，不改写本机 Agent 配置。Pi 模型填写 `provider/model`，留空沿用本机默认值。Pi 不加载工作目录的附加提示或扩展包。输入区模型按钮与 AI 设置会显示三个本机 Agent 的已安装路径或未安装提示及官方安装命令；检测结果在首次进入或点击「重新检测本机 Agent」时读取并缓存，不在每帧探测，缺失时不会自动切换 Agent。

- 会话标题只有点击「保存标题」才会写入历史，归档不保存正在编辑的标题。已有会话的 Agent、模型或目录如果保存失败，下一次发送仍沿用原设置。
- 侧栏每行可直接归档、恢复或二次确认删除；运行中禁用这些操作，删除其他会话不改变当前会话、草稿和折叠状态。点击「导入会话」会在后台只读发现本机 Pi、Claude Code、Codex 会话，按 Agent 和项目筛选；选中后仅导入用户和助手的可见问答，不导入内部提示、工具调用和思维内容，导入动作不修改原始日志，也不自动发送请求或开启工具。导入后的会话绑定原 Agent、原生 session id 和原工作目录，后续追问直接恢复该原生会话，不把工具箱历史问答拼接进提示词；续聊时由对应 CLI 按其原生机制继续写入原会话记录，不能切换 Agent 或更换工作目录，模型弹层只显示原 Agent，会话选项中的原目录只读，原会话记录不存在时会提示重新导入或确认原记录存在。导入的 Pi 记录若含 provider，模型按 `provider/model` 保存以避免同名模型选错服务商；旧记录缺少 provider 时不猜测。
- 在 CC Switch 或 Agent 自身配置中管理服务和自有 Key，下一次请求重新读取，不在工具箱导入密钥，也不回退到订阅登录。输入框右下角选择 Agent、模型和思考强度。运行阶段、用量、思考摘要和工具记录只展示本机 CLI 返回的内容，可在 AI 设置中分别调整默认展开状态。
- 点击输入框左下角的「+」、粘贴或拖入 PNG、JPEG、WebP，在预览区确认后发送。每轮最多 20 张，单张原文件不超过 20 MiB，发送图长边不超过 2000 像素、每张不超过 3.75 MiB。图片按 Base64 计入 20 MiB 的图文总量。只发送图片时默认请求识别和描述。
- 发送图按内容去重，单独保存在本机数据库，不保留原文件路径。历史预览按需加载，最多缓存 120 张长边 160 像素的缩略图。JSON 备份仅含对话文字和图片引用，不含图片内容。换库后若缺图，需要重新添加。普通追问不重发图片，重试会带上该轮图片。
- 文件工具默认关闭，导入会话同样默认关闭。在「会话选项」选择工作目录后，Pi 和 Claude Code 可开启白名单文件操作与本机 stdio MCP，每次操作逐次确认。MCP 是本机进程，只允许可信服务。Codex 仅支持对话，工具保持关闭。Pi 与 Claude Code 均不加载自动技能、命令和项目扩展；Pi 手动启用工具后允许经逐次批准读取用户技能。工具复核草稿不启用工具。
- 输入和生成时，对话框边缘显示渐变流光。等待授权时暂停流光和进度动效，写入前以红绿行预览差异，批准后才执行。成功后重新读取文件，回答下方按文件汇总改动，点击文件名可对照行号、红色原文和绿色新文。同一文件只计一次，增删行数按每次编辑展示的差异累计，不是 Git 工作区的净变化。每侧最多显示 24 行、1200 个 UTF-16 代码单元，敏感或过大的文件可能不显示差异。可展示的差异随对话写入本地历史和备份，不会自动加入追问。
- 每轮显示请求的思考强度和耗时。思考阶段只记录开始和结束，摘要由本机 CLI 提供。回答下方的 Token 是本轮各次调用的输入和输出之和，缓存读写已计入输入。缓存读取占比按累计输入计算，上下文只看最后一次调用，缺失的指标不显示。MCP 数字是本轮批准启用的服务数，不代表已连接。
- 点击「重试回答」时，普通会话发送该轮之前的成功问答和原问题，结果追加为新一轮并保留原回答；已导入会话恢复原 Agent 的原生会话，只重新发送原问题，不拼接工具箱历史，原回答同样保留。Pi 自动重试时不会拼接上次失败的半截正文。
- 超过 20 行的代码块写完后默认显示前 7 行。点击「再显示 N 行」查看全文，点底部「收起」或右上角箭头切换。每块独立控制，复制始终取完整代码。
- 普通会话的追问会把当前会话中成功完成的问答整理后交给所选本机 CLI；已导入会话按原 Agent 原会话续聊，不拼接历史。收起某一轮或代码块只影响显示，不改变追问上下文。切换提供方后如不想带入历史，请新建对话；已导入会话保持原 Agent 与工作目录。
- 工具复核会打开独立草稿，首次发送不带入其他会话。新对话、复核和已有会话各自保留未发送的输入，退出应用后草稿、排队消息和折叠状态不保留。按 `Enter` 发送，`Shift + Enter` 换行。
- 生成期间按 `Enter` 将消息加到当前会话的队尾。多条消息默认叠在输入框上方，鼠标移入展开，移出收起。输入框为空时，点回退箭头可撤回文字和附件重新编辑。按 `Esc` 停止当前生成并暂停队列，点「继续」按顺序发送。
- 生成时上翻会暂停自动跟随，点击“回到底部”恢复。切换会话后，回复仍写回发起请求的会话。停止后保留已收到的正文，停止或失败的轮次不参与后续追问。点击“重新编辑”会将失败或停止轮次的问题和图片放回空草稿。
- 回答支持 GFM 表格、任务列表、链接、分隔线和引用块，排版缓存按键失效并按 4 MiB 上限淘汰最旧内容。输入区为就地 Markdown 所见即所得编辑：光标与选区所在行显示源码，其余行隐藏标记并就地呈现标题、粗斜体、行内代码、链接、列表、任务框、引用、分隔线、围栏代码与对齐的表格（列数不一致或超宽时按源码显示）；支持输入法预编辑、选区、鼠标点击拖拽、复制剪切粘贴与撤销重做，高度 1 到 6 行后跟随光标滚动。
- 会话头部提供三个只读项目面板，同一时刻只展开一个：点击“仓库改动”查看分支、上游增减和已暂存/未暂存/未跟踪文件，点文件名展开差异（单文件 64 KiB、合计 256 KiB 上限）；点击“项目文件”懒加载工作目录树并预览文本文件（128 KiB 截断，可“在访达中显示”或“用默认应用打开”）；点击“运行命令”在当前目录用 `sh -lc` 执行单条命令，输出保留末尾 64 KiB 并可停止。三者均不写入文件或仓库。

可选实测会向本机配置的 Pi 发送两次测试请求，不读取日常对话库。运行 `cargo test --locked -j 2 -p doggy-toolbox ai::tests::live_pi_fold_follow_up_and_switch -- --exact --ignored --nocapture`，通过时应显示折叠追问命中代号、草稿独立、SQLite 回读 1 个会话和 2 轮完整问答。

## 打包 macOS 应用

在 Apple Silicon Mac 上用 `scripts/package-macos.sh` 生成单个轻量 ZIP；GitHub Actions 手动触发时复用同一脚本。包内只放 Rust 可执行文件、`LICENSE`、`brand.icns`、`Info.plist` 和 `sdk/` 顶层的自有 `.mjs` 运行脚本（当前为 `bridge.mjs`、`permissions.mjs`、`claude-hook.mjs`、`pi-approval.mjs`，不打包 `*.test.mjs`），不附带 Node.js、`node_modules` 或 Pi、Claude Code、Codex 可执行文件。只有 AI 功能需要本机已安装 Node.js 22.19 或更高版本及所选 Agent CLI 可在本机运行，其他工具不依赖 Node.js。

```sh
bash scripts/package-macos.sh target/verification/package-YYYYMMDD-HHMMSS
```

参数必须是不存在的新目录，旧产物不会被覆盖。脚本调用 `cargo build --locked --release` 生成 arm64 可执行文件，再对 `狗狗百宝箱.app` 做 ad-hoc 签名与 `codesign --verify --strict` 校验，最后用 `ditto` 打成 `doggy-toolbox-macos-arm64.zip`。

`.github/workflows/package-macos.yml` 只能在 Actions 页面通过 `workflow_dispatch` 手动触发，构建任务名为 `macos-arm64`；产物从该次运行页面的 Artifacts 下载，不自动创建 Release，也不做 Apple 公证。使用 `ditto -x -k` 解包 ZIP 后保持 `狗狗百宝箱.app` 目录名。

## 界面与操作

- 点击整张工具卡片即可打开工具。按 `⌘K` 搜索工具、页面、资料或 AI 会话（匹配标题与消息正文，命中后直接打开该会话），按 `Esc` 清空搜索词。从搜索结果打开工具后，点击左上角的“搜索结果”可回到原来的查询。工具页右上角可收藏或取消收藏。
- 在“偏好设置 → 界面外观”中预览并选择暖杏猫猫、海风狗狗、松林、晴空或深夜。猫狗主题在首页和侧栏显示照片，固定背景用橘白猫或白毛小狗剪纸。松林另有六种配色，切换后明暗背景都随选色着色。显示模式可独立选择跟随系统、随时间、浅色或深色。「随时间」按本地时间在十种天色间渐变，每分钟更新，保留所选插画。侧栏底部的太阳或月亮按钮会切换到固定的浅色或深色，恢复自动切换时请重新选择「跟随系统」或「随时间」。侧栏底部的百分比按钮可整体缩放导航、工具、对话和弹窗，收起侧栏后仍可使用。它与偏好设置共用 90%、100%、110%、120% 四档，调整时不改变窗口外框。需要减弱过渡动画时打开“减少动态效果”。外观改动即时保存到当前数据库。
- 在「偏好设置 → 界面外观 → 显示与动效」中开启「窗口桌宠」。按住桌宠拖到窗口内任意位置，松手保存，切页或重启后保留相对位置。单击打招呼，双击回到侧栏。空闲 35 秒后打盹，不持续刷新。开启「减少动态效果」可停用弹跳和输入框流光。
- 点击「更换桌宠图片」选择不超过 20 MiB 的 PNG、JPEG 或 WebP，推荐透明背景的 PNG。自选图片等比显示，保留原背景，支持弹跳、气泡、爱心和打盹标记，不改变图片里的表情。点击「恢复默认水豚」可换回带表情的内置形象，不改变位置。只在本机数据库保存长边不超过 196 像素的静态副本，不保存原路径，不随 JSON 备份导出。
- macOS 的“全窗口毛玻璃”覆盖标题栏、导航和内容区。开启后拖动“磨砂透明度”即可预览，松手保存。0% 时不透出窗后颜色，100% 时仍保留系统磨砂和文字底色。背景固定，前景面板独立滚动。界面和代码字体可分别搜索本机字体，重启后生效，正文字号即时生效。

### 翻译与划词翻译

在「工具台 → 日常效率 → 翻译与划词翻译」中选择目标语言。点击「翻译」发送全文，点击「翻译选中内容」只发送原文框中的选区。译文可直接复制。

macOS 跨应用划词需要在「系统设置 → 隐私与安全性 → 辅助功能」中授权。勾选「⌥D 全局划词翻译」后，在其他应用选中文字，按 Option + D，工具台会读取当前选区并发送给所选服务。开关仅本次运行有效。没有选区或应用不提供选区时，不会改发全文或读取剪贴板。

默认使用 Google。已有 DeepLX 服务时，启动前用 `DEEPLX_URL` 指定完整翻译接口，页面才显示 DeepLX 选项。远程服务请用 HTTPS。本机示例：

```bash
DEEPLX_URL=http://127.0.0.1:1188/translate cargo run --locked -j 2
```

### 日常应用

侧栏顶部可切换「狗狗工具箱」「猫猫存金罐」「牛牛待办」。菜单随工作区滑入，开启「减少动态效果」后直接切换。记账和待办分别保留当前页与草稿，收起侧栏后在页内切换标签。AI 对话、用量统计、搜索、数据中心和偏好设置是公共入口。音频工具仍在狗狗工具箱中。也可搜索「预算」「番茄钟」或「TTS」进入对应应用，三者不计入工具台的 48 个工具。

1. 记账本（`src/ledger/`）：在「记一笔」录入收支，从「账单」修改记录或导出 CSV。金额按分保存，转账在账户间调整余额。可分账本、分类设置预算，按周、月、年查看统计。在「预算」里编辑名称和限额不会改变所属账本、分类、周期或历史流水。
2. 任务管理（`src/tasks/`）：创建任务后可在列表、看板、日历、四象限和今日视图中查看。支持子任务、分类、标签、重复规则、番茄钟、统计与成就。跨日专注按开始日统计，计时到期时如果保存失败，恢复可写后点「重试结束计时」即可。
3. 音频工具（`src/toolbox/audio/`）：可多选音频文件转 WAV，或直接输入文字、选择 UTF-8 文本文件合成语音。请先确认终端能运行 `ffmpeg -version`，再选择已存在、可写的输出目录。默认使用 8000 Hz、单声道、G.711 A-Law，也可选 16 位 PCM。文件输入沿用文件主名，同名 WAV 已存在时跳过并提示；直接输入的语音文件名带时间戳。

macOS 默认用本机音色离线合成。选择 Edge 音色并点击合成后，文字会发送到 Microsoft 语音服务。此选项需要安装了 `edge-tts` 的 Python，可用 `DOGGY_TTS_PYTHON=/path/to/venv/bin/python cargo run --locked -j 2` 指定解释器。若服务拒绝请求，可切回本机音色。

4. 屏保转码（`src/toolbox/video.rs`）：在 macOS 上安装支持 `hevc_videotoolbox` 的 FFmpeg，在「狗狗工具箱 → 屏保转码」选择文件或粘贴绝对路径，点击「开始转码」。可切换页面，转码完成前请保持应用运行。画面等比缩放后居中裁到 2560×1664，输出 4 Mbps、8 位 HEVC（hvc1），不保留音轨。文件以 `原文件主名_2560.mp4` 写入 `~/Library/Containers/com.apple.ScreenSaver.Engine.legacyScreenSaver/Data/Documents/`，同名不覆盖。转码不会安装插件或切换选片。已安装 VideoLoopSaver 时，在「系统设置 → 屏幕保护程序 → 选项」中选用新视频。

记账本与任务管理分别保存到 SQLite 的 `ledger` 和 `tasks` 文档，随数据中心备份。恢复缺少这两个键的旧备份会保留已有记录。账本和任务内容未单独加密，请妥善保管备份。音频文件与合成原文不写入数据库或备份。

### 用量统计与自定义壁纸

- 公共入口「用量统计」汇总 Pi、Claude、Codex 本机 CLI 日志与工具箱内部 AI 记录：日期预设按本地日期闭区间统计，自定义起止颠倒会自动交换；「今日」概览固定按今天、热力图固定按近 12 个月统计，只受来源、智能体、模型筛选影响。缓存占比主数字为缓存读取 ÷ 全部 Token，副标题命中率为缓存读取 ÷ 全部输入（含缓存读写）；费用或请求数缺失时标为未知、不按 0 计；明细仅显示最近记录，完整数据可导出 CSV。
- 扫描只读必要用量与时间元数据，项目只保留 `cwd` 最后一级目录名；文件按字节偏移增量读取，缓存写在 `DOGGY_DATA_DIR/usage-cache.json`（未设置 `DOGGY_DATA_DIR` 时位于系统数据目录的 `doggy-toolbox-rust/usage-cache.json`），与 `doggy.db` 分离，键为路径哈希，不写完整路径或对话内容。Codex 分叉或续写日志在父记录暂未就绪时跳过本次统计，并在页内提示「暂未就绪」，刷新后重试。CSV 仅含用量元数据与项目目录名，不含对话正文或完整路径，转义公式字符并以不覆盖方式新建。
- 用量页只在进入或手动刷新时读取本机日志。离开页面会释放明细和汇总数据，保留筛选条件。将壁纸强度调到 0% 可跳过背景绘制和模糊计算。
- 「偏好设置 → 界面外观 → 壁纸」可选择 PNG/JPEG/WebP 本地壁纸（最大 20 MiB），或点「恢复内置壁纸」；强度（0–100%）与模糊（默认 4）对内置及自定义壁纸均生效。壁纸整窗绘制，半透明磨砂侧栏与内容区面板叠在其上，模糊按档位按需缓存半分辨率副本；自定义壁纸仅在本机数据库保存副本，不保存原路径，不随 JSON 备份导出。

## 数据位置与迁移

默认数据库是 `~/Library/Application Support/doggy-toolbox-rust/doggy.db`。`DOGGY_DATA_DIR` 指定存放数据库的目录，不是数据库文件名。要在独立目录试用旧版备份，可在同一终端执行：

```sh
trial_dir="$(mktemp -d)"
DOGGY_DATA_DIR="$trial_dir" cargo run --locked -j 2
```

### 从 Python 版 SQLite 导入

1. 打开“数据中心”，路径留空时默认读取 `~/.dog_toolbox/doggy_toolbox.db`，也可填写旧库文件或所在目录的完整路径。点击“预览旧版 SQLite”核对数量。预览不读取密码。
2. 保存正在编辑的内容，结束 HTTP 和 AI 请求，点击“确认导入旧库”。应用以只读方式打开旧库，按分组导入命令、凭证、提示词、HTTP 集合及环境，并将会话和消息转为本地对话历史。凭证密码通过 macOS 钥匙串管理的密钥加密后写入新库。节点、模型配置、旧 AI 密钥及界面偏好不导入。
3. 如任一待导入模块在新库已有保存记录，导入整体中止，不覆盖也不合并。预览数量变化、加密失败或重新加载失败也不会提交。退出后用相同的 `DOGGY_DATA_DIR` 重启核对，原应用仍可使用原库。独立目录只用于试用，正式导入需在目标库再执行一次。

在 macOS 上可显式运行以下校验。目标是内存库，不写默认资料库；使用正式钥匙串路径，首次使用可能创建应用密钥。校验范围为条目数、关联和部分字段、消息顺序与正文、凭证加密标记、重新加载和重复导入保护。

```sh
DOGGY_LEGACY_DB="$HOME/.dog_toolbox/doggy_toolbox.db" cargo test --locked -p doggy-toolbox -j 2 verify_local_legacy_import -- --ignored --nocapture
```

### 从 JSON 备份恢复

1. 先从旧版导出备份，保留原文件。已有 Rust 数据时先在数据中心新建备份，使用不存在的文件名。
2. 在独立目录启动的应用中填写备份完整路径，点击“预览恢复”。Web 1.0 总备份仅恢复命令、提示词和 HTTP 集合。预览列出的模块会被替换，确认前先保存编辑并结束进行中的请求。
3. 凭证在凭证页单独导入。明文密码会在入库前加密，主密钥由 macOS 钥匙串保管，钥匙串不可用时保存失败。`electron-safe-storage` 记录保留原密文并锁定，不能直接读取密码。新版本的加密凭证恢复也需要原钥匙串密钥。
4. 核对条目数和内容后，退出试用进程，不带 `DOGGY_DATA_DIR` 启动即可回到默认库。需要正式导入时再对默认库执行上述步骤。要回退旧应用可直接打开原项目及原库。

新备份不包含节点。恢复旧版 Rust 备份时会跳过 `nodes`，保留当前库里的节点记录；如果备份只有节点，应用会提示没有可恢复的资料。

凭证密码的加密不覆盖整个数据库或备份文件。旧库和历史备份中的节点分享链接、HTTP 请求和对话可能包含敏感信息。请将数据库、备份和用量 CSV 放在源码目录之外，避免误公开。

## 代码与差异

- 狗狗工具箱由 `src/toolbox/` 接入[工具台](crates/tools/README.md)、[资料库](crates/library/README.md)和音频工具。工具台有 48 个入口：Web 的 43 个入口另加 cURL、表格、翻译与划词翻译、倒计时和计算器。表格支持 CSV、TSV 与 JSON 互转，可按列指定类型，不读取二进制 `.xlsx`。图片支持 PNG、JPEG、GIF、WebP、BMP、ICO 和 SVG 预览。资料库包含命令、凭证、提示词和 HTTP 集合，HTTP 请求在后台执行，批量执行中的任务不支持取消。命令和凭证的编辑使用模态弹框，长列表无需滚到底部；凭证列表可逐条显示或隐藏明文密码，同一时刻只展开一条，离开凭证页后自动收起。
- 猫猫存金罐（`src/ledger/`）和牛牛待办（`src/tasks/`）分别管理自己的账本、任务及页面状态，切换工作区不会重建业务状态。
- AI（`src/ai/`）管理对话、图片、设置与后台调用。用量看板（`src/ai/dashboard/`）负责日志增量扫描、筛选聚合、图表与 CSV 导出；`sdk/bridge.mjs` 调用本机 Pi、Claude Code、Codex CLI 并按行返回事件，`sdk/permissions.mjs` 判定路径与单次授权，`sdk/pi-approval.mjs` 与 `sdk/claude-hook.mjs` 接到对应 CLI 的授权入口。输入区、AI 设置、导入选择和会话列表的 Pi、Claude Code、Codex 图标取自本机 Kettu 的 Agent 品牌标识（由 `src/ai/agent_icon.rs` 与 `assets/agents/` 加载），仅用于区分对应 Agent；商标归各自权利人，不声称自绘或官方授权。
- `src/main.rs` 和 `src/desktop.rs` 负责窗口和四块业务的接入。`src/desktop/navigation.rs` 管理工作区与公共入口，`catalog.rs` 负责目录与全局搜索，外观与壁纸也由宿主统一管理。`src/store.rs` 和 `src/backup.rs` 负责 SQLite 文档读写、备份预览和事务恢复。

## 许可证

本项目采用 [MIT 许可证](LICENSE)。

## 验证

```sh
cargo build --locked -j 2
cargo test --locked --workspace -j 2
```

用量统计与桌面入口的定向回归可运行 `cargo test --locked -p doggy-toolbox -j 2 ai::dashboard::` 和 `cargo test --locked -p doggy-toolbox -j 2 desktop::`。

默认测试不访问真实 HTTPS 测试站点。需要联网验证 TLS 时单独执行：

```sh
cargo test --locked -p doggy-library -j 2 https_real_request_via_native_tls -- --ignored
```

工作区测试通过 CPUI 离屏界面验证工具输入、操作和结果。若需逐项核对，在项目根目录执行以下命令，检查新目录内 `ui-workbench.log` 的 `[UI-PASS]` 记录是否覆盖 48 个不同的工具键。同一工具可以有多条操作记录。

```sh
mkdir -p target/verification
verify_dir="$(mktemp -d "$PWD/target/verification/tools-XXXXXXXX")"
DOGGY_UI_VERIFY_DIR="$verify_dir" cargo test --locked -p doggy-tools -j 2 --test ui_workbench
awk '/^\[UI-PASS\]/{print $2}' "$verify_dir/ui-workbench.log" | sort -u | wc -l
```

原生窗口回读验证：使用上面的全新 `trial_dir` 启动，选择深色和紫藤主题，在 macOS 上开启全窗口毛玻璃，再点击 Base64 编解码并退出。再次使用同一个 `trial_dir` 启动，确认标题栏和正文仍为深色，设置中紫藤仍选中、毛玻璃仍开启，再点击同一工具。两次退出后分别运行以下只读查询，`counts.base64` 应从 1 变为 2，`recent` 应以 `base64` 开头。

```sh
sqlite3 -readonly "$trial_dir/doggy.db" "SELECT payload FROM app_documents WHERE module_key='desktop';"
```

用真实 Pi 或 Claude 测试改码时，以下命令会创建独立项目，只批准读写其中的 `price.js`，拒绝启动日常 MCP。将 `pi` 改成 `claude` 可测试另一家。通过时高强度改码后的程序输出 `42`，低强度折叠追问返回 `47`，`diff.png` 中第 2 行由加法改为乘法。

```bash
mkdir -p target/verification &&
project_dir=$(mktemp -d "$PWD/target/verification/project-XXXXXXXX") &&
DOGGY_PROJECT_VERIFY="$project_dir/sample" DOGGY_PROJECT_AGENT=pi cargo test --locked -p doggy-toolbox -- live_project_edit --ignored --nocapture &&
node "$project_dir/sample/price.js"
```

以下命令先用临时目录和回环服务检查桥接鉴权、禁用工具、逐次授权及拒绝路径，不访问日常配置；`isolated_native_resume_bridge` 另用临时 HOME、本机三家 CLI 与回环服务核查原生续聊、工具默认关闭和权限边界。真实识图验证会把指定的合成图发送给三个已配置的服务，请仅使用不含隐私的六位数字测试图，填写实际路径和图中数字。另可单独验证 Pi 拖入、发送、重载和重试。

```sh
cargo test --locked -p doggy-toolbox isolated_sdk_bridge -- --ignored --nocapture
cargo test --locked -p doggy-toolbox isolated_native_resume_bridge -- --ignored --nocapture
DOGGY_VISION_TEST=/绝对路径/测试图.png DOGGY_VISION_EXPECTED=734926 cargo test --locked -p doggy-toolbox -- --ignored --nocapture vision_ live_picture_reopen_and_retry
```
