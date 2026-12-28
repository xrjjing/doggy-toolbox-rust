# doggy-library

狗狗百宝箱「资料库」独立库：命令库、凭证库、Prompt 模板库、HTTP 集合库。自带 CPUI 界面、业务逻辑与单元测试，只通过父级提供的 SQLite `app_documents` 表持久化。

## 1. 接入方式

```rust
use doggy_library::Library;

let mut library = Library::load(&db)?;   // 读取四个文档键；缺失时用各自默认内容
let busy = library.tick(&db);          // 每帧接收请求结果，包括离开资料页时
library.ui(ui, "commands", &db);        // page: commands / credentials / prompts / http
let hits = library.search("查询词");     // Vec<(page, id, title)>
library.open(page, &id);                // 切到对应分组/分类/集合并载入编辑面板
let draft = library.review(page);       // 当前选中条目的非敏感复核草稿，None 表示无选中
```

- 宿主迁移 Web 备份中的凭证段可调用 `doggy_library::import_credentials(&tx, raw)`（在事务内传入 `{credentials:[{id,service,url,account,passwordSecret,passwordEncoding:"plain",extra,order,createdAt,updatedAt}]}`）：复用 `CredentialsState` 的加载与保存流程，AES-256-GCM 加密后覆盖写入 `credentials` 键；结构非法、钥匙串不可用或加解密失败会返回错误（宿主事务回滚），不写明文、不打印密码字段。
- 父级容器：宽度最小约 760、高度自适应纵向滚动；本库页面使用 `w_fill` 铺满，不自行嵌套滚动容器（执行历史展示最近 20 条，详情可展开）。
- 界面样式集中在 `src/ui_kit.rs`：四个页面共享 1px 细线圆角卡片、内联面板、中性标签、主题色 HTTP 方法徽章、强调色选中描边与虚线空态卡片，全部取 `ui.theme()` 的明暗主题令牌；页面不重复渲染宿主 header 已有的模块标题，仅保留摘要与主次操作。
- 数据表由父级初始化：`app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)`。本库只读写 `commands`、`credentials`、`prompts`、`httpCollections` 四个键，不读写其他键。
- 命令、凭证、模板和 HTTP 集合在提交时写入对应文档。写库或凭证加密失败时恢复原记录，保留编辑草稿以便重试。
- HTTP 请求在后台串行执行，完成后通过 `cpui::Waker` 唤醒界面，`tick()` 接收并保存结果。批量执行时遇到无法解析的地址会停在该条，提示序号并保存此前已执行的结果。历史保存失败会恢复原历史，但不会撤销或重发已发出的请求。再次执行前请先核对服务端是否已处理。

## 2. 持久化文档格式（整库备份/恢复用）

四个文档都是 UTF-8 JSON 文本，字段命名与 Web 版 `doggy-toolbox-web` 的 `SqliteDocumentRepository` 一致（camelCase；时间为 UTC `YYYY-MM-DDTHH:MM:SSZ`）。父级整库备份只需复制 `app_documents` 表（或按 `module_key` 导出 JSON 文本），恢复时写回同名字段即可。

### 2.1 `commands`

```json
{
  "version": 1,
  "updatedAt": "2026-01-01T00:00:00Z",
  "tabs": [
    { "id": "default", "name": "默认分组", "order": 0, "createdAt": "...", "updatedAt": "..." }
  ],
  "commands": [
    {
      "id": "cmd-...", "title": "部署检查", "description": "发布前检查",
      "lines": ["docker ps", "docker compose ps"], "tabId": "default",
      "tags": ["运维"], "order": 0, "createdAt": "...", "updatedAt": "..."
    }
  ]
}
```

兼容读取：缺失 `tabs`/`commands` 时补默认分组；`lines` 也兼容旧字段 `commands`（字符串数组或 JSON 字符串）。导出格式与 Web 相同；`lines` 为空过滤，未知 `tabId` 归入 `default`。

### 2.2 `credentials`（含加密）

```json
{
  "version": 1,
  "updatedAt": "...",
  "secretEncoding": "aes-256-gcm-keychain-v1",
  "credentials": [
    {
      "id": "cred-...", "service": "示例服务", "url": "https://example.com",
      "account": "alice",
      "passwordSecret": "<Base64(nonce[12] || ciphertext+tag)>",
      "passwordEncoding": "aes-256-gcm-keychain-v1",
      "extra": ["备注"], "order": 0, "createdAt": "...", "updatedAt": "..."
    }
  ]
}
```

