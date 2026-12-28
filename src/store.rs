use rusqlite::{Connection, OptionalExtension};
use serde::{Serialize, de::DeserializeOwned};
use std::{fs, path::PathBuf};

pub fn open() -> Result<(Connection, PathBuf), String> {
    let home = std::env::var_os("DOGGY_DATA_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::data_local_dir().map(|dir| dir.join("doggy-toolbox-rust")))
        .ok_or("找不到用户数据目录")?;
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.recursive(true)
        .create(&home)
        .map_err(|e| e.to_string())?;
    let file = home.join("doggy.db");
    let db = Connection::open(&file).map_err(|e| e.to_string())?;
    init(&db)?;
    Ok((db, file))
}

pub fn init(db: &Connection) -> Result<(), String> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS app_documents(module_key TEXT PRIMARY KEY,payload TEXT NOT NULL)").map_err(|e|e.to_string())
}

/// 仅缺失记录时返回默认值，解析失败必须中止，避免后续覆盖坏档。
pub fn get<T: Default + DeserializeOwned>(db: &Connection, key: &str) -> Result<T, String> {
    let raw: Option<String> = db
        .query_row(
            "SELECT payload FROM app_documents WHERE module_key=?1",
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    match raw {
        Some(v) => serde_json::from_str(&v).map_err(|e| format!("读取 {key} 失败：{e}")),
        None => Ok(T::default()),
    }
}

pub fn put(db: &Connection, key: &str, data: &impl Serialize) -> Result<(), String> {
    let json = serde_json::to_string(data).map_err(|e| e.to_string())?;
    db.execute("INSERT INTO app_documents(module_key,payload) VALUES(?1,?2) ON CONFLICT(module_key) DO UPDATE SET payload=excluded.payload",[key,&json]).map(|_|()).map_err(|e|e.to_string())
}
