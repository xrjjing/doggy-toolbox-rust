//! 旧版 SQLite → Rust 文档。预览不读取密码；确认时在同一只读快照中核对数量并转换。
use super::*;
use rusqlite::OpenFlags;
use std::path::PathBuf;

#[derive(Clone, PartialEq)]
pub(super) struct Preview {
    path: PathBuf,
    counts: [usize; 10],
}

fn source(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("无法只读打开旧库：{e}"))
}

fn counts(db: &Connection) -> Result<[usize; 10], String> {
    db.query_row("SELECT (SELECT count(*) FROM command_tabs), (SELECT count(*) FROM computer_commands),
        (SELECT count(*) FROM credentials), (SELECT count(*) FROM prompt_categories),
        (SELECT count(*) FROM prompt_templates), (SELECT count(*) FROM http_collections WHERE type='folder'),
        (SELECT count(*) FROM http_collections WHERE type='request'), (SELECT count(*) FROM http_environments),
        (SELECT count(*) FROM chat_sessions), (SELECT count(*) FROM chat_messages)", [], |r| {
        Ok([r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?])
    }).map_err(|e| format!("旧库表结构不匹配：{e}"))
}

impl Preview {
    pub(super) fn open(path: &Path) -> Result<Self, String> {
        let path = if path.is_dir() { path.join("doggy_toolbox.db") } else { path.to_owned() };
        let counts = counts(&source(&path)?)?;
        if counts.iter().all(|n| *n == 0) { return Err("旧库没有可导入的数据".into()); }
        Ok(Self { path, counts })
    }

    pub(super) fn summary(&self) -> String {
        let [tabs,cmd,cred,cat,tpl,folders,req,env,chats,msg] = self.counts;
        format!("分组 {tabs}，命令 {cmd}，凭证 {cred}，分类 {cat}，模板 {tpl}，集合 {folders}，请求 {req}，环境 {env}，会话 {chats}，消息 {msg}")
    }

    pub(super) fn import(&self, db: &Connection, file: &Path) -> Result<Desktop,String> {
        let old = source(&self.path)?;
        let snapshot = old.unchecked_transaction().map_err(|e| e.to_string())?;
        if counts(&snapshot)? != self.counts { return Err("旧库数量已变化，请重新预览".into()); }
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        copy(&snapshot, &tx, self.counts)?;
        let next = Desktop::load(&tx, file.to_owned())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(next)
    }
}

// 列名由固定查询映射；SQLite JSON 字段在构造文档前解码，避免数组被二次转义。
fn rows(db: &Connection, sql: &str) -> Result<Vec<Value>, String> {
    let mut stmt = db.prepare(sql).map_err(|e| e.to_string())?;
    let mut cursor = stmt.query([]).map_err(|e| e.to_string())?;
    let mut values = Vec::new();
    while let Some(row) = cursor.next().map_err(|e| e.to_string())? {
        let raw: String = row.get(0).map_err(|e| e.to_string())?;
        values.push(serde_json::from_str(&raw).map_err(|_| "旧库包含无效 JSON")?);
    }
    Ok(values)
}