**密码存储规则（强约束）：**

- 非锁定凭证的密码使用 **AES-256-GCM** 加密后写入 `passwordSecret`，`passwordEncoding` 固定为 `aes-256-gcm-keychain-v1`；密文布局为 `Base64(nonce[12] || ciphertext+tag)`，AAD 绑定凭证 `id`，每次保存生成新的随机 nonce。
- 主密钥为 32 字节随机数，保存在 macOS 钥匙串：service `doggy-toolbox`、account `doggy-library.credentials.master-key.v1`（`keyring` crate + `apple-native`/`security-framework`）。首次使用时生成并写入，之后读取复用。
- **任何钥匙串不可用、加解密失败都会直接返回错误**：保存失败时不写库，绝不降级为明文；加载失败时整份凭证文档拒绝加载，不把密文当明文。
- 加载 Web 的 `plain` 旧文档时，明文只在内存中用于编辑/显示，下次保存自动加密。关闭编辑器后内存中仍保留明文以便显隐与编辑，直到进程退出。
- 加载 `electron-safe-storage` 等外部编码记录时本机不解密，保持原 `passwordSecret` 与 `passwordEncoding` 并标记为「外部加密」；UI 禁止直接编辑密码，保存时原样写回，不覆盖、不降级。
- UI 密码输入框默认掩码、支持显隐切换；`search()` 与 `review()` 永不匹配/输出密码明文。

**跨实现备份/恢复限制（必须知悉）：**

- 本实现文档可在 Web 版中正常解析结构和字段；但 Web 的 `PasswordEncoding` 仅识别 `plain` 与 `electron-safe-storage`，看到 `aes-256-gcm-keychain-v1` 时不会解密（会把密文原样当 `passwordSecret` 处理并在 Web 保存时二次包裹），因此**含加密凭证的 Rust→Web 恢复不可还原密码**，需要用户重新录入。
- 本库的加密凭证恢复依赖**同一台 macOS 机器上的钥匙串主密钥**：把 SQLite 备份拷到另一台机器后，加载该文档会报「凭证解密失败」，不会泄露也不会降级；需要在新机器删除后重录。把本库导出的凭证文档 JSON 粘贴到凭证库「导入」时，同一把主密钥可解密还原，换机器则返回明确错误（不静默锁定、不当明文）。
- Web→Rust 恢复：`plain` 凭证可导入并自动加密；`electron-safe-storage` 凭证在没有对应系统密钥时保持「外部加密」锁定状态（与 Web 跨机限制一致）。
- 旧版 Python 总备份 `{app: "狗狗百宝箱", data: {credentials: [...]}}` 可导入（`password` 字段读入后保存时加密）。
- 宿主迁移 Web 凭证段：`doggy_library::import_credentials(db, raw)` 只接受含 `credentials` 数组的 Web 格式 JSON（`passwordEncoding: "plain"`），先校验顶层结构再走与 `CredentialsState::load` 相同的归一化/解密路径，最后由 `save` 加密落库；任一步失败都不写库，也不在错误信息中回显密码。

### 2.3 `prompts`

```json
{
  "version": 1,
  "updatedAt": "...",
  "categories": [
    { "id": "cat_coding", "name": "编程开发", "icon": "</>", "order": 0, "createdAt": "...", "updatedAt": "..." }
  ],
  "templates": [
    {
      "id": "tpl_code_explain", "title": "代码解释", "content": "请解释 {{code}}",
      "categoryId": "cat_coding", "description": "...", "tags": ["代码"],
      "variables": [
        { "name": "code", "type": "text", "defaultValue": "", "options": [] }
      ],
      "isFavorite": false, "isSystem": true, "usageCount": 0, "order": 0,
      "createdAt": "...", "updatedAt": "..."
    }
  ]
}
```

- 键缺失或为 `null` 时注入 Web 同款 5 个默认分类 + 10 个默认模板；显式空数组 `[]` 保留为空。
- `variables` 始终由 `content` 按 `{{name}}`、`{{name:default}}`、`{{name|a|b}}`、`{{name:default|a|b}}` 重新解析，不信任旧文档缓存。
- Prompt JSON 导出/导入格式与 Web `PromptExportDocument` 一致：`{version:"1.0", export_time, templates:[{title,content,description,tags,category_id?}], categories?:[{id,name,icon}]}`；兼容旧版 Python `{success,data,json}` 包装与 `json` 字符串字段。导入按分类名称合并、按模板标题去重（默认跳过，可勾选覆盖）。

