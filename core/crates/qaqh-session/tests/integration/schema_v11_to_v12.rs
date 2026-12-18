
use qaqh_session::db::{DbError, schema::initialize};
use rusqlite::Connection;

#[test]
fn v11_upgrade_creates_empty_v12_tables() {
    let mut conn = Connection::open_in_memory().expect("open");
    initialize(&mut conn).expect("fresh schema");
    conn.execute_batch(
        "DELETE FROM schema_version;
         INSERT INTO schema_version VALUES (11);",
    )
    .expect("v11 fixture");

    let error = match initialize(&mut conn) {
        Err(error) => error,
        Ok(()) => panic!("legacy schema 11 must be rejected fail-closed"),
    };
    assert!(
        matches!(
            error,
            DbError::UnsupportedSchema {
                found: 11,
                expected
            } if expected == qaqh_session::db::schema::SCHEMA_VERSION
        ),
        "expected UnsupportedSchema(11, SCHEMA_VERSION), got: {error:?}"
    );

    let message = error.to_string();
    assert!(
        message.contains("QAQH_DB_UNSUPPORTED_SCHEMA"),
        "拒绝文案缺稳定机器码: {message}"
    );
    assert!(
        message.contains("请删除该数据库文件后重新初始化"),
        "拒绝文案缺中文删库重建指引: {message}"
    );

    let version: u32 = conn
        .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
            row.get(0)
        })
        .expect("schema version");
    assert_eq!(version, 11, "拒绝打开不得触碰版本位");
}