/// 调用方必须持有目标事务；先核对全部冲突，再开始写入，避免覆盖已在使用的资料。
fn copy(old: &Connection, db: &Connection, counts: [usize;10]) -> Result<(),String> {
    let [tabs,cmd,cred,cat,tpl,folders,req,env,chats,msg] = counts;
    for (key,n) in [("commands",tabs+cmd),("credentials",cred),("prompts",cat+tpl),
        ("httpCollections",folders+req+env),("aiChatSessions",chats+msg)] {
        if n>0 && db.query_row("SELECT EXISTS(SELECT 1 FROM app_documents WHERE module_key=?1)",[key],|r| r.get::<_,bool>(0)).map_err(|e| e.to_string())? {
            return Err(format!("{key} 已有数据，未导入任何内容。请使用空资料库。"));
        }
    }
    if tabs+cmd>0 {
        let tabs=rows(old,"SELECT json_object('id',CASE id WHEN '0' THEN 'default' ELSE id END,'name',name,'order',order_index,'createdAt',created_at,'updatedAt',updated_at) FROM command_tabs ORDER BY order_index")?;
        let commands=rows(old,"SELECT json_object('id',id,'title',title,'description',description,'lines',json(commands),'tabId',CASE tab_id WHEN '0' THEN 'default' ELSE tab_id END,'order',order_index,'tags',json(coalesce(tags,'[]')),'createdAt',created_at,'updatedAt',updated_at) FROM computer_commands ORDER BY order_index")?;
        store::put(db,"commands",&json!({"version":1,"tabs":tabs,"commands":commands}))?;
    }
    if cat+tpl>0 {
        let categories=rows(old,"SELECT json_object('id',id,'name',name,'icon',icon,'order',order_index,'createdAt',created_at,'updatedAt',updated_at) FROM prompt_categories ORDER BY order_index")?;
        let templates=rows(old,"SELECT json_object('id',id,'title',title,'content',content,'categoryId',category_id,'description',description,'tags',json(coalesce(tags,'[]')),'variables',json(coalesce(variables,'[]')),'isFavorite',json(iif(is_favorite,'true','false')),'isSystem',json(iif(is_system,'true','false')),'usageCount',usage_count,'order',order_index,'createdAt',created_at,'updatedAt',updated_at) FROM prompt_templates ORDER BY order_index")?;
        store::put(db,"prompts",&json!({"version":1,"categories":categories,"templates":templates}))?;
    }
    if folders+req+env>0 {
        let collections=rows(old,"SELECT json_object('id',id,'name',name,'description',description,'order',order_index,'createdAt',created_at,'updatedAt',updated_at) FROM http_collections WHERE type='folder' ORDER BY order_index")?;
        let requests=rows(old,"SELECT json_set(data,'$.id',id,'$.name',name,'$.collectionId',coalesce(parent_id,'default'),'$.order',order_index,'$.createdAt',created_at,'$.updatedAt',updated_at) FROM http_collections WHERE type='request' ORDER BY order_index")?;
        if requests.iter().any(|r| !r.is_object()) {return Err("旧库 HTTP 请求格式错误".into());}
        let environments=rows(old,"SELECT json_object('id',id,'name',name,'variables',json(coalesce(variables,'[]')),'createdAt',created_at,'updatedAt',updated_at) FROM http_environments ORDER BY is_active DESC")?;
        store::put(db,"httpCollections",&json!({"version":1,"collections":collections,"requests":requests,"environments":environments,"history":[]}))?;
    }
    if chats+msg>0 {
        let history=rows(old,"SELECT json_object('title',coalesce(title,''),'archived',json(iif(archived,'true','false')),'turns',json_array(),'legacyId',id) FROM chat_sessions ORDER BY pinned DESC,updated_at DESC")?;
        let messages=rows(old,"SELECT json_object('session',session_id,'role',role,'content',coalesce(content,'')) FROM chat_messages ORDER BY session_id,sequence,created_at")?;
        store::put(db,"aiChatSessions",&conversation(history,messages)?)?;
    }
    // 密码不得走通用 store::put。只交给资料库现有加密路径，由它负责钥匙串失败处理。
    if cred>0 {
        let credentials=rows(old,"SELECT json_object('id',id,'service',service,'url',url,'account',account,'passwordSecret',password,'passwordEncoding','plain','extra',json(coalesce(extra,'[]')),'order',order_index,'createdAt',created_at,'updatedAt',updated_at) FROM credentials ORDER BY order_index")?;
        let written=doggy_library::import_credentials(db,&json!({"version":1,"credentials":credentials}).to_string())?;
        if written!=cred {return Err("凭证数量不一致，已中止导入".into());}
    }
    Ok(())
}

