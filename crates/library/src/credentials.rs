//! 凭证模块：安全边界内的凭证增删改查、批量文本导入与旧版备份导入。
//!
//! 持久化文档键为 `credentials`，JSON 结构与 Web 版 `CredentialService` 的
//! `StoredCredentialState` 对齐：
//! `{ "version": 1, "updatedAt": "...", "secretEncoding": "plain", "credentials": [...] }`。
//!
//! 安全约定：
//! - 密码字段在 UI 默认掩码、支持显隐切换；复核草稿与搜索永远不输出密码。
//! - 密码落盘前使用 AES-256-GCM 加密（`passwordEncoding = aes-256-gcm-keychain-v1`），
//!   主密钥随机生成并保存在 macOS 钥匙串（service `doggy-toolbox`，account
//!   `doggy-library.credentials.master-key.v1`）；密文格式为 Base64(nonce[12] || ciphertext+tag)，
//!   AAD 绑定凭证 id，防止密文被挪用到其他条目。
//! - 钥匙串不可用或加解密失败时直接报错，绝不降级为明文落库；读入 Web 的 `plain` 旧数据会在
//!   内存中保留明文供编辑，并在下次保存时自动加密。
//! - 读入 Web 的 `electron-safe-storage` 密文时本机无法解密，保持原密文与编码并标记为外部加密，
//!   绝不覆盖或当明文重新编码。

use std::collections::HashMap;
use std::sync::Arc;

use aes_gcm::aead::rand_core::RngCore;
use aes_gcm::aead::{Aead, OsRng, Payload};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use cpui::Ui;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::storage;
use crate::ui_kit;
use crate::util::*;

/// 本实现写入的密码编码标识；与 Web 的 `plain` / `electron-safe-storage` 区分。
pub(crate) const SECRET_ENCODING: &str = "aes-256-gcm-keychain-v1";
const KEYCHAIN_SERVICE: &str = "doggy-toolbox";
const KEYCHAIN_ACCOUNT: &str = "doggy-library.credentials.master-key.v1";
const NONCE_LEN: usize = 12;

/// 主密钥来源。生产实现走系统钥匙串；测试注入隔离的内存密钥，绝不触碰用户真实钥匙串。
pub(crate) trait KeyProvider: Send + Sync {
    fn master_key(&self) -> Result<[u8; 32], String>;
}

struct KeychainKeyProvider;

#[cfg(target_os = "macos")]
impl KeyProvider for KeychainKeyProvider {
    fn master_key(&self) -> Result<[u8; 32], String> {
        let entry = keyring::Entry::new(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
            .map_err(|error| format!("无法访问 macOS 钥匙串：{error}"))?;
        match entry.get_password() {
            Ok(secret) => decode_master_key(&secret),
            Err(keyring::Error::NoEntry) => {
                let mut key = [0u8; 32];
                OsRng.fill_bytes(&mut key);
                entry
                    .set_password(&BASE64.encode(key))
                    .map_err(|error| format!("写入 macOS 钥匙串主密钥失败：{error}"))?;
                Ok(key)
            }
            Err(error) => Err(format!("读取 macOS 钥匙串主密钥失败：{error}")),
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl KeyProvider for KeychainKeyProvider {
    fn master_key(&self) -> Result<[u8; 32], String> {
        Err("当前平台未接入系统钥匙串；为避免凭证密码明文落盘，已拒绝保存密码".to_string())
    }
}

fn decode_master_key(secret: &str) -> Result<[u8; 32], String> {
    let bytes = BASE64
        .decode(secret.trim())
        .map_err(|_| "钥匙串中的凭证主密钥不是合法 Base64".to_string())?;
    if bytes.len() != 32 {
        return Err(format!(
            "钥匙串中的凭证主密钥长度异常：{} 字节（期望 32 字节）",
            bytes.len()
        ));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn cipher_for(provider: &dyn KeyProvider) -> Result<Aes256Gcm, String> {
    let key = provider.master_key()?;
    Aes256Gcm::new_from_slice(&key).map_err(|_| "初始化 AES-256-GCM 失败".to_string())
}

/// 加密单条凭证密码，返回 Base64(nonce || ciphertext+tag)。每次调用生成新随机 nonce。
pub(crate) fn encrypt_secret(
    provider: &dyn KeyProvider,
    id: &str,
    plaintext: &str,
) -> Result<String, String> {
    let cipher = cipher_for(provider)?;
    let mut nonce = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce);
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext.as_bytes(),
                aad: id.as_bytes(),
            },
        )
        .map_err(|_| "加密凭证密码失败".to_string())?;
    let mut blob = Vec::with_capacity(NONCE_LEN + ciphertext.len());
    blob.extend_from_slice(&nonce);
    blob.extend_from_slice(&ciphertext);
    Ok(BASE64.encode(blob))
}

/// 解密单条凭证密码；任何失败都返回错误，调用方不得回退到明文。
pub(crate) fn decrypt_secret(
    provider: &dyn KeyProvider,
    id: &str,
    encoded: &str,
) -> Result<String, String> {
    let cipher = cipher_for(provider)?;
    let blob = BASE64
        .decode(encoded.trim())
        .map_err(|error| format!("凭证 {id} 的密文不是合法 Base64：{error}"))?;
    if blob.len() < NONCE_LEN + 16 {
        return Err(format!("凭证 {id} 的密文长度异常"));
    }
    let (nonce, ciphertext) = blob.split_at(NONCE_LEN);
    let plaintext = cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad: id.as_bytes(),
            },
        )
        .map_err(|_| format!("凭证 {id} 解密失败：钥匙串主密钥不匹配或密文已损坏"))?;
    String::from_utf8(plaintext).map_err(|_| format!("凭证 {id} 解密结果不是合法 UTF-8"))
}

/// 落盘凭证记录，字段名与 Web 版 `StoredCredentialRecord` 一致。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct StoredCredential {
    #[serde(deserialize_with = "de_string")]
    pub id: String,
    #[serde(deserialize_with = "de_string")]
    pub service: String,
    #[serde(deserialize_with = "de_string")]
    pub url: String,
    #[serde(deserialize_with = "de_string")]
    pub account: String,
    #[serde(deserialize_with = "de_string")]
    pub password_secret: String,
    #[serde(deserialize_with = "de_string")]
    pub password_encoding: String,
    #[serde(deserialize_with = "de_string_vec")]
    pub extra: Vec<String>,
    #[serde(deserialize_with = "de_i64")]
    pub order: i64,
    #[serde(deserialize_with = "de_string")]
    pub created_at: String,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
}

