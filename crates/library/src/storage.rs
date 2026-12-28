//! SQLite 文档读写。
//!
//! 父级初始化表结构：`app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)`。
//! 本模块只读写四个模块键：commands / credentials / prompts / httpCollections。
//! 文档 JSON 字段与 Web 版 `SqliteDocumentRepository` 的模块文档保持一致（见各模块说明）。

use rusqlite::{Connection, params};
use serde::Serialize;

pub const KEY_COMMANDS: &str = "commands";
pub const KEY_CREDENTIALS: &str = "credentials";
pub const KEY_PROMPTS: &str = "prompts";
pub const KEY_HTTP_COLLECTIONS: &str = "httpCollections";

/// 读取模块文档；行不存在返回 `Ok(None)`。
/// 表结构不匹配时把期望的列名写进错误信息，便于定位 schema 差异。
pub(crate) fn read_document(db: &Connection, key: &str) -> Result<Option<String>, String> {
    let mut statement = db
        .prepare("SELECT payload FROM app_documents WHERE module_key = ?1")
        .map_err(|error| {
            format!(
                "读取 app_documents 失败（期望表结构 app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)）：{error}"
            )
        })?;
    let mut rows = statement
        .query(params![key])
        .map_err(|error| format!("查询文档键 {key} 失败：{error}"))?;
    match rows
        .next()
        .map_err(|error| format!("读取文档键 {key} 失败：{error}"))?
    {
        Some(row) => {
            let payload: String = row
                .get(0)
                .map_err(|error| format!("读取文档键 {key} 的 payload 失败：{error}"))?;
            Ok(Some(payload))
        }
        None => Ok(None),
    }
}

/// 以 JSON 文本整体写入（UPSERT）模块文档。
pub(crate) fn write_document<T: Serialize>(
    db: &Connection,
    key: &str,
    document: &T,
) -> Result<(), String> {
    let payload =
        serde_json::to_string(document).map_err(|error| format!("序列化文档 {key} 失败：{error}"))?;
    db.execute(
        "INSERT INTO app_documents (module_key, payload) VALUES (?1, ?2) \
         ON CONFLICT(module_key) DO UPDATE SET payload = excluded.payload",
        params![key, payload],
    )
    .map_err(|error| {
        format!(
            "写入文档键 {key} 失败（期望表结构 app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)）：{error}"
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let db = Connection::open_in_memory().expect("open memory db");
        db.execute(
            "CREATE TABLE app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)",
            [],
        )
        .expect("create table");
        db
    }

    #[test]
    fn read_missing_document_returns_none_and_write_upserts() {
        let db = memory_db();
        assert_eq!(read_document(&db, KEY_COMMANDS).unwrap(), None);
        write_document(&db, KEY_COMMANDS, &serde_json::json!({"version": 1})).unwrap();
        assert_eq!(
            read_document(&db, KEY_COMMANDS).unwrap().as_deref(),
            Some("{\"version\":1}")
        );
        write_document(&db, KEY_COMMANDS, &serde_json::json!({"version": 2})).unwrap();
        assert_eq!(
            read_document(&db, KEY_COMMANDS).unwrap().as_deref(),
            Some("{\"version\":2}")
        );
    }

    #[test]
    fn missing_table_reports_expected_schema() {
        let db = Connection::open_in_memory().expect("open memory db");
        let error = read_document(&db, KEY_COMMANDS).unwrap_err();
        assert!(error.contains("app_documents(module_key TEXT PRIMARY KEY, payload TEXT NOT NULL)"));
    }
}