### 2.4 `httpCollections`

```json
{
  "version": 1,
  "updatedAt": "...",
  "collections": [
    { "id": "default", "name": "默认集合", "description": "...", "order": 0, "createdAt": "...", "updatedAt": "..." }
  ],
  "requests": [
    {
      "id": "hreq-...", "collectionId": "default", "name": "获取用户", "method": "POST",
      "url": "https://api.example.com/users/{{id}}", "description": "...",
      "headers": [{ "id": "kv-...", "key": "X-Token", "value": "{{token}}", "enabled": true, "description": "" }],
      "params":  [{ "id": "kv-...", "key": "q", "value": "搜索", "enabled": true, "description": "" }],
      "body": { "type": "json", "content": "{\"name\":\"{{name}}\"}" },
      "auth": { "type": "bearer", "token": "{{secret}}", "username": "", "password": "" },
      "tags": ["用户"], "order": 0, "createdAt": "...", "updatedAt": "..."
    }
  ],
  "environments": [
    { "id": "henv-...", "name": "开发", "variables": [{ "id": "kv-...", "key": "id", "value": "42", "enabled": true, "description": "" }], "order": 0, "createdAt": "...", "updatedAt": "..." }
  ],
  "history": [
    {
      "id": "hhist-...", "requestId": "hreq-...", "requestName": "获取用户",
      "environmentId": "henv-...", "environmentName": "开发",
      "method": "POST", "url": "https://api.example.com/users/42?q=搜索",
      "executedAt": "...", "durationMs": 12, "ok": true, "status": 200, "statusText": "OK",
      "responseHeaders": [{ "key": "Content-Type", "value": "application/json" }],
      "responseBody": "...", "responseBodySizeBytes": 123, "responseBodyTruncated": false,
      "resolvedRequest": {
        "requestId": "hreq-...", "environmentId": "henv-...", "method": "POST",
        "url": "https://api.example.com/users/42?q=搜索",
        "headers": [{ "key": "Authorization", "value": "Bearer ..." }],
        "bodyType": "json", "body": "{\"name\":\"狗狗\"}",
        "unresolvedVariables": ["secret"]
      },
      "errorMessage": null
    }
  ]
}
```

- 始终保留 `default` 集合；请求的未知 `collectionId` 归入 `default`；历史只保留仍存在的 `requestId`，单请求最多 50 条、总计最多 500 条、单条响应体最多 10 万字符（超出标记 `responseBodyTruncated`）。
- 变量替换覆盖 URL、query、headers、body、Bearer token 与 Basic 用户名/密码；禁用变量不参与；`{{变量}}` 保留原样并记录到 `unresolvedVariables`。
- 注意：`requests[].auth.token/password` 与 `headers[].value` 是请求定义本身，按 Web 同款以明文/变量形式保存在文档内；只有执行历史里的 `resolvedRequest` 含解析后的实际凭据值（与 Web 一致）。如用户把含密钥的请求写进文档，整库备份会包含这些值，需要父级备份时提示。
- 历史响应体按 10 万字符裁剪，`bodySizeBytes` 记录实际读取字节数（单次读取上限 4 MiB）。

## 3. 功能覆盖（已实现）

### 命令库（`commands`）
- 分组页签：新建、重命名、删除（默认分组禁删，删除分组连带其命令）、切换；分组卡片可点击切换并显示已选中，拖拽卡片可在同一页面调整分组顺序并持久化；默认分组兜底。
- 命令块：新建、编辑、删除，命令行每行一条；跨分组保存时自动排到目标分组末尾。
- 命令拖拽排序：同分组内把命令卡片拖到另一条命令上，松手后按新顺序重写 `order` 并立即落盘（与 Web 视图先移除再按目标原索引插入的规则一致）；落盘失败时回滚内存顺序并显示错误，不显示成功提示。
- 批量文本导入：`标题:` 标题行 + 可选 `# 说明` + 命令行，空行分块；导出当前分组/全部文本可往返。
- JSON 导入：旧版总备份 `{app:"狗狗百宝箱", data:{tabs,commands}}`、Web 命令文档 `{tabs,commands}`（整库覆盖）。
- 搜索与复核草稿（非敏感）。

