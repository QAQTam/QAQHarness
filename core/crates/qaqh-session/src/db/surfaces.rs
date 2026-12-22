
use qaqh_protocol::a2ui::{A2uiSurfaceOp, SurfaceDocument};
use rusqlite::{Connection, OptionalExtension, params};

use super::DbError;

pub fn load_all(
    conn: &Connection,
    session_id: &str,
) -> Result<Vec<SurfaceDocument>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT surface_postcard FROM surfaces WHERE session_id = ?1 ORDER BY surface_id",
    )?;
    let rows = stmt
        .query_map([session_id], |row| row.get::<_, Vec<u8>>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for bytes in rows {
        let doc: SurfaceDocument = postcard::from_bytes(&bytes)
            .map_err(|error| DbError::Corrupt(format!("surfaces {}: {error}", session_id)))?;
        doc.validate_tree()
            .map_err(|error| DbError::Corrupt(format!("surfaces {} tree: {error}", session_id)))?;
        out.push(doc);
    }
    Ok(out)
}

pub fn apply_op(
    conn: &mut Connection,
    session_id: &str,
    op: &A2uiSurfaceOp,
    now_ms: i64,
) -> Result<Option<SurfaceDocument>, DbError> {
    let tx = conn.transaction()?;
    let changed = apply_op_in_tx(&tx, session_id, op, now_ms)?;
    tx.commit()?;
    Ok(changed)
}

fn apply_op_in_tx(
    conn: &Connection,
    session_id: &str,
    op: &A2uiSurfaceOp,
    now_ms: i64,
) -> Result<Option<SurfaceDocument>, DbError> {
    let surface_id = op_surface_id(op);
    let existing: Option<Vec<u8>> = conn
        .query_row(
            "SELECT surface_postcard FROM surfaces WHERE session_id = ?1 AND surface_id = ?2",
            params![session_id, surface_id],
            |row| row.get(0),
        )
        .optional()?;
    let mut doc = match existing {
        Some(bytes) => Some(
            postcard::from_bytes::<SurfaceDocument>(&bytes)
                .map_err(|error| DbError::Corrupt(format!("surfaces {surface_id}: {error}")))?,
        ),
        None => None,
    };
    match op {
        A2uiSurfaceOp::CreateSurface {
            surface_id,
            catalog_id,
            root_id,
            components,
            data_model,
            functions,
        } => {
            if doc.is_some() {
                return Err(DbError::Corrupt(format!(
                    "surfaces {surface_id}: CreateSurface on existing surface"
                )));
            }
            let created = SurfaceDocument::from_create(
                surface_id.clone(),
                catalog_id.clone(),
                root_id.clone(),
                components.clone(),
                data_model.clone(),
                functions.clone(),
            )
            .map_err(|error| DbError::Corrupt(format!("surface op rejected: {error}")))?;
            upsert(conn, session_id, &created, now_ms)?;
            Ok(Some(created))
        }
        A2uiSurfaceOp::UpdateComponents {
            surface_id,
            components,
        } => {
            let Some(target) = doc.as_mut() else {
                return Err(DbError::Corrupt(format!("unknown surface {surface_id}")));
            };
            target
                .update_components(components.clone())
                .map_err(|error| DbError::Corrupt(format!("surface op rejected: {error}")))?;
            upsert(conn, session_id, target, now_ms)?;
            Ok(Some(target.clone()))
        }
        A2uiSurfaceOp::UpdateDataModel {
            surface_id,
            path,
            value,
        } => {
            let Some(target) = doc.as_mut() else {
                return Err(DbError::Corrupt(format!("unknown surface {surface_id}")));
            };
            target
                .update_data_model(path, value.clone())
                .map_err(|error| DbError::Corrupt(format!("surface op rejected: {error}")))?;
            upsert(conn, session_id, target, now_ms)?;
            Ok(Some(target.clone()))
        }
        A2uiSurfaceOp::DeleteSurface { surface_id } => {
            conn.execute(
                "DELETE FROM surfaces WHERE session_id = ?1 AND surface_id = ?2",
                params![session_id, surface_id],
            )?;
            Ok(doc.take())
        }
        A2uiSurfaceOp::StreamPatch { surface_id, .. } => Err(DbError::Corrupt(format!(
            "surfaces {surface_id}: StreamPatch is ephemeral and must not be persisted"
        ))),
    }
}

