//! 旧 v11→v12 阶梯的反证(v4.10 P5-1 重写):迁移阶梯已被纯血门禁废除,
//! 存量 11 号库的 `initialize` 必须 Fail-Closed 拒绝(spec §1.2:
//! 禁止任何 migrate-on-read / ALTER 历史兼容路径),版本位原样保留。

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
                expected: 20
            }
        ),
        "expected UnsupportedSchema(11, 20), got: {error:?}"
    );

    // Fail-Closed 不改写库:版本位仍是 11,sidecar 表结构未被触碰。
    let version: u32 = conn
        .query_row("SELECT MAX(version) FROM schema_version", [], |row| {
            row.get(0)
        })
        .expect("schema version");
    assert_eq!(version, 11, "拒绝打开不得触碰版本位");
}