fn conversation(mut history: Vec<Value>, messages: Vec<Value>) -> Result<Vec<Value>, String> {
    let mut pending = None;
    for message in messages {
        let index = history.iter().position(|s| s["legacyId"] == message["session"])
            .ok_or("旧消息缺少对应会话")?;
        let turns = history[index]["turns"].as_array_mut().ok_or("会话结构错误")?;
        let role = message["role"].as_str().ok_or("消息角色为空")?;
        if role == "assistant" && pending == Some(index) {
            let turn = turns.last_mut().ok_or("缺少对话轮次")?;
            turn["answer"] = message["content"].clone();
            // 配对后界面用 provider 标注回复者，不能沿用提问者的角色。
            turn["provider"] = json!("旧版 assistant");
            pending = None;
        } else {
            let user = role == "user";
            let mut turn = json!({"question":"","answer":"","provider":format!("旧版 {role}"),"usage":"","session":"","error":""});
            turn[if user { "question" } else { "answer" }] = message["content"].clone();
            turns.push(turn);
            pending = user.then_some(index);
        }
    }
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_reply_uses_assistant_role_and_loads_as_legacy_chat() {
        let history = conversation(
            vec![json!({"legacyId":"a", "title":"旧对话", "archived":true, "turns":[]})],
            vec![
                json!({"session":"a", "role":"user", "content":"问"}),
                json!({"session":"a", "role":"assistant", "content":"答"}),
                json!({"session":"a", "role":"user", "content":"未答"}),
            ],
        )
        .unwrap();
        let turns = history[0]["turns"].as_array().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0]["provider"], "旧版 assistant");
        assert_eq!(turns[0]["question"], "问");
        assert_eq!(turns[0]["answer"], "答");
        assert_eq!(turns[1]["provider"], "旧版 user");
        assert_eq!(turns[1]["answer"], "");
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        store::put(&db, "aiChatSessions", &history).unwrap();
        crate::ai::Assistant::load(&db).unwrap();
    }

    #[test]
    fn orphan_message_aborts_after_first_document() {
        let old = Connection::open_in_memory().unwrap();
        old.execute_batch("CREATE TABLE command_tabs(id,name,order_index,created_at,updated_at);
            INSERT INTO command_tabs VALUES('0','默认',0,'','');
            CREATE TABLE computer_commands(id,title,description,commands,tab_id,order_index,tags,created_at,updated_at);
            CREATE TABLE chat_sessions(id,title,archived,pinned,updated_at);
            CREATE TABLE chat_messages(session_id,role,content,sequence,created_at);
            INSERT INTO chat_messages VALUES('missing','user','测试',1,'');").unwrap();
        let db = Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        {
            let tx = db.unchecked_transaction().unwrap();
            let err = copy(&old, &tx, [1,0,0,0,0,0,0,0,0,1]).unwrap_err();
            assert!(err.contains("缺少对应会话"));
            assert!(store::get::<Value>(&tx,"commands").unwrap().is_object());
        }
        assert!(store::get::<Value>(&db,"commands").unwrap().is_null());
    }

    // 只在本机显式运行。目标仅在内存中，凭证走正式系统钥匙串，断言不打印内容。
    #[test]
    #[ignore = "需显式指定 DOGGY_LEGACY_DB，使用应用钥匙串"]
    fn verify_local_legacy_import() -> Result<(), String> {
        let path = PathBuf::from(std::env::var_os("DOGGY_LEGACY_DB").ok_or("未指定旧库")?);
        verify_import(&path).map_err(|_| "本机旧库校验失败".to_string())
    }

    fn verify_import(path: &Path) -> Result<(), String> {
        let preview = Preview::open(path)?;
        let old = source(&preview.path)?;
        assert!(old.is_readonly(rusqlite::MAIN_DB).unwrap());
        let db = Connection::open_in_memory().map_err(|e| e.to_string())?;
        store::init(&db)?;
        preview.import(&db, Path::new(":memory:"))?;
        Desktop::load(&db, PathBuf::from(":memory:"))?;
        let [tabs, cmd, cred, cat, tpl, folders, req, env, chats, msg] = preview.counts;
        let commands = store::get::<Value>(&db, "commands")?;
        let templates = store::get::<Value>(&db, "prompts")?;
        let http = store::get::<Value>(&db, "httpCollections")?;
        let passwords = store::get::<Value>(&db, "credentials")?;
        for (doc, field, n) in [
            (&commands, "tabs", tabs), (&commands, "commands", cmd),
            (&passwords, "credentials", cred), (&templates, "categories", cat),
            (&templates, "templates", tpl), (&http, "collections", folders),
            (&http, "requests", req), (&http, "environments", env),
        ] {
            assert_eq!(doc[field].as_array().unwrap().len(), n, "{field}");
        }
        let mut differences = 0;
        let mut fields = 0;
        let mut normalized = 0;
        for (sql, items) in [
            ("SELECT json_object('id',iif(id='0','default',id),'name',name,'order',order_index,
                'createdAt',created_at,'updatedAt',updated_at) FROM command_tabs", &commands["tabs"]),
            ("SELECT json_object('id',id,'title',title,'description',description,'lines',json(commands),
                'tabId',iif(tab_id='0','default',tab_id),'order',order_index,'tags',json(ifnull(tags,'[]')),
                'createdAt',created_at,'updatedAt',updated_at) FROM computer_commands", &commands["commands"]),
            ("SELECT json_object('id',id,'name',name,'icon',icon,'order',order_index,
                'createdAt',created_at,'updatedAt',updated_at) FROM prompt_categories", &templates["categories"]),
            ("SELECT json_object('id',id,'categoryId',category_id,'content',content,'title',title,'description',description,
                'tags',json(ifnull(tags,'[]')),'variables',json(ifnull(variables,'[]')),'isFavorite','[false,true]'->is_favorite,
                'isSystem','[false,true]'->is_system,'usageCount',usage_count,'order',order_index,
                'createdAt',created_at,'updatedAt',updated_at) FROM prompt_templates", &templates["templates"]),
            ("SELECT json_object('id',id,'name',name,'description',description,'order',order_index,
                'createdAt',created_at,'updatedAt',updated_at) FROM http_collections WHERE type='folder'", &http["collections"]),
            ("SELECT json_object('id',id,'name',name,'collectionId',ifnull(parent_id,'default'),'order',order_index,
                'createdAt',created_at,'updatedAt',updated_at,'requestData',json(data))
                FROM http_collections WHERE type='request'", &http["requests"]),
            ("SELECT json_object('id',id,'name',name,'variables',json(ifnull(variables,'[]')),
                'createdAt',created_at,'updatedAt',updated_at) FROM http_environments", &http["environments"]),
            ("SELECT json_object('id',id,'account',ifnull(trim(account),''),'service',ifnull(nullif(trim(service),''),'未命名服务'),
                'url',ifnull(trim(url),''),'extra',json(ifnull(extra,'[]')),'order',order_index,
                'createdAt',created_at,'updatedAt',updated_at) FROM credentials", &passwords["credentials"]),
        ] {
            for mut expected in rows(&old, sql)? {
                let item = items.as_array().unwrap().iter()
                    .find(|v| v["id"] == expected["id"]).ok_or("记录 ID 未找到")?;
                let expected = expected.as_object_mut().unwrap();
                // 请求 JSON 中的自定义字段原样保留，同名元数据以表列为准。
                if let Some(Value::Object(data)) = expected.remove("requestData") {
                    for (key, value) in data {
                        expected.entry(key).or_insert(value);
                    }
                } else if let Some(Value::Array(extra)) = expected.get_mut("extra") {
                    let cleaned: Vec<Value> = extra.iter()
                        .map(|v| v.as_str().unwrap().replace('\r', "").trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .map(Value::String)
                        .collect();
                    normalized += usize::from(*extra != cleaned);
                    *extra = cleaned;
                }
                fields += expected.len();
                differences += expected.iter()
                    .filter(|(key, value)| item.get(key.as_str()) != Some(value)).count();
            }
        }
        println!("映射字段 {fields}，备注归一化 {normalized}，字段差异 {differences}");
        assert_eq!(differences, 0);
        // 密码仅核对加密编码、密文存在及两次正式重载的认证解密结果，不导出明文。
        let mut blank = 0;
        assert!(passwords["secretEncoding"] == "aes-256-gcm-keychain-v1");
        for item in passwords["credentials"].as_array().unwrap() {
            assert!(item["passwordEncoding"] == "aes-256-gcm-keychain-v1");
            assert!(item["passwordSecret"].as_str().is_some_and(|s| !s.is_empty()));
            assert!(item.get("password").is_none());
            if item["account"] == "" || item["service"] == "未命名服务" {
                blank += 1;
            }
        }
        let history = store::get::<Value>(&db, "aiChatSessions")?;
        assert_eq!(history.as_array().unwrap().len(), chats);
        let mut checked = 0;
        let mut wrong_roles = 0;
        let sessions = rows(&old, "SELECT json_object('id',id,'title',ifnull(title,''),'archived',archived)
            FROM chat_sessions ORDER BY pinned DESC, updated_at DESC")?;
        for (chat, session) in history.as_array().unwrap().iter().zip(sessions) {
            assert!(chat["legacyId"] == session["id"] && chat["title"] == session["title"]);
            assert!(chat["archived"] == (session["archived"] == 1));
            assert!(chat["session"].is_null());
            let mut stmt = old.prepare("SELECT role,coalesce(content,'') FROM chat_messages
                WHERE session_id=?1 ORDER BY sequence,created_at").unwrap();
            let mut cursor = stmt.query([chat["legacyId"].as_str().unwrap()]).unwrap();
            for turn in chat["turns"].as_array().unwrap() {
                let provider = if turn["answer"] == "" { "旧版 user" } else { "旧版 assistant" };
                wrong_roles += usize::from(turn["provider"] != provider);
                for (field, role) in [("question", "user"), ("answer", "assistant")] {
                    if turn[field] == "" {
                        continue;
                    }
                    let row = cursor.next().unwrap().ok_or("消息多出")?;
                    assert!(row.get::<_, String>(0).unwrap() == role
                        && row.get::<_, String>(1).unwrap() == turn[field], "消息顺序或内容不一致");
                    checked += 1;
                }
            }
            assert!(cursor.next().unwrap().is_none(), "消息缺失");
        }
        assert_eq!(checked, msg);
        println!("回复角色差异 {wrong_roles}");
        assert_eq!(wrong_roles, 0);
        let changes = db.total_changes();
        assert!(preview.import(&db, Path::new(":memory:")).err().is_some_and(|e| e.contains("已有数据")));
        assert_eq!(db.total_changes(), changes);
        assert!(store::get::<Value>(&db, "aiSettings")?.is_null());
        println!("{}，空账号或服务 {blank}，重复导入写入 0，重新加载 1", preview.summary());

        // 仅改第二个内存库的凭证 ID，使认证解密失败，验证正式重载会回滚已写入的全部模块。
        let failed = Connection::open_in_memory().unwrap();
        store::init(&failed)?;
        failed.execute_batch("CREATE TEMP TRIGGER change_credential_id AFTER INSERT ON app_documents
            WHEN NEW.module_key='credentials' BEGIN
                UPDATE app_documents SET payload=json_set(payload,'$.credentials[0].id','test-' || (payload->>'$.credentials[0].id'))
                WHERE module_key='credentials';
            END;").unwrap();
        let result = preview.import(&failed, Path::new(":memory:"));
        assert!(result.err().is_some_and(|e| e.contains("解密失败")));
        let remaining: usize = failed.query_row("SELECT count(*) FROM app_documents", [], |r| r.get(0)).unwrap();
        println!("回滚前变更 {}，回滚残留 {remaining}", failed.total_changes());
        assert_eq!(remaining, 0);
        Ok(())
    }
}