fn upsert(
    conn: &Connection,
    session_id: &str,
    doc: &SurfaceDocument,
    now_ms: i64,
) -> Result<(), DbError> {
    let payload = postcard::to_allocvec(doc)
        .map_err(|error| DbError::Corrupt(format!("surfaces encode: {error}")))?;
    conn.execute(
        "INSERT INTO surfaces (session_id, surface_id, surface_postcard, revision, updated_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(session_id, surface_id) DO UPDATE SET
             surface_postcard = excluded.surface_postcard,
             revision = excluded.revision,
             updated_at_ms = excluded.updated_at_ms",
        params![
            session_id,
            doc.surface_id,
            payload,
            doc.revision as i64,
            now_ms
        ],
    )?;
    Ok(())
}

fn op_surface_id(op: &A2uiSurfaceOp) -> &str {
    op.surface_id()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Db;
    use qaqh_protocol::a2ui::{A2uiComponent, A2uiComponentKind, A2uiSurfaceOp, A2uiValue, BoundString};

    fn create_op() -> A2uiSurfaceOp {
        A2uiSurfaceOp::CreateSurface {
            surface_id: "main".into(),
            catalog_id: "qaqh.a2ui.v1".into(),
            root_id: "root".into(),
            components: vec![A2uiComponent {
                id: "root".into(),
                kind: A2uiComponentKind::Text {
                    text: BoundString::literal("hi"),
                    variant: qaqh_protocol::a2ui::A2uiTextVariant::Plain,
                },
            }],
            data_model: A2uiValue::object(),
            functions: Vec::new(),
        }
    }

    #[test]
    fn apply_op_persists_and_delete_removes_surface() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        db.write_blocking(|conn| {
            crate::db::sessions::create_session(
                conn,
                &crate::db::sessions::NewSession {
                    session_id: "s1".into(),
                    parent_session_id: None,
                    title: "t".into(),
                    title_source: None,
                    cwd: None,
                    model: None,
                    tool_mode: None,
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                    backend_kind: "native".into(),
                    acp_agent_id: None,
                },
            )?;
            apply_op(conn, "s1", &create_op(), 1)?;
            Ok::<(), DbError>(())
        })
        .expect("seed");
        let loaded = db
            .read_blocking(|conn| load_all(conn, "s1"))
            .expect("load");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].surface_id, "main");
        db.write_blocking(|conn| apply_op(conn, "s1", &A2uiSurfaceOp::DeleteSurface { surface_id: "main".into() }, 2))
            .expect("delete");
        let loaded = db.read_blocking(|conn| load_all(conn, "s1")).expect("load");
        assert!(loaded.is_empty());
    }

    #[test]
    fn invalid_update_rolls_back_and_keeps_existing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        db.write_blocking(|conn| {
            crate::db::sessions::create_session(
                conn,
                &crate::db::sessions::NewSession {
                    session_id: "s1".into(),
                    parent_session_id: None,
                    title: "t".into(),
                    title_source: None,
                    cwd: None,
                    model: None,
                    tool_mode: None,
                    model_selection: None,
                    custom_tools: None,
                    frozen_annotation: None,
                    ephemeral: false,
                    backend_kind: "native".into(),
                    acp_agent_id: None,
                },
            )?;
            apply_op(conn, "s1", &create_op(), 1)?;
            let bad = A2uiSurfaceOp::UpdateDataModel {
                surface_id: "main".into(),
                path: "/ok".into(),
                value: Some(A2uiValue::Int(1)),
            };
            apply_op(conn, "s1", &bad, 2)?;
            let missing = A2uiSurfaceOp::UpdateDataModel {
                surface_id: "ghost".into(),
                path: "/x".into(),
                value: Some(A2uiValue::Int(1)),
            };
            assert!(apply_op(conn, "s1", &missing, 3).is_err());
            Ok::<(), DbError>(())
        })
        .expect("seed");
        let loaded = db.read_blocking(|conn| load_all(conn, "s1")).expect("load");
        assert_eq!(loaded.len(), 1);
        assert!(
            loaded[0]
                .data_model
                .as_object()
                .is_some_and(|m| m.get("ok") == Some(&A2uiValue::Int(1))),
            "valid update must persist before the rejected ghost update"
        );
    }

    #[test]
    fn stream_patch_is_rejected_from_sqlite_persistence() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = Db::open(dir.path().join("qaqh.db")).expect("open");
        let err = db.write_blocking(|conn| {
            let patch = A2uiSurfaceOp::StreamPatch {
                surface_id: "live".into(),
                catalog_id: "qaqh.a2ui.v1".into(),
                root_id: "root".into(),
                components: Vec::new(),
                data_model: None,
                functions: Vec::new(),
            };
            apply_op(conn, "s1", &patch, 1)
        });
        assert!(err.is_err(), "ephemeral StreamPatch must fail closed at DB boundary");
    }
}