### 凭证库（`credentials`）
- 新建、编辑、删除；密码掩码/显隐；搜索/复核不输出密码。
- 凭证拖拽排序：拖拽凭证卡片到另一条凭证上可按新顺序重写 `order` 并立即加密落盘，保留当前选中/编辑状态；落盘失败（如钥匙串不可用或数据库不可写）时回滚内存顺序并显示错误，不显示成功提示。
- 宿主迁移 API `doggy_library::import_credentials`：见 §2.2，事务内导入 Web 格式凭证段并加密，失败不回退明文。
- 批量文本导入：空行分块，支持首行 `服务 + URL`、后续 `账号:`/`密码:`/其余行备注，以及 `服务||账号||密码||备注...` 形式。
- JSON 导入：旧版总备份 `data.credentials`（`password` 字段）、Web 凭证文档/备份段 `{credentials:[{passwordSecret/password,passwordEncoding,...}]}`（整库覆盖）。
- AES-256-GCM + macOS 钥匙串主密钥保存（见 §2.2）；外部编码（`electron-safe-storage`）保留锁定不破坏。

### Prompt 模板库（`prompts`）
- 5 个默认分类 + 10 个 Web 同款默认模板（代码解释/优化、Bug 修复、中英互译、文本润色、摘要、会议纪要、周报、SQL、正则）。
- 分类新建/编辑（名称、图标）/删除（删分类后模板归入未分类），卡片点击筛选；分类卡片可拖拽排序并持久化。
- 模板新建/编辑/删除、收藏切换、使用次数累计；模板卡片可在同一分类内拖拽排序并持久化（按新全局顺序重写 `order`，避免跨分类出现重复 `order` 交错；跨分类拖拽不生效）。
- 变量解析与填充预览，支持 `{{变量}}`、`{{变量:默认值}}`、`{{变量|选项1|选项2}}`、`{{变量:默认值|选项1|选项2}}`；选项首项优先于默认值（与 Web `fillPromptTemplate` 一致），缺失变量替换为空；「使用并复制」写入剪贴板并累计 `usageCount`。
- 分类筛选、JSON 导出（全部/当前分类，可选分类段）与导入（合并分类、标题去重/覆盖），兼容旧版 Python Prompt 导出包装。
- 搜索与复核草稿（含变量表与正文）。

### HTTP 集合库（`httpCollections`）
- 集合：新建/编辑（集合信息）、切换；集合卡片可点击切换并显示已选中，拖拽卡片可调整集合顺序并持久化（跨集合拖拽无影响，请求仍归属原集合）；始终保留默认集合。
- 请求：新建/编辑/删除（删除请求连带其历史）；方法 GET/POST/PUT/PATCH/DELETE/HEAD/OPTIONS；查询参数与请求头（每行 `key: value`，`# ` 前缀禁用）；body 类型 none/json/text/form；认证 none/bearer/basic；同集合内请求卡片可拖拽排序并持久化。
- 环境：新建/编辑/删除，变量每行 `key: value`；执行时选择环境；未解析变量警告并随历史记录。全局搜索只匹配环境名和变量名，不匹配变量值。从搜索结果打开或编辑已有环境不会切换运行环境。
- 从 cURL 等格式导入时，请求名可能含完整网址。全局搜索和 AI 复核使用省略网址账号、查询串和片段的名称与路径，复核也不带请求正文。此处理不修改保存的请求或实际执行参数。发送草稿前仍需自行检查说明、标签和自定义请求头。
- 变量替换 + Basic（Base64 username:password）/Bearer 自动注入 `Authorization`；无 Content-Type 时按 body 类型补 `Content-Type`。
- 后台执行：单请求「执行」、当前集合「批量执行」（串行、同一时刻一个任务，打开页面时用 `Waker` 唤醒）；落库历史与响应详情（响应头、响应体前 4000 字符预览、历史正文 10 万字符上限）。
- 格式转换：
  - 导入：cURL 命令（`-X/-H/-d/--data-raw/--data-binary/-u/--url` 常见用法）、Postman v2.1 JSON（拍平目录树，raw/urlencoded body，bearer/basic auth）、OpenAPI 3/Swagger（按 path+method 展开，parameters、requestBody content/example/schema 推导）、Apifox（自有树 + OpenAPI/Postman 兼容格式探测）。
  - 导出：cURL、HTTPie、Fetch/Axios/Python requests/Node.js https/PHP cURL/Go net/http 代码片段、Postman JSON、OpenAPI 3.0.3 JSON、Apifox JSON；导出 OpenAPI/Apifox 时对敏感请求头（Authorization、X-Api-Key、Cookie 等）脱敏为 `***REDACTED***`。