impl Default for StoredCredential {
    fn default() -> Self {
        Self {
            id: String::new(),
            service: String::new(),
            url: String::new(),
            account: String::new(),
            password_secret: String::new(),
            password_encoding: String::new(),
            extra: Vec::new(),
            order: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// 落盘文档。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct CredentialsDocument {
    pub version: u32,
    #[serde(deserialize_with = "de_string")]
    pub updated_at: String,
    #[serde(deserialize_with = "de_string")]
    pub secret_encoding: String,
    pub credentials: Vec<StoredCredential>,
}

impl Default for CredentialsDocument {
    fn default() -> Self {
        Self {
            version: 1,
            updated_at: String::new(),
            secret_encoding: "plain".to_string(),
            credentials: Vec::new(),
        }
    }
}

/// 内存中的凭证。`locked` 为真表示密文由外部编码产生（如系统钥匙串），本机不解码也不覆盖。
#[derive(Debug, Clone, Default)]
pub(crate) struct Credential {
    pub id: String,
    pub service: String,
    pub url: String,
    pub account: String,
    pub password: String,
    pub extra: Vec<String>,
    pub order: i64,
    pub created_at: String,
    pub updated_at: String,
    pub locked: bool,
    pub locked_encoding: String,
    /// 外部编码时保留的原始密文，保存时原样写回。
    locked_secret: String,
}

impl Credential {
    /// 把落盘记录转成内存凭证：`plain` 直接读明文；本实现编码用主密钥解密；
    /// 其他编码（如 `electron-safe-storage`）保持锁定原样保留。
    fn from_stored(
        stored: StoredCredential,
        default_encoding: &str,
        provider: &dyn KeyProvider,
    ) -> Result<Self, String> {
        let encoding = if stored.password_encoding.is_empty() {
            if default_encoding.is_empty() {
                "plain".to_string()
            } else {
                default_encoding.to_string()
            }
        } else {
            stored.password_encoding
        };
        let (password, locked) = if encoding == "plain" {
            (stored.password_secret.clone(), false)
        } else if encoding == SECRET_ENCODING {
            (
                decrypt_secret(provider, &stored.id, &stored.password_secret)?,
                false,
            )
        } else {
            (String::new(), true)
        };
        Ok(Self {
            id: stored.id,
            service: stored.service,
            url: stored.url,
            account: stored.account,
            password,
            extra: stored.extra,
            order: stored.order,
            created_at: stored.created_at,
            updated_at: stored.updated_at,
            locked,
            locked_encoding: if locked { encoding } else { SECRET_ENCODING.to_string() },
            locked_secret: if locked { stored.password_secret } else { String::new() },
        })
    }

    /// 转回落盘记录：非锁定记录在此加密，钥匙串不可用会返回错误，绝不写明文。
    fn to_stored(&self, provider: &dyn KeyProvider) -> Result<StoredCredential, String> {
        if self.locked {
            Ok(StoredCredential {
                id: self.id.clone(),
                service: self.service.clone(),
                url: self.url.clone(),
                account: self.account.clone(),
                password_secret: self.locked_secret.clone(),
                password_encoding: self.locked_encoding.clone(),
                extra: self.extra.clone(),
                order: self.order,
                created_at: self.created_at.clone(),
                updated_at: self.updated_at.clone(),
            })
        } else {
            Ok(StoredCredential {
                id: self.id.clone(),
                service: self.service.clone(),
                url: self.url.clone(),
                account: self.account.clone(),
                password_secret: encrypt_secret(provider, &self.id, &self.password)?,
                password_encoding: SECRET_ENCODING.to_string(),
                extra: self.extra.clone(),
                order: self.order,
                created_at: self.created_at.clone(),
                updated_at: self.updated_at.clone(),
            })
        }
    }
}

#[derive(Clone)]
pub(crate) struct CredentialsState {
    pub updated_at: String,
    pub credentials: Vec<Credential>,
    key_provider: Arc<dyn KeyProvider>,
}

fn normalize(
    doc: CredentialsDocument,
    key_provider: Arc<dyn KeyProvider>,
) -> Result<CredentialsState, String> {
    let timestamp = if doc.updated_at.is_empty() {
        now_iso()
    } else {
        doc.updated_at.clone()
    };
    let default_encoding = if doc.secret_encoding.is_empty() {
        "plain".to_string()
    } else {
        doc.secret_encoding
    };
    let mut credentials: Vec<Credential> = Vec::new();
    for stored in doc.credentials {
        if stored.id.is_empty() {
            continue;
        }
        let created = if stored.created_at.is_empty() {
            timestamp.clone()
        } else {
            stored.created_at.clone()
        };
        let updated = if stored.updated_at.is_empty() {
            timestamp.clone()
        } else {
            stored.updated_at.clone()
        };
        let service = sanitize_text(&stored.service);
        let url = sanitize_text(&stored.url);
        let account = sanitize_text(&stored.account);
        let extra: Vec<String> = stored
            .extra
            .iter()
            .map(|line| sanitize_text(line))
            .filter(|line| !line.is_empty())
            .collect();
        let mut credential =
            Credential::from_stored(stored, &default_encoding, key_provider.as_ref())?;
        credential.service = if service.is_empty() {
            "未命名服务".to_string()
        } else {
            service
        };
        credential.url = url;
        credential.account = account;
        credential.extra = extra;
        credential.created_at = created;
        credential.updated_at = updated;
        credentials.push(credential);
    }
    sort_credentials(&mut credentials);
    Ok(CredentialsState {
        updated_at: timestamp,
        credentials,
        key_provider,
    })
}

fn sort_credentials(credentials: &mut [Credential]) {
    credentials.sort_by(|left, right| {
        left.order
            .cmp(&right.order)
            .then_with(|| left.created_at.cmp(&right.created_at))
    });
}

/// 凭据编辑表单草稿。
#[derive(Debug, Clone, Default)]
pub(crate) struct CredentialDraft {
    pub id: Option<String>,
    pub service: String,
    pub url: String,
    pub account: String,
    pub password: String,
    pub extra: String,
    pub locked: bool,
}

impl CredentialsState {
    /// 生产加载入口：主密钥来自系统钥匙串。
    pub fn load(raw: Option<&str>) -> Result<Self, String> {
        Self::load_with_key_provider(raw, Arc::new(KeychainKeyProvider))
    }

    /// 可注入主密钥来源的加载入口（测试使用隔离内存密钥，不触碰真实钥匙串）。
    pub(crate) fn load_with_key_provider(
        raw: Option<&str>,
        key_provider: Arc<dyn KeyProvider>,
    ) -> Result<Self, String> {
        let doc = match raw {
            Some(text) => serde_json::from_str::<CredentialsDocument>(text)
                .map_err(|error| format!("解析 credentials 文档失败：{error}"))?,
            None => CredentialsDocument::default(),
        };
        normalize(doc, key_provider)
    }

    /// 保存凭证文档。所有非锁定记录先经 AES-256-GCM 加密；钥匙串不可用或加密失败时返回错误且不写库。
    pub fn save(&self, db: &Connection) -> Result<(), String> {
        let mut credentials = Vec::with_capacity(self.credentials.len());
        for item in &self.credentials {
            credentials.push(item.to_stored(self.key_provider.as_ref())?);
        }
        let document = CredentialsDocument {
            version: 1,
            updated_at: self.updated_at.clone(),
            secret_encoding: SECRET_ENCODING.to_string(),
            credentials,
        };
        storage::write_document(db, storage::KEY_CREDENTIALS, &document)
    }

    pub fn find(&self, id: &str) -> Option<&Credential> {
        self.credentials.iter().find(|item| item.id == id)
    }

    pub fn save_credential(&mut self, draft: &CredentialDraft) -> Result<String, String> {
        let service = sanitize_text(&draft.service);
        if service.is_empty() {
            return Err("服务名称不能为空".to_string());
        }
        let url = sanitize_text(&draft.url);
        let account = sanitize_text(&draft.account);
        let password = sanitize_text(&draft.password);
        let extra: Vec<String> = draft
            .extra
            .split('\n')
            .map(sanitize_text)
            .filter(|line| !line.is_empty())
            .collect();
        let timestamp = now_iso();

        let target_id = match draft.id.as_deref().filter(|id| !id.is_empty()) {
            Some(existing_id) if self.credentials.iter().any(|c| c.id == existing_id) => {
                let index = self
                    .credentials
                    .iter()
                    .position(|c| c.id == existing_id)
                    .unwrap();
                let current = &mut self.credentials[index];
                if current.locked {
                    return Err(format!(
                        "该凭证使用外部编码（{}），本机无法解密编辑；请删除后重新创建",
                        current.locked_encoding
                    ));
                }
                current.service = service;
                current.url = url;
                current.account = account;
                current.password = password;
                current.extra = extra;
                current.updated_at = timestamp.clone();
                current.id.clone()
            }
            _ => {
                let id = new_id("cred");
                let order = self
                    .credentials
                    .iter()
                    .map(|item| item.order)
                    .max()
                    .unwrap_or(-1)
                    + 1;
                self.credentials.push(Credential {
                    id: id.clone(),
                    service,
                    url,
                    account,
                    password,
                    extra,
                    order,
                    created_at: timestamp.clone(),
                    updated_at: timestamp.clone(),
                    locked: false,
                    locked_encoding: "plain".to_string(),
                    locked_secret: String::new(),
                });
                id
            }
        };
        self.updated_at = timestamp;
        sort_credentials(&mut self.credentials);
        Ok(target_id)
    }

    pub fn delete_credential(&mut self, id: &str) -> bool {
        let before = self.credentials.len();
        self.credentials.retain(|item| item.id != id);
        let removed = before != self.credentials.len();
        if removed {
            self.updated_at = now_iso();
        }
        removed
    }

    /// 凭证拖拽排序：把 `source_id` 移动到 `target_id` 原来的位置，
    /// 按新顺序重写全部凭证的 `order` 并刷新 `updatedAt`；无效拖拽（同项/未知 id）返回 false。
    pub fn reorder_credentials(&mut self, source_id: &str, target_id: &str) -> bool {
        let current: Vec<String> = self
            .credentials
            .iter()
            .map(|credential| credential.id.clone())
            .collect();
        let Some(reordered) = drag_reordered_ids(&current, source_id, target_id) else {
            return false;
        };
        let timestamp = now_iso();
        let new_order: HashMap<String, i64> = reordered
            .into_iter()
            .enumerate()
            .map(|(index, id)| (id, index as i64))
            .collect();
        for credential in &mut self.credentials {
            if let Some(order) = new_order.get(&credential.id) {
                credential.order = *order;
                credential.updated_at = timestamp.clone();
            }
        }
        self.updated_at = timestamp;
        sort_credentials(&mut self.credentials);
        true
    }

    /// 批量导入入口：旧版总备份 JSON / 凭证文档或备份段 JSON / 文本块。
    pub fn import_text(&mut self, text: &str) -> Result<String, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("导入内容为空".to_string());
        }
        if trimmed.starts_with('{') {
            let value = parse_json(trimmed, "凭证导入")?;
            let count = self.import_json(&value)?;
            return Ok(format!("已导入 {count} 条凭证（覆盖当前凭证库）"));
        }
        let parsed = parse_credential_blocks(trimmed);
        if parsed.is_empty() {
            return Err("未解析到凭证块：每块之间用空行分隔，首行写服务名称".to_string());
        }
        let timestamp = now_iso();
        let count = parsed.len();
        for mut draft in parsed {
            let order = self
                .credentials
                .iter()
                .map(|item| item.order)
                .max()
                .unwrap_or(-1)
                + 1;
            let id = new_id("cred");
            self.credentials.push(Credential {
                id,
                service: draft.service.clone(),
                url: draft.url.clone(),
                account: draft.account.clone(),
                password: draft.password.clone(),
                extra: draft.extra.clone(),
                order,
                created_at: timestamp.clone(),
                updated_at: timestamp.clone(),
                locked: false,
                locked_encoding: "plain".to_string(),
                locked_secret: String::new(),
            });
            draft.password.clear();
        }
        self.updated_at = timestamp;
        sort_credentials(&mut self.credentials);
        Ok(format!("已导入 {count} 条凭证"))
    }

