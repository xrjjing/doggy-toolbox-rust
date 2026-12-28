use super::*;
use serde_json::Value;

fn sample() -> Record {
    Entry {
        amount: "8.01".into(),
        day: "2024-02-29".into(),
        time: "08:15".into(),
        category: "餐饮/早餐".into(),
        ..Default::default()
    }
    .record(DEFAULT)
    .unwrap()
}
fn memory() -> Connection {
    let db = Connection::open_in_memory().unwrap();
    store::init(&db).unwrap();
    db
}
#[test]
fn exact_cents_dates_and_limits() {
    for (s, v) in [("0.01", 1), ("1.1", 110), ("999999999.99", 99_999_999_999)] {
        assert_eq!(cents(s, false).unwrap(), v);
    }
    for s in [
        "0",
        "0.001",
        "-0.1",
        ".2",
        "1e2",
        "1000000000",
        "1.2.3",
        "NaN",
    ] {
        assert!(cents(s, false).is_err());
    }
    assert!(date("2023-02-29").is_err());
    assert!(date("2024-02-29").is_ok());
    assert_eq!(money(-1), "-0.01");
}
#[test]
fn budget_scope_reversal_and_transfer() {
    let db = memory();
    let mut ledger = Ledger::load(&db).unwrap();
    assert!(ledger.save(&db, |d| {
        d.accounts.insert("卡".into(), Account::default());
        d.books.insert("旅行".into());
        d.budgets.push(Budget {
            book: DEFAULT.into(),
            category: "餐饮".into(),
            name: "饭钱".into(),
            annual: false,
            amount: 1000,
        });
        d.post(
            None,
            Some(Record {
                book: "旅行".into(),
                amount: 100,
                ..sample()
            }),
        )?;
        d.post(None, Some(sample()))
    }));
    assert!(ledger.notice.contains("80%"));
    let d = &ledger.data;
    assert_eq!(d.budgets[0].used(&d.records, "2024-02-01"), 801);
    assert_eq!(d.budgets[0].used(&d.records, "2024-03-01"), 0);
    assert_eq!(d.accounts[CASH].balance, -901);
    assert!(ledger.save(&db, |d| d.post(
        Some(1),
        Some(Record {
            account: "卡".into(),
            amount: 1010,
            income: true,
            category: "工资".into(),
            ..sample()
        })
    )));
    assert!(!ledger.save(&db, |d| d.transfer("卡", CASH, 1011)));
    assert!(ledger.save(&db, |d| d.transfer("卡", CASH, 209)));
    let d = Ledger::load(&db).unwrap().data;
    assert_eq!(
        (
            d.records.len(),
            d.accounts[CASH].balance,
            d.accounts["卡"].balance
        ),
        (2, 109, 801)
    );
    assert!(ledger.save(&db, |d| d.post(Some(1), None)));
    assert_eq!(ledger.data.accounts["卡"].balance, -209);
    assert!(ledger.save(&db, |d| d.merge_account("卡", CASH)));
    assert_eq!(ledger.data.accounts[CASH].balance, -100);
}
#[test]
fn edit_keeps_same_minute_order_and_reconciles_accounts() {
    let db = memory();
    let mut ledger = Ledger::load(&db).unwrap();
    assert!(ledger.save(&db, |d| {
        d.accounts.insert("卡".into(), Account::default());
        d.post(None, Some(Record { note: "第一笔".into(), ..sample() }))?;
        d.post(None, Some(Record { note: "第二笔".into(), ..sample() }))
    }));
    ledger.edit(0);
    ledger.entry.account = "卡".into();
    ledger.entry.amount = "9.99".into();
    let record = ledger.entry.record(DEFAULT).unwrap();
    assert!(ledger.save(&db, |d| d.post(Some(0), Some(record))));
    let d = Ledger::load(&db).unwrap().data;
    assert_eq!((d.accounts[CASH].balance, d.accounts["卡"].balance), (-801, -999));
    assert_eq!(d.records[0].note, "第一笔");
    assert_eq!(d.records[1].note, "第二笔");
}

#[test]
fn sqlite_failure_keeps_memory_and_edited_record() {
    let db = memory();
    let mut ledger = Ledger::load(&db).unwrap();
    assert!(ledger.save(&db, |d| d.post(None, Some(sample()))));
    ledger.edit(0);
    ledger.entry.amount = "15.32".into();
    db.execute_batch("PRAGMA query_only=ON").unwrap();
    let r = ledger.entry.record(DEFAULT).unwrap();
    assert!(!ledger.save(&db, |d| d.post(Some(0), Some(r))));
    assert!(ledger.notice.contains("readonly"));
    assert_eq!(ledger.entry.amount, "15.32");
    assert_eq!(ledger.data.records[0].amount, 801);
    assert_eq!(ledger.data.accounts[CASH].balance, -801);
    assert!(!ledger.save(&db, |d| d.post(Some(0), None)));
    let saved: Value = store::get(&db, "ledger").unwrap();
    assert_eq!(saved["accounts"][CASH]["balance"], -801);
    assert_eq!(saved["records"][0]["amount"], 801);
}
#[test]
fn isolated_disk_round_trip() {
    // 本轮临时库放系统临时目录，测试结束随 tempdir 自动清理，不往 target/verification 留产物。
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("isolated.db");
    {
        let db = Connection::open(&file).unwrap();
        store::init(&db).unwrap();
        let mut ledger = Ledger::load(&db).unwrap();
        assert!(ledger.save(&db, |d| d.post(None, Some(sample()))));
    }
    let db =
        Connection::open_with_flags(&file, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let ledger = Ledger::load(&db).unwrap();
    assert_eq!(ledger.data.accounts[CASH].balance, -801);
    assert_eq!(ledger.data.records.len(), 1);
    let raw: String = db
        .query_row(
            "SELECT payload FROM app_documents WHERE module_key='ledger'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let value: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(value["records"][0]["amount"], 801);
    assert_eq!(value["records"][0]["date"], "2024-02-29");
    println!(
        "隔离重开 {}：记录 1，金额 801 分，余额 -801 分",
        file.display()
    );
}