- 安全边界：只允许 `http://`/`https://`（校验失败直接报错，不发请求）；单次响应最多读取 4 MiB；超时 1s~120s（默认 30s）；不读取/不引用凭证库；不提供扫描、探测、爆破类能力。
- HTTPS：使用系统 `native-tls`，并在 `AgentBuilder` 显式装载 `TlsConnector`（ureq 的 `native-tls` feature 本身不会自动启用 TLS 后端，已修复并实测 `https://example.com` 返回 200）。

## 4. 与 Web / Python 参考实现对账差距

> 依据：`doggy-toolbox-web/src/main/services/{command,credential,prompt,http-collection,legacy-import}-service.ts`、`renderer/src/features/http/http-format-converters.ts`、`shared/{ipc-contract,prompt-template-core}.ts`；Python `doggy-toolbox/api.py`、`services/computer_usage.py`、`services/prompt_template.py`。

| 项 | Web/Python 行为 | 本库现状 | 说明 |
| --- | --- | --- | --- |
| 凭证密码存储 | Web 在 Electron 可用时 `electron-safe-storage`，否则 `plain` | 一律 `aes-256-gcm-keychain-v1`（Keychain 主密钥 + AES-256-GCM），无明文降级 | 安全要求更强导致跨 Web 恢复限制，见 §2.2 |
| 凭证界面导出/备份 | Web 备份服务导出整库；UI 无单独凭证导出 | 不做凭证导出（避免明文扩散） | 凭证文档格式见 §2.2，父级整库备份可覆盖 |
| 凭证 `electron-safe-storage` 解密 | Electron 主进程用 `safeStorage` 解密 | 不解密，锁定保留原密文 | 无 Electron 密钥，不破坏原数据 |
| 凭证拖拽排序 | Web 凭证页支持拖拽排序（`reorderCredentials`） | 已实现凭证卡片拖拽排序并持久化（与 Web 同款 splice 规则）；保留当前选中/编辑状态，保存失败回滚并报错 | 复用 `util::drag_reordered_ids` |
| 命令拖拽排序 / 分组重命名 UI | Web 支持页签拖拽排序、命令拖拽排序与页签重命名 | 已实现分组卡片点击切换与拖拽排序、分组重命名（默认分组也可改名）、同分组命令拖拽排序并立即落盘 | 排序采用 Web 同款“先移除源项再插入目标原索引”规则；保存失败回滚内存顺序并报错 |
| 命令旧版导入范围 | Web `legacy-import-service` 支持旧版总备份、Prompt JSON、JSON 备份等打包迁移 | 命令/凭证模块各自支持旧版总备份与 Web 文档导入；无统一迁移向导 | 父级备份/恢复可复用模块导入 |
| Python 命令库旧表迁移 | Python `computer_usage.py` 旧 SQLite 表 `tabs`/`commands` | 只读旧版 JSON 备份，不读 Python 旧库文件 | 禁止读取用户真实库；如需迁移由外部导出 JSON |
| Prompt 拖拽排序与分类编辑 | Web 支持拖拽分类/模板排序、分类编辑（名称/图标） | 已实现：点击分类卡片筛选、拖拽分类排序、分类编辑/新建/删除、同分类模板拖拽排序并持久化 | 模板重排后全局重算 `order`，避免跨分类重复 `order`；不支持跨分类拖拽移动模板 |
| Prompt 默认模板变量类型/选项 | 10 个默认模板与 Web 一致 | 已一致（逐项核对文案与变量） | 见 `prompts.rs` 测试 |
| Prompt 旧版 Python 导入 | Python `export_prompt` 返回 `{success,data,json}`，导入支持 | 已兼容包装与 `json` 字符串；按标题去重 | 分类按名称合并 |
| HTTP 请求导入后自动展开 URL query 到 params | Web `parseCurl`/`parsePostman` 返回 `params: []`（query 留在 URL） | 与 Web 一致 | OpenAPI/Apifox 会填 params |
| HTTP 导出 Postman form body | Web 写 `mode: "urlencoded"` + `raw` | 与 Web 一致（未额外生成 `urlencoded` 数组） | 可被 Postman 导入，但表单数组不完整 |
| HTTP OpenAPI 导出 example | Web 对 header 用 `redactedHeaderValue`，query 用原值 | 已对齐；另对 OpenAPI/Apifox export 脱敏 header | 与 Web 同款敏感 header 列表 |
| HTTP 历史响应体上限 | Web `MAX_HISTORY_RESPONSE_BODY_CHARS = 100_000`，单请求 50 条/总 500 条 | 已对齐 | 另加 4 MiB 读取上限 |
| HTTP HTTPie 导出 | Web 支持 | 已移植 | — |
| HTTP 批量执行/取消 | Web 批量逐条执行；无取消接口 | 串行批量；不支持取消运行中任务 | 任务运行中禁用发起新任务 |
| HTTP 请求/集合排序与拖拽 | Web 支持集合拖拽排序（`reorderCollections`）；请求无拖拽 | 已实现集合卡片点击切换与拖拽排序、集合内请求卡片拖拽排序并持久化 | 请求排序只在当前集合内生效，跨集合拖拽无效；保存失败回滚内存顺序并报错 |
| HTTP 响应体二进制/编码 | Web 按文本显示（`response.text()`） | 按 UTF-8 宽松解码（无效字节替换为 `�`） | 未做二进制预览/图片预览 |
| HTTP 文件上传 multipart | Web 模型也无 multipart | 未支持 | — |
| HTTP 代理/证书/重定向设置 | Web 未暴露 | 未暴露；ureq 默认跟随重定向、读系统代理环境变量（`proxy-from-env` 未启用则无代理） | 当前 ureq 未启用 `proxy-from-env` feature |
| 非 macOS 平台凭证保存 | Web 跨平台 | 非 macOS 拒绝保存密码（无钥匙串），命令/Prompt/HTTP 正常 | 需平台持有同等密钥存储后可扩展 `KeyProvider` |
| 全库备份/恢复、节点、AI | 父级/其他模块负责 | 不属于本库职责 | 本库仅提供四文档读写 |