    fn import_json(&mut self, root: &Value) -> Result<usize, String> {
        let timestamp = now_iso();
        let array = if root.get("app").and_then(Value::as_str) == Some("狗狗百宝箱") {
            root.get("data")
                .and_then(|data| data.get("credentials"))
                .and_then(Value::as_array)
                .cloned()
                .ok_or_else(|| "旧版备份缺少 data.credentials 数组".to_string())?
        } else if let Some(items) = root.get("credentials").and_then(Value::as_array) {
            items.clone()
        } else if let Some(items) = root
            .get("data")
            .and_then(|data| data.get("credentials"))
            .and_then(Value::as_array)
        {
            items.clone()
        } else {
            return Err(
                "无法识别的凭证 JSON：需要旧版总备份（data.credentials）或凭证文档（credentials）"
                    .to_string(),
            );
        };

        let mut credentials = Vec::new();
        for (index, item) in array.iter().enumerate() {
            let service = json_text(item, "service");
            let mut secret = json_text(item, "passwordSecret");
            let encoding = json_text(item, "passwordEncoding");
            if secret.is_empty() {
                secret = json_text(item, "password");
            }
            let id = match json_text(item, "id") {
                text if text.is_empty() => new_id("cred"),
                text => text,
            };
            // 旧版/Web 文档可能缺失 passwordEncoding，按 plain 处理；本实现编码则用主密钥解密。
            let (password, locked) = if encoding.is_empty() || encoding == "plain" {
                (secret.clone(), false)
            } else if encoding == SECRET_ENCODING {
                (
                    decrypt_secret(self.key_provider.as_ref(), &id, &secret).map_err(|error| {
                        format!("导入的凭证 {id} 无法用本机钥匙串解密（可能来自其他机器）：{error}")
                    })?,
                    false,
                )
            } else {
                (String::new(), true)
            };
            let created_at = match json_text(item, "createdAt") {
                text if text.is_empty() => timestamp.clone(),
                text => text,
            };
            let updated_at = match json_text(item, "updatedAt") {
                text if text.is_empty() => timestamp.clone(),
                text => text,
            };
            credentials.push(Credential {
                id,
                service: if service.is_empty() {
                    format!("导入凭证 {}", index + 1)
                } else {
                    service
                },
                url: json_text(item, "url"),
                account: json_text(item, "account"),
                password,
                extra: sanitize_tags(&json_string_array(item, "extra")),
                order: json_i64(item, "order", index as i64),
                created_at,
                updated_at,
                locked,
                locked_encoding: if locked {
                    encoding
                } else {
                    SECRET_ENCODING.to_string()
                },
                locked_secret: if locked { secret } else { String::new() },
            });
        }
        let count = credentials.len();
        sort_credentials(&mut credentials);
        self.credentials = credentials;
        self.updated_at = timestamp;
        Ok(count)
    }

    /// 供父级搜索弹窗使用。刻意不匹配密码字段，避免通过搜索探测密码。
    pub fn search(&self, query_lower: &str) -> Vec<(String, String, String)> {
        let mut results = Vec::new();
        for item in &self.credentials {
            let haystack = format!(
                "{} {} {} {}",
                item.service,
                item.url,
                item.account,
                item.extra.join(" ")
            )
            .to_lowercase();
            if query_lower.is_empty() || haystack.contains(query_lower) {
                let title = if item.account.is_empty() {
                    item.service.clone()
                } else {
                    format!("{} · {}", item.service, item.account)
                };
                results.push(("credentials".to_string(), item.id.clone(), title));
            }
        }
        results
    }

    /// 非敏感复核草稿：绝不输出明文密码。
    pub fn review(&self, id: &str) -> Option<String> {
        let item = self.find(id)?;
        let mut output = String::new();
        output.push_str("[凭证复核草稿]\n");
        output.push_str("（草稿不包含明文密码，仅用于核对条目信息）\n");
        output.push_str(&format!("服务：{}\n", item.service));
        if !item.url.is_empty() {
            output.push_str(&format!("地址：{}\n", item.url));
        }
        if !item.account.is_empty() {
            output.push_str(&format!("账号：{}\n", item.account));
        }
        if !item.extra.is_empty() {
            output.push_str(&format!("备注：{}\n", item.extra.join(" | ")));
        }
        if item.locked {
            output.push_str(&format!(
                "密码：外部编码（{}），本机未解密\n",
                item.locked_encoding
            ));
        } else if item.password.is_empty() {
            output.push_str("密码：未设置\n");
        } else {
            output.push_str("密码：已隐藏\n");
        }
        Some(output.trim_end().to_string())
    }
}

