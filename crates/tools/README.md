# doggy-tools

狗狗百宝箱工具台：工具算法、CPUI 界面与测试，全部集中在 `crates/tools`。

## 公开接口

- `pub const TOOLS: &[(&str, &str, &str)]`：`(key, 中文名称, 类别)`，前 43 项与参考实现 `catalog.ts` 的 `toolCatalog` 一一对应且顺序一致；之后包含 cURL、表格转换、日常应用与 MCP/技能安全检查工具。
- `pub struct Workbench`（`Default`）：跨帧复用全部工具状态。
- `pub fn ui(&mut self, ui: &mut cpui::Ui<'_>, key: &str)`：只渲染指定工具主体；父级提供宽度最小约 760、高度自适应的纵向滚动容器与导航 / 收藏 / 最近使用。
- `pub fn review(&self, key: &str) -> Option<String>`：非敏感工具生成 AI 复核草稿；敏感工具（`mask`、`jwt`、`hmac`、`crypto`、`rsa`、`password`、`curl`、`websocket`）返回 `None`。

## 模块划分

| 文件 | 覆盖工具（key） |
| --- | --- |
| `basic_tools.rs` | base64、url、uuid、naming、b64hex、html-entity、unicode、radix、data-convert |
| `format_tools.rs` | json、json-schema、jsonpath、toml、csv、markdown、sql、excel |
| `text_tools.rs` | text、text-sort、charcount、mask、regex、color、password、mock、diff |
| `time_tools.rs` | time、datecalc、cron |
| `net_tools.rs` | ua、ip |
| `crypto_tools.rs` | hash、hmac、jwt、crypto、rsa |
| `media_tools.rs` | qrcode、img-base64、websocket |
| `command_tools.rs` | git、docker、docker-service、docker-swarm、nginx |
| `curl_tool.rs` | curl（Python 版 `tools_m13_utils.js` 移植） |
| `safety_tools.rs` | mcp-config、skill-check（只读校验与预览） |
| `util.rs` / `ui_kit.rs` | 通用编解码、日期换算与 CPUI 界面公共构件 |

## 非阻塞约束

- RSA 密钥生成（2048/4096）在后台线程执行，结果经 `mpsc` 通道回到界面，生成期间用 `ui.request_repaint_after` 轮询并显示进度。
- WebSocket 的连接、收发与自动重连在后台线程执行，界面每 100ms 轮询事件通道；手动断开或界面释放后后台线程立即退出，不继续重连。
- 图片文件 / 二维码 PNG 的读写走 `FileDialog` 回调结果，不做同步等待。
- 图片预览统一限制：文件选择最大 5MB，解码前校验单边 ≤ 8192、总像素 ≤ 16,000,000，超限直接报错而不分配缓冲区。

## 与参考实现的差异（对账）

1. **WebSocket**：参考实现用浏览器原生 `WebSocket`；这里用 `tungstenite` + `native-tls`，支持 `ws://` 与 `wss://`，只保留最近 200 条收发记录。手动关闭会消费 `Close` 指令并退出线程，即使勾选自动重连也不会重连（对齐 Python 版手动断开时关闭自动重连）；事件接收端或指令通道断开（界面状态被释放）时同样停止重连。
2. **二维码**：用 `qrcode` 生成矩阵，自绘 SVG 与 RGBA 像素（PNG 由 `cpui-render::png::encode` 编码）；SVG 用 `<path>` 绘制深色模块，视觉等价但文本结构不同于 `qrcode-generator` 的 `<rect>` 列表。
3. **图片预览**：PNG / JPEG 由 `cpui::Bitmap` 解码；GIF（首帧）用 `gif` 解码，WebP（首帧）用 `cpui` 的 `webp` 特性，BMP / ICO（内嵌 PNG 或 DIB，含 AND 掩码）自解析，SVG 用 `resvg`（默认特性关闭，不含文字与内嵌位图渲染）光栅化。SVG 只允许内嵌 data URI 图片，`resolve_string` 一律拒绝，故不会读取本地路径、`file://` 或远程 URL；SVGZ 压缩格式直接拒绝。预览元信息补充宽高。
4. **JS 语义对齐的已知细节**：
   - `datecalc` 的日期差和年龄按完整月计算，短月截到月末，例如 2024-01-31 到 2024-03-01 为 1 个月零 1 天，总计 30 天。
   - `ua` 沿用参考实现的判断顺序（先判 `Mac OS X` 再判 `iPhone`），iPhone UA 因含 `like Mac OS X` 会显示 macOS。
   - `time` 时区只提供 UTC 与 UTC+8，标准时间文本统一按 UTC 换算后加偏移，未接系统本地时区库。
   - `crypto` 仅实现 AES-128/256、DES 的 ECB + PKCS7（与参考实现一致），未补 CBC/GCM。
   - `curl` `-F` 只切换 POST 方法；参考实现同样只记录 `formData` 而不重建 multipart 表单，二者输出一致。
5. **表格（excel）**：文本表格 / CSV / TSV 与 JSON 互转，接通 Python 版 `tools_m31_utils.js` 的列类型转换（界面按列顺序填 `number,boolean` 等，留空按字符串）；原版 Python 与 Web 都没有实现 `.xlsx` 解析（Python 的 `DEVELOPMENT_PLAN.md` 仅把它列为未完成规划项，依赖里也没有 SheetJS / openpyxl），这里同样不引入二进制表格库。
6. **未核对到原版实现的功能**：两个参考项目源码中都不存在 bcrypt 实现（搜索命中的是 `webcrypto` 子串），因此未加入；`PASSWORD_ALPHABET` 固定为参考实现的字符集。

- **MCP 与技能安全检查**：`mcp-config` 只读读取 MCP 配置，校验并预览 Pi、Claude Code、Codex 的转换结果，不写 Agent 配置；`skill-check` 检查目录或 ZIP 内容，不执行技能脚本。

## 验证

```bash
cargo test -p doggy-tools -j 2
```

当前 105 个单元测试全部通过，覆盖各工具的纯函数逻辑、十六进制 / Base64 / AES-ECB 已知向量、RSA-OAEP 往返、二维码 PNG 解码、GIF / WebP / BMP / ICO / SVG 预览解码与尺寸上限、SVG 外部资源拒绝、WebSocket 本地回环真实收发 / 手动关闭 / 前端丢失停止重连、表格列类型接线、命令生成与 Nginx 校验，以及敏感工具 review() 返回 None 的约束。