## 5. 验证

- 单元测试覆盖：四模块文档读写/归一化、Web 字段名往返、旧版备份与 Python Prompt 导出包装导入、Prompt 变量解析与填充优先级、命令分组/命令/凭证/提示词分类与模板/HTTP 集合与请求拖拽排序及持久化（含保存失败回滚与选中项保留）、Prompt 分类编辑、HTTP 变量替换/Basic/Bearer/URL 校验/历史裁剪/异步单请求与批量执行（本机临时 TCP 服务）、cURL/Postman/OpenAPI/Apifox 导入导出与脱敏、凭证 AES-256-GCM 加解密/随机 nonce/AAD 绑定 id/钥匙串失败拒绝落库/外部编码保留/Web 凭证段 `import_credentials` 加密导入与非法结构拒绝、`Library` 搜索/打开/复核与四页面离屏渲染（`cpui::doctest::show`）。
- 默认测试命令：`cargo test -p doggy-library -j 2`（测试使用内存 SQLite 与内存固定测试密钥，不读写用户真实数据库或钥匙串）。
- 真实 CPUI 指针拖拽验证（`src/ui_interaction_tests.rs`）：用 `Context::input` 的 pressed/down/released 驱动 `drag_source`/`drop_target`，覆盖命令分组、HTTP 集合、凭证三种卡片拖拽并回读 `app_documents` 文档（凭证回读用固定测试主密钥解密且断言落盘无明文）；另核对四页在浅色/深色主题下不输出重复模块标题、空库时显示空态卡片。
- 真实 HTTPS 校验（需外网，默认 `#[ignore]`）：`cargo test -p doggy-library -j 2 https_real_request_via_native_tls -- --ignored --nocapture`；通过判据：`https://example.com/` 返回 `status=200` 且响应体包含 `Example Domain`。
- 未覆盖项：真实 macOS 钥匙串读写（为避免在用户钥匙串写入测试条目未执行，生产路径依赖 `keyring`+`security-framework`；`import_credentials` 生产入口因此仅通过非法结构用例验证未触碰钥匙串，加密导入路径用隔离测试密钥验证）、真实外网非 example.com 站点/证书异常/重定向鉴权、Postman 导出的 `urlencoded` 数组完整性、超时 1s 下限的慢响应实测。