/// 校验宿主输入的顶层结构：必须是 JSON 对象且 `credentials` 为数组，
/// 避免空壳/错误文件静默清空已有凭证；错误信息不回显任何字段值。
fn validate_credentials_import(raw: &str) -> Result<(), String> {
    let value: Value = serde_json::from_str(raw)
        .map_err(|error| format!("解析凭证导入 JSON 失败：{error}"))?;
    if !value.get("credentials").is_some_and(Value::is_array) {
        return Err("凭证导入 JSON 缺少 credentials 数组".to_string());
    }
    Ok(())
}

/// 宿主迁移入口：导入 Web 格式凭证段 `{credentials:[...]}` 并加密落库。
///
/// 调用顺序：先校验顶层 `credentials` 为数组（拒绝错误/空壳 JSON，防止误清空已有凭证），
/// 再复用 `CredentialsState::load` 归一化（`plain` 读入内存、本实现编码解密、外部编码锁定保留），
/// 最后由 `save` 逐条 AES-256-GCM 加密写入。
/// 钥匙串不可用、解密或加密失败均直接返回错误且不写库，绝不回退明文；
/// 任何错误信息与日志都不包含密码字段。返回导入后的凭证条数。
pub(crate) fn import_credentials(db: &Connection, raw: &str) -> Result<usize, String> {
    validate_credentials_import(raw)?;
    let state = CredentialsState::load(Some(raw))?;
    let count = state.credentials.len();
    state.save(db)?;
    Ok(count)
}

/// 测试入口：用隔离密钥走与 `load` 相同的归一化/解密流程。
#[cfg(test)]
fn import_credentials_with_provider(
    db: &Connection,
    raw: &str,
    provider: Arc<dyn KeyProvider>,
) -> Result<usize, String> {
    validate_credentials_import(raw)?;
    let state = CredentialsState::load_with_key_provider(Some(raw), provider)?;
    let count = state.credentials.len();
    state.save(db)?;
    Ok(count)
}

/// 文本块解析的中间结构（不对外暴露密码）。
#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedCredentialBlock {
    service: String,
    url: String,
    account: String,
    password: String,
    extra: Vec<String>,
}

fn split_blocks(text: &str) -> Vec<Vec<String>> {
    let mut blocks = Vec::new();
    let mut buffer = Vec::new();
    for raw_line in text.split('\n') {
        let line = raw_line.replace('\r', "");
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !buffer.is_empty() {
                blocks.push(std::mem::take(&mut buffer));
            }
            continue;
        }
        buffer.push(line.to_string());
    }
    if !buffer.is_empty() {
        blocks.push(buffer);
    }
    blocks
}

fn find_url(text: &str) -> Option<String> {
    let http = text.find("http://");
    let https = text.find("https://");
    let start = match (http, https) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }?;
    let rest = &text[start..];
    let end = rest
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace())
        .map(|(index, _)| index)
        .unwrap_or(rest.len());
    let url = &rest[..end];
    if url.len() <= 8 { None } else { Some(url.to_string()) }
}

fn strip_labeled(line: &str, labels: &[&str]) -> Option<String> {
    let index = line.find([':', '：'])?;
    let label = line[..index].trim().to_ascii_lowercase();
    if labels.iter().any(|candidate| *candidate == label) {
        Some(line[index..].trim_start_matches([':', '：']).trim().to_string())
    } else {
        None
    }
}

fn parse_credential_block(lines: &[String]) -> Option<ParsedCredentialBlock> {
    if lines.is_empty() {
        return None;
    }
    let merged = lines.join(" ");
    if merged.contains("||") {
        let parts: Vec<String> = merged.split("||").map(|part| part.trim().to_string()).collect();
        let service_url = parts.first().cloned().unwrap_or_default();
        let url = find_url(&service_url).unwrap_or_default();
        let service = {
            let stripped = sanitize_text(&service_url.replace(&url, ""));
            if stripped.is_empty() {
                sanitize_text(&service_url)
            } else {
                stripped
            }
        };
        if service.is_empty() {
            return None;
        }
        return Some(ParsedCredentialBlock {
            service: service
                .trim_end_matches(|ch: char| ch == '.' || ch.is_whitespace())
                .to_string(),
            url,
            account: parts.get(1).cloned().unwrap_or_default(),
            password: parts.get(2).cloned().unwrap_or_default(),
            extra: parts
                .iter()
                .skip(3)
                .map(|part| sanitize_text(part))
                .filter(|part| !part.is_empty())
                .collect(),
        });
    }

    let mut service = sanitize_text(
        lines[0]
            .trim_end_matches(':')
            .trim_end_matches('：'),
    );
    let mut url = String::new();
    let mut account = String::new();
    let mut password = String::new();
    let mut extra = Vec::new();

    if let Some(found) = find_url(&service) {
        url = found.clone();
        service = sanitize_text(&service.replace(&found, ""));
    }

    for raw_line in lines.iter().skip(1) {
        let line = sanitize_text(raw_line);
        if line.is_empty() {
            continue;
        }
        if let Some(value) = strip_labeled(
            &line,
            &["账号", "loginname", "username", "用户", "用户名"],
        ) {
            account = sanitize_text(&value);
            continue;
        }
        if let Some(value) = strip_labeled(&line, &["密码", "password", "pwd"]) {
            password = sanitize_text(&value);
            continue;
        }
        if url.is_empty()
            && let Some(found) = find_url(&line)
        {
            url = found;
            continue;
        }
        if account.is_empty() {
            account = line;
            continue;
        }
        if password.is_empty() {
            password = line;
            continue;
        }
        extra.push(line);
    }

    if service.is_empty() {
        return None;
    }
    Some(ParsedCredentialBlock {
        service,
        url,
        account,
        password,
        extra,
    })
}

fn parse_credential_blocks(text: &str) -> Vec<ParsedCredentialBlock> {
    split_blocks(text)
        .iter()
        .filter_map(|block| parse_credential_block(block))
        .collect()
}

/// 凭证卡片的拖拽载荷，只有凭证列表的落点会接收。
struct CredentialDrag(String);

/// 凭证页临时交互状态（不落盘）。
pub(crate) struct CredentialsUi {
    pub selected_id: Option<String>,
    pub editing: bool,
    pub draft: CredentialDraft,
    pub show_import: bool,
    pub import_text: String,
    pub status: Option<(bool, String)>,
    /// 列表中当前展开明文密码的凭证 id；同一时刻只允许一条展开。
    pub revealed_id: Option<String>,
}

impl Default for CredentialsUi {
    fn default() -> Self {
        Self {
            selected_id: None,
            editing: false,
            draft: CredentialDraft::default(),
            show_import: false,
            import_text: String::new(),
            status: None,
            revealed_id: None,
        }
    }
}

impl CredentialsUi {
    pub fn load_draft(&mut self, state: &CredentialsState, id: &str) {
        if let Some(item) = state.find(id) {
            self.selected_id = Some(item.id.clone());
            self.revealed_id = None;
            self.draft = CredentialDraft {
                id: Some(item.id.clone()),
                service: item.service.clone(),
                url: item.url.clone(),
                account: item.account.clone(),
                password: item.password.clone(),
                extra: item.extra.join("\n"),
                locked: item.locked,
            };
            self.editing = true;
        }
    }

    pub fn start_new(&mut self) {
        self.selected_id = None;
        self.revealed_id = None;
        self.draft = CredentialDraft::default();
        self.editing = true;
    }
}

/// 加密或写库失败时用操作前快照恢复，不再访问钥匙串，也不覆盖编辑草稿。
fn persist_credentials(
    state: &mut CredentialsState,
    view: &mut CredentialsUi,
    db: &Connection,
    before: CredentialsState,
) -> bool {
    match state.save(db) {
        Ok(()) => true,
        Err(error) => {
            *state = before;
            view.status = Some((false, error));
            false
        }
    }
}

/// 应用凭证拖拽顺序并落盘；保存失败时回滚内存顺序，避免界面顺序看似已保存（排序假成功）。
fn reorder_credentials_and_persist(
    state: &mut CredentialsState,
    view: &mut CredentialsUi,
    db: &Connection,
    source_id: &str,
    target_id: &str,
) -> bool {
    let before = state.clone();
    state.reorder_credentials(source_id, target_id) && persist_credentials(state, view, db, before)
}

/// 渲染凭证库页面。
pub(crate) fn render(
    ui: &mut Ui<'_>,
    state: &mut CredentialsState,
    view: &mut CredentialsUi,
    db: &Connection,
) {
    // 页面级 transient 标记：离开凭证页后 cpui 会回收 local，返回时自动收起已展开的密码。
    let continued = ui.local_mut(("credentials-reveal-session",), || false, |seen| {
        let continued = *seen;
        *seen = true;
        continued
    });
    if !continued {
        view.revealed_id = None;
    }
    let total = state.credentials.len();
    ui.column().w_fill().gap(12).children(|ui| {
        // 宿主 header 已显示「凭证管理」标题，页面只保留摘要与主次操作。
        ui_kit::toolbar(ui).children(|ui| {
            ui.badge(format!("{total} 条凭证"));
            ui.spacer();
            if ui.button("新建凭证").primary().clicked() {
                view.start_new();
            }
            if ui.button("导入").outline().clicked() {
                view.show_import = !view.show_import;
            }
        });

        if let Some((ok, message)) = view.status.clone() {
            if ok {
                ui.alert(message).success();
            } else {
                ui.alert(message).danger();
            }
        }

        ui.text("密码默认掩码显示；搜索与复核草稿不会输出密码明文。")
            .text_sm()
            .muted();

        if view.show_import {
            ui_kit::panel(ui).children(|ui| {
                ui.text("导入凭证").font_semibold();
                ui.text("支持三种输入：1) 文本块（空行分隔，首行服务名，可写 账号: / 密码: 或 `服务||账号||密码`）；2) 旧版总备份 JSON（覆盖）；3) Web 凭证文档/备份段 JSON（覆盖）。")
                    .text_sm()
                    .muted();
                ui.textarea(&mut view.import_text)
                    .multiline(6)
                    .mono()
                    .placeholder("示例服务 https://example.com\n账号: demo\n密码: ******\n备注一行");
                ui.row().gap(8).children(|ui| {
                    if ui.button("导入").primary().clicked() {
                        let text = view.import_text.clone();
                        let before = state.clone();
                        match state.import_text(&text) {
                            Ok(message) => {
                                if persist_credentials(state, view, db, before) {
                                    view.status = Some((true, message));
                                    view.editing = false;
                                }
                            }
                            Err(error) => view.status = Some((false, error)),
                        }
                    }
                    if ui.button("清空输入").outline().clicked() {
                        view.import_text.clear();
                    }
                });
            });
        }

        let items: Vec<Credential> = state.credentials.clone();
        let mut edit_id: Option<String> = None;
        let mut delete_id: Option<String> = None;
        let mut credential_drop: Option<(String, String)> = None;
        let mut reveal_toggle: Option<String> = None;
        ui.column().w_fill().gap(8).children(|ui| {
            if items.is_empty() {
                ui_kit::empty_state(
                    ui,
                    "还没有凭证",
                    "点击「新建凭证」录入，或用「导入」粘贴已有凭证备份。",
                );
            } else {
                ui.text("拖拽凭证卡片到另一条凭证上可调整顺序，松手后立即保存。")
                    .text_sm()
                    .muted();
            }
            for item in &items {
                let selected = view.selected_id.as_deref() == Some(item.id.as_str());
                let (_, card) = ui.key(&item.id, |ui| {
                    ui_kit::item_card(ui, selected).children_with_response(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(&item.service).font_semibold();
                            if selected {
                                ui_kit::selected_badge(ui);
                            }
                            if item.locked {
                                ui.badge("外部加密").warning();
                            }
                            ui.spacer();
                            if ui.button("编辑").small().clicked() {
                                edit_id = Some(item.id.clone());
                            }
                            if ui_kit::confirm(ui, &item.id, "删除", "这条凭证及关联的密码将无法恢复。") {
                                delete_id = Some(item.id.clone());
                            }
                        });
                        if !item.url.is_empty() {
                            ui.text(&item.url).text_sm().muted();
                        }
                        if !item.account.is_empty() {
                            ui.text(format!("账号：{}", item.account)).text_sm();
                        }
                        if item.locked {
                            ui.text(format!("密码：外部编码（{}），本机未解密", item.locked_encoding))
                                .text_sm()
                                .muted();
                        } else if item.password.is_empty() {
                            ui.text("密码：未设置").text_sm().muted();
                        } else {
                            let revealed = view.revealed_id.as_deref() == Some(item.id.as_str());
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(if revealed {
                                    format!("密码：{}", item.password)
                                } else {
                                    "密码：••••••（已隐藏）".to_string()
                                })
                                .text_sm()
                                .muted();
                                ui.spacer();
                                if ui
                                    .button(if revealed { "隐藏密码" } else { "显示密码" })
                                    .small()
                                    .ghost()
                                    .clicked()
                                {
                                    reveal_toggle = Some(item.id.clone());
                                }
                            });
                        }
                        for line in &item.extra {
                            ui.text(format!("备注：{line}")).text_sm().muted();
                        }
                    })
                });
                let dragging = ui.drag_source(&card, || CredentialDrag(item.id.clone()));
                let (hovered, dropped) = {
                    let mut target = ui.drop_target::<CredentialDrag>(&card);
                    (target.hovered(), target.drop())
                };
                if dragging || hovered {
                    ui.set_cursor(cpui::CursorIcon::Grabbing);
                }
                if let Some(CredentialDrag(source_id)) = dropped {
                    credential_drop = Some((source_id, item.id.clone()));
                }
            }
        });

        if let Some(id) = reveal_toggle {
            view.revealed_id = if view.revealed_id.as_deref() == Some(id.as_str()) {
                None
            } else {
                Some(id)
            };
        }
        if let Some((source_id, target_id)) = credential_drop {
            if reorder_credentials_and_persist(state, view, db, &source_id, &target_id) {
                view.status = Some((true, "已调整凭证顺序".to_string()));
            }
        }
        if let Some(id) = edit_id {
            view.load_draft(state, &id);
        }
        if let Some(id) = delete_id {
            let before = state.clone();
            if state.delete_credential(&id) {
                if persist_credentials(state, view, db, before) {
                    if view.revealed_id.as_deref() == Some(id.as_str()) {
                        view.revealed_id = None;
                    }
                    if view.draft.id.as_deref() == Some(id.as_str()) {
                        view.editing = false;
                        view.selected_id = None;
                    }
                    view.status = Some((true, "已删除凭证".to_string()));
                }
            }
        }

        if view.editing {
            let editor_key = ("library", "credential-editor");
            if !ui.is_dialog_open(editor_key) {
                ui.open_dialog(editor_key);
            }
            let mut save = false;
            let mut cancel = false;
            ui.dialog(editor_key)
                .title(if view.draft.id.is_some() {
                    "编辑凭证"
                } else {
                    "新建凭证"
                })
                .children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        if let Some((false, message)) = view.status.clone() {
                            ui.alert(message).danger();
                        }
                        ui.text("服务名称").text_sm().muted();
                        ui.text_input(&mut view.draft.service).placeholder("例如：公司 VPN");
                        ui.text("地址").text_sm().muted();
                        ui.text_input(&mut view.draft.url).placeholder("https://example.com");
                        ui.text("账号").text_sm().muted();
                        ui.text_input(&mut view.draft.account).placeholder("登录账号");
                        ui.text("密码").text_sm().muted();
                        if view.draft.locked {
                            ui.alert("该凭证使用外部编码（electron-safe-storage），本机无法解密；删除后重建可改为本地可编辑凭证。")
                                .warning();
                        } else {
                            ui.text_input(&mut view.draft.password)
                                .password()
                                .revealable()
                                .placeholder("输入或粘贴密码");
                        }
                        ui.text("备注（每行一条）").text_sm().muted();
                        ui.textarea(&mut view.draft.extra)
                            .multiline(3)
                            .placeholder("例如：两步验证绑定手机");
                        ui.row().gap(8).children(|ui| {
                            if ui.button("保存凭证").primary().clicked() {
                                save = true;
                            }
                            if ui.button("取消").outline().clicked() {
                                cancel = true;
                            }
                        });
                    });
                });
            if save {
                let draft = view.draft.clone();
                let before = state.clone();
                match state.save_credential(&draft) {
                    Ok(saved_id) => {
                        if persist_credentials(state, view, db, before) {
                            view.load_draft(state, &saved_id);
                            view.editing = false;
                            ui.close_dialog(editor_key);
                            view.status = Some((true, "已保存凭证".to_string()));
                        }
                    }
                    Err(error) => view.status = Some((false, error)),
                }
            }
            if cancel || ui.dialog_dismissed(editor_key) {
                if cancel {
                    ui.close_dialog(editor_key);
                }
                view.draft.password.clear();
                view.editing = false;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 隔离测试密钥：只在内存中使用，不读写系统钥匙串。
    pub(crate) struct FixedKeyProvider(pub [u8; 32]);

    impl KeyProvider for FixedKeyProvider {
        fn master_key(&self) -> Result<[u8; 32], String> {
            Ok(self.0)
        }
    }

    /// 模拟钥匙串不可用。
    struct FailingKeyProvider;

    impl KeyProvider for FailingKeyProvider {
        fn master_key(&self) -> Result<[u8; 32], String> {
            Err("模拟钥匙串不可用".to_string())
        }
    }

    fn test_provider() -> Arc<dyn KeyProvider> {
        Arc::new(FixedKeyProvider([7u8; 32]))
    }

    fn state() -> CredentialsState {
        CredentialsState::load_with_key_provider(None, test_provider()).unwrap()
    }

    fn memory_db() -> Connection {
        let db = Connection::open_in_memory().expect("open memory db");
        db.execute(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
            [],
        )
        .expect("create table");
        db
    }

    fn persisted_payload(db: &Connection) -> String {
        storage::read_document(db, storage::KEY_CREDENTIALS)
            .unwrap()
            .expect("credentials row exists")
    }

    #[test]
    fn persist_credentials_query_only_restores_deleted_record_and_provider() {
        let db = memory_db();
        let mut state = state();
        let provider = state.key_provider.clone();
        state.import_text("示例服务||demo||test-only").unwrap();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);
        assert!(!payload.contains("test-only"), "凭证不应明文写入");
        db.execute_batch("PRAGMA query_only = ON").unwrap();
        let id = state.credentials[0].id.clone();
        let mut view = CredentialsUi::default();
        view.load_draft(&state, &id);
        view.draft.password = "draft-only".into();
        let before = state.clone();
        assert!(state.delete_credential(&id));
        assert!(!persist_credentials(&mut state, &mut view, &db, before));
        assert!(persisted_payload(&db) == payload);
        let restored = state.find(&id).expect("删除失败应恢复原凭证");
        assert!(restored.password == "test-only", "原凭证内容不一致");
        assert!(Arc::ptr_eq(&provider, &state.key_provider));
        assert!(view.editing && view.draft.password == "draft-only", "应保留凭证草稿");
    }

    #[test]
    fn persist_credentials_reverts_import_when_key_is_unavailable() {
        let db = memory_db();
        let mut state = CredentialsState::load_with_key_provider(None, Arc::new(FailingKeyProvider))
            .unwrap();
        let mut view = CredentialsUi::default();
        view.import_text = "示例服务||demo||test-only".into();
        let before = state.clone();
        state.import_text(&view.import_text).unwrap();
        assert!(!persist_credentials(&mut state, &mut view, &db, before));
        assert!(matches!(view.status, Some((false, ref e)) if e.contains("模拟钥匙串不可用")));
        assert!(state.credentials.is_empty());
        assert!(storage::read_document(&db, storage::KEY_CREDENTIALS).unwrap().is_none());
    }

    #[test]
    fn plain_document_loads_and_saves_encrypted_web_shape() {
        let doc = json!({
            "version": 1,
            "updatedAt": "2026-01-01T00:00:00.000Z",
            "secretEncoding": "plain",
            "credentials": [{
                "id": "c1", "service": "GitHub", "url": "https://github.com", "account": "demo",
                "passwordSecret": "secret", "passwordEncoding": "plain", "extra": ["note"],
                "order": 0, "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z"
            }]
        });
        let state = CredentialsState::load_with_key_provider(Some(&doc.to_string()), test_provider()).unwrap();
        assert_eq!(state.credentials[0].password, "secret");
        assert!(!state.credentials[0].locked);

        let db = memory_db();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);
        let value: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["secretEncoding"], SECRET_ENCODING);
        let stored = &value["credentials"][0];
        assert_eq!(stored["passwordEncoding"], SECRET_ENCODING);
        let ciphertext = stored["passwordSecret"].as_str().unwrap();
        assert_ne!(ciphertext, "secret");
        assert!(!payload.contains("\"secret\""));
        assert!(stored.get("password").is_none());
        // 密文是 Base64(nonce[12] || ciphertext+tag)，长度至少 12+16 字节。
        let blob = BASE64.decode(ciphertext).unwrap();
        assert!(blob.len() >= NONCE_LEN + 16);

        // 重新加载能够解密回原文。
        let reloaded = CredentialsState::load_with_key_provider(Some(&payload), test_provider()).unwrap();
        assert_eq!(reloaded.credentials[0].password, "secret");
        assert_eq!(reloaded.credentials[0].service, "GitHub");
        assert_eq!(reloaded.credentials[0].extra, vec!["note"]);
    }

    #[test]
    fn encryption_uses_fresh_nonce_and_binds_record_id() {
        let provider = FixedKeyProvider([9u8; 32]);
        let first = encrypt_secret(&provider, "id-1", "pw").unwrap();
        let second = encrypt_secret(&provider, "id-1", "pw").unwrap();
        assert_ne!(first, second);
        assert_eq!(decrypt_secret(&provider, "id-1", &first).unwrap(), "pw");
        // 换 id 作为 AAD 无法解密。
        assert!(decrypt_secret(&provider, "id-2", &first).is_err());
        // 换主密钥无法解密。
        let other = FixedKeyProvider([1u8; 32]);
        assert!(decrypt_secret(&other, "id-1", &first).is_err());
        // 篡改密文无法解密。
        let mut raw = BASE64.decode(&first).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        assert!(decrypt_secret(&provider, "id-1", &BASE64.encode(raw)).is_err());
    }

    #[test]
    fn save_fails_without_keychain_and_never_writes_plaintext() {
        let mut state = CredentialsState::load_with_key_provider(None, Arc::new(FailingKeyProvider)).unwrap();
        state
            .save_credential(&CredentialDraft {
                service: "关键服务".into(),
                password: "NeverPlain!".into(),
                ..Default::default()
            })
            .unwrap();
        let db = memory_db();
        let error = state.save(&db).unwrap_err();
        assert!(error.contains("模拟钥匙串不可用"));
        assert_eq!(
            storage::read_document(&db, storage::KEY_CREDENTIALS).unwrap(),
            None
        );
    }

    #[test]
    fn encrypted_document_fails_to_load_without_keychain() {
        let mut state = state();
        state
            .save_credential(&CredentialDraft {
                service: "S".into(),
                password: "pw".into(),
                ..Default::default()
            })
            .unwrap();
        let db = memory_db();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);
        let error = CredentialsState::load_with_key_provider(
            Some(&payload),
            Arc::new(FailingKeyProvider),
        )
        .err()
        .expect("加载应失败");
        assert!(error.contains("模拟钥匙串不可用"));
        // 换一把主密钥同样失败，不会把密文当明文。
        let wrong_key = Arc::new(FixedKeyProvider([1u8; 32]));
        assert!(CredentialsState::load_with_key_provider(Some(&payload), wrong_key).is_err());
    }

    #[test]
    fn external_encoding_is_preserved_not_clobbered() {
        let doc = json!({
            "version": 1,
            "updatedAt": "2026-01-01T00:00:00.000Z",
            "secretEncoding": "plain",
            "credentials": [{
                "id": "c1", "service": "VPN", "url": "", "account": "me",
                "passwordSecret": "AQB0Y2lwaGVy", "passwordEncoding": "electron-safe-storage", "extra": [],
                "order": 0, "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z"
            }]
        });
        let mut state = CredentialsState::load_with_key_provider(Some(&doc.to_string()), test_provider()).unwrap();
        assert!(state.credentials[0].locked);
        assert!(state.credentials[0].password.is_empty());
        let review = state.review("c1").unwrap();
        assert!(review.contains("外部编码"));
        assert!(!review.contains("AQB0Y2lwaGVy"));
        let err = state
            .save_credential(&CredentialDraft {
                id: Some("c1".into()),
                service: "VPN".into(),
                ..Default::default()
            })
            .unwrap_err();
        assert!(err.contains("外部编码"));
        // 序列化时原密文和编码保持不动。
        let stored = state.credentials[0].to_stored(test_provider().as_ref()).unwrap();
        assert_eq!(stored.password_secret, "AQB0Y2lwaGVy");
        assert_eq!(stored.password_encoding, "electron-safe-storage");
        // 落库后依然是原密文。
        let db = memory_db();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);
        assert!(payload.contains("AQB0Y2lwaGVy"));
        assert!(payload.contains("electron-safe-storage"));
        let reloaded = CredentialsState::load_with_key_provider(Some(&payload), test_provider()).unwrap();
        assert!(reloaded.credentials[0].locked);
    }

    #[test]
    fn text_import_supports_labeled_and_pipe_formats() {
        let mut state = state();
        let text = "示例服务 https://example.com\n账号: demo\n密码: pass123\n备注一行\n\n跳板机||admin||pw2||备注A||备注B\n";
        let message = state.import_text(text).unwrap();
        assert!(message.contains("2 条"));
        assert_eq!(state.credentials.len(), 2);
        let first = state
            .credentials
            .iter()
            .find(|item| item.service.starts_with("示例服务"))
            .unwrap();
        assert_eq!(first.url, "https://example.com");
        assert_eq!(first.service, "示例服务");
        assert_eq!(first.account, "demo");
        assert_eq!(first.password, "pass123");
        assert_eq!(first.extra, vec!["备注一行"]);
        let second = state
            .credentials
            .iter()
            .find(|item| item.service == "跳板机")
            .unwrap();
        assert_eq!(second.account, "admin");
        assert_eq!(second.password, "pw2");
        assert_eq!(second.extra, vec!["备注A", "备注B"]);

        // 导入后落库必须全部加密，并能在重新加载后还原。
        let db = memory_db();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);
        assert!(!payload.contains("pass123"));
        assert!(!payload.contains("pw2"));
        let reloaded = CredentialsState::load_with_key_provider(Some(&payload), test_provider()).unwrap();
        assert_eq!(reloaded.credentials.len(), 2);
        assert!(reloaded.credentials.iter().any(|item| item.password == "pass123"));
        assert!(reloaded.credentials.iter().any(|item| item.password == "pw2"));
    }

    #[test]
    fn legacy_backup_import_maps_credentials_and_encrypts_on_save() {
        let legacy = json!({
            "app": "狗狗百宝箱",
            "data": {
                "tabs": [],
                "commands": [],
                "credentials": [
                    {"service": "旧服务", "url": "http://old.example", "account": "u", "password": "p", "extra": ["e"], "order": 2}
                ]
            }
        });
        let mut state = state();
        let message = state.import_text(&legacy.to_string()).unwrap();
        assert!(message.contains("1 条"));
        assert_eq!(state.credentials[0].service, "旧服务");
        assert_eq!(state.credentials[0].password, "p");
        assert_eq!(state.credentials[0].extra, vec!["e"]);
        let db = memory_db();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);
        assert!(!payload.contains("\"p\""));
        let reloaded = CredentialsState::load_with_key_provider(Some(&payload), test_provider()).unwrap();
        assert_eq!(reloaded.credentials[0].password, "p");
    }

    #[test]
    fn web_backup_section_plain_passwords_import() {
        let section = json!({
            "credentials": [{
                "id": "c9", "service": "内部系统", "url": "", "account": "alice", "password": "pw",
                "extra": ["2FA"], "order": 0, "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": "2026-01-01T00:00:00.000Z"
            }]
        });
        let mut state = state();
        state.import_text(&section.to_string()).unwrap();
        let item = state.find("c9").unwrap();
        assert_eq!(item.password, "pw");
        assert!(!item.locked);
    }

    #[test]
    fn import_credentials_encrypts_web_plain_document_without_plaintext_fallback() {
        let raw = json!({
            "credentials": [{
                "id": "c9",
                "service": "内部系统",
                "url": "https://example.com",
                "account": "alice",
                "passwordSecret": "WebPlain!pw",
                "passwordEncoding": "plain",
                "extra": ["2FA"],
                "order": 1,
                "createdAt": "2026-01-01T00:00:00Z",
                "updatedAt": "2026-01-01T00:00:00Z"
            }]
        })
        .to_string();
        let db = memory_db();
        let count = import_credentials_with_provider(&db, &raw, test_provider()).unwrap();
        assert_eq!(count, 1);
        let payload = persisted_payload(&db);
        assert!(!payload.contains("WebPlain!pw"));
        let value: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(value["secretEncoding"], SECRET_ENCODING);
        assert_eq!(value["credentials"][0]["passwordEncoding"], SECRET_ENCODING);
        let reloaded =
            CredentialsState::load_with_key_provider(Some(&payload), test_provider()).unwrap();
        let item = reloaded.find("c9").unwrap();
        assert_eq!(item.password, "WebPlain!pw");
        assert_eq!(item.service, "内部系统");
        assert_eq!(item.extra, vec!["2FA"]);
    }

    #[test]
    fn import_credentials_rejects_bad_shape_and_keychain_failure_without_writing() {
        let db = memory_db();
        let plain_section = json!({
            "credentials": [{
                "id": "c1", "service": "S", "account": "a",
                "passwordSecret": "pw", "passwordEncoding": "plain"
            }]
        })
        .to_string();

        // 形状校验失败（缺 credentials 数组/非法 JSON）在访问钥匙串前就报错，不写库也不回显内容。
        for bad in ["{}", "not json", "{\"credentials\":\"oops\"}"] {
            let error = import_credentials_with_provider(&db, bad, test_provider()).unwrap_err();
            assert!(!error.contains("oops"));
            assert_eq!(
                storage::read_document(&db, storage::KEY_CREDENTIALS).unwrap(),
                None
            );
        }

        // 钥匙串不可用时拒绝落库，不降级明文。
        let error = import_credentials_with_provider(
            &db,
            &plain_section,
            Arc::new(FailingKeyProvider),
        )
        .unwrap_err();
        assert!(error.contains("模拟钥匙串不可用"));
        assert_eq!(
            storage::read_document(&db, storage::KEY_CREDENTIALS).unwrap(),
            None
        );
    }

    #[test]
    fn own_encrypted_document_imports_with_isolated_key_and_rejects_other_key() {
        let mut state = state();
        state
            .save_credential(&CredentialDraft {
                id: None,
                service: "同机服务".into(),
                url: String::new(),
                account: "me".into(),
                password: "restore-me".into(),
                extra: String::new(),
                locked: false,
            })
            .unwrap();
        let db = memory_db();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);

        // 同机同密钥导入：解密出原文后再次保存仍为密文。
        let mut target = CredentialsState::load_with_key_provider(
            Some(&json!({"credentials": []}).to_string()),
            test_provider(),
        )
        .unwrap();
        target.import_text(&payload).unwrap();
        assert_eq!(target.credentials[0].password, "restore-me");
        assert!(!target.credentials[0].locked);
        let db2 = memory_db();
        target.save(&db2).unwrap();
        assert!(!persisted_payload(&db2).contains("restore-me"));

        // 异机密钥不同：导入给出明确错误，不把密文当明文，也不静默锁定。
        let mut other = CredentialsState::load_with_key_provider(
            Some(&json!({"credentials": []}).to_string()),
            Arc::new(FixedKeyProvider([1u8; 32])),
        )
        .unwrap();
        let error = other.import_text(&payload).unwrap_err();
        assert!(error.contains("无法用本机钥匙串解密"), "{error}");
        assert!(other.credentials.is_empty());
    }

    #[test]
    fn review_and_search_never_expose_password() {
        let mut state = state();
        let id = state
            .save_credential(&CredentialDraft {
                service: "邮箱".into(),
                url: "https://mail.example".into(),
                account: "me@example.com".into(),
                password: "SuperSecret!".into(),
                extra: "备用码".into(),
                ..Default::default()
            })
            .unwrap();
        let review = state.review(&id).unwrap();
        assert!(review.contains("邮箱"));
        assert!(review.contains("已隐藏"));
        assert!(!review.contains("SuperSecret!"));
        let search = state.search("邮箱");
        assert_eq!(search.len(), 1);
        assert_eq!(search[0].0, "credentials");
        assert!(state.search("supersecret!").is_empty());
    }

    #[test]
    fn delete_and_update_work() {
        let mut state = state();
        let id = state
            .save_credential(&CredentialDraft {
                service: "A".into(),
                ..Default::default()
            })
            .unwrap();
        state
            .save_credential(&CredentialDraft {
                id: Some(id.clone()),
                service: "B".into(),
                password: "new".into(),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(state.find(&id).unwrap().service, "B");
        assert_eq!(state.find(&id).unwrap().password, "new");
        assert!(state.delete_credential(&id));
        assert!(state.credentials.is_empty());
    }

    #[test]
    fn reorder_credentials_moves_and_persists_with_isolated_key() {
        let mut state = state();
        let mut ids = Vec::new();
        for (service, password) in [("A", "pw-a"), ("B", "pw-b"), ("C", "pw-c")] {
            ids.push(
                state
                    .save_credential(&CredentialDraft {
                        service: service.into(),
                        password: password.into(),
                        ..Default::default()
                    })
                    .unwrap(),
            );
        }
        // 向后拖：A 移到 C 位置后顺序为 B、C、A。
        assert!(state.reorder_credentials(&ids[0], &ids[2]));
        let services: Vec<String> = state
            .credentials
            .iter()
            .map(|item| item.service.clone())
            .collect();
        assert_eq!(services, vec!["B", "C", "A"]);
        let orders: Vec<i64> = state.credentials.iter().map(|item| item.order).collect();
        assert_eq!(orders, vec![0, 1, 2]);
        // 向前拖：A 移到 B 原位置后顺序复原为 A、B、C。
        assert!(state.reorder_credentials(&ids[0], &ids[1]));
        let services: Vec<String> = state
            .credentials
            .iter()
            .map(|item| item.service.clone())
            .collect();
        assert_eq!(services, vec!["A", "B", "C"]);
        assert!(!state.reorder_credentials(&ids[0], &ids[0]));
        assert!(!state.reorder_credentials("missing", &ids[0]));

        let db = memory_db();
        state.save(&db).unwrap();
        let payload = persisted_payload(&db);
        assert!(!payload.contains("pw-a"));
        let reloaded =
            CredentialsState::load_with_key_provider(Some(&payload), test_provider()).unwrap();
        assert_eq!(
            reloaded
                .credentials
                .iter()
                .map(|item| item.service.clone())
                .collect::<Vec<_>>(),
            vec!["A", "B", "C"]
        );
        assert_eq!(
            reloaded
                .credentials
                .iter()
                .map(|item| (item.password.clone(), item.order))
                .collect::<Vec<_>>(),
            vec![
                ("pw-a".to_string(), 0),
                ("pw-b".to_string(), 1),
                ("pw-c".to_string(), 2)
            ]
        );
    }

    #[test]
    fn reorder_credentials_keeps_selection_and_rolls_back_on_save_failure() {
        let raw = json!({
            "version": 1,
            "updatedAt": "2026-01-01T00:00:00Z",
            "secretEncoding": "plain",
            "credentials": [
                {
                    "id": "c1", "service": "A", "passwordSecret": "pw1",
                    "passwordEncoding": "plain", "order": 0,
                    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
                },
                {
                    "id": "c2", "service": "B", "passwordSecret": "pw2",
                    "passwordEncoding": "plain", "order": 1,
                    "createdAt": "2026-01-01T00:00:00Z", "updatedAt": "2026-01-01T00:00:00Z"
                }
            ]
        })
        .to_string();
        let mut state =
            CredentialsState::load_with_key_provider(Some(&raw), test_provider()).unwrap();

        // 正常落盘路径：排序成功且保留选中项。
        let db = memory_db();
        let mut view = CredentialsUi::default();
        view.selected_id = Some("c1".to_string());
        assert!(reorder_credentials_and_persist(
            &mut state, &mut view, &db, "c1", "c2"
        ));
        assert_eq!(view.selected_id.as_deref(), Some("c1"));
        let payload = persisted_payload(&db);
        let reloaded =
            CredentialsState::load_with_key_provider(Some(&payload), test_provider()).unwrap();
        assert_eq!(
            reloaded
                .credentials
                .iter()
                .map(|item| item.service.clone())
                .collect::<Vec<_>>(),
            vec!["B", "A"]
        );

        // 落库失败（缺少 app_documents 表）：返回 false、给出错误提示并回滚内存顺序，不留下假成功。
        let bad_db = Connection::open_in_memory().unwrap();
        let mut view = CredentialsUi::default();
        view.selected_id = Some("c1".to_string());
        assert!(!reorder_credentials_and_persist(
            &mut state, &mut view, &bad_db, "c1", "c2"
        ));
        assert_eq!(view.selected_id.as_deref(), Some("c1"));
        assert_eq!(
            state
                .credentials
                .iter()
                .map(|item| item.service.clone())
                .collect::<Vec<_>>(),
            vec!["B", "A"]
        );
        match &view.status {
            Some((false, message)) => assert!(message.contains("写入文档键 credentials 失败")),
            other => panic!("保存失败应显示错误状态，实际：{other:?}"),
        }
    }
}
