use std::io::Cursor;
use std::path::PathBuf;

use super::*;

#[test]
fn frame_round_trip_and_clean_eof() {
    let mut wire = Vec::new();
    let req = FsRequest::Stat {
        path: PathBuf::from("/tmp/example"),
        follow_symlinks: false,
    };
    write_frame(&mut wire, &req).expect("write frame");

    let mut cursor = Cursor::new(wire);
    let decoded: Option<FsRequest> = read_frame(&mut cursor).expect("read frame");
    assert_eq!(decoded, Some(req));

    let eof: Option<FsRequest> = read_frame(&mut cursor).expect("clean eof");
    assert_eq!(eof, None);
}

#[test]
fn frame_rejects_zero_and_oversized_lengths() {
    let mut zero = Cursor::new(0u32.to_be_bytes());
    let err = read_frame::<_, FsRequest>(&mut zero).expect_err("zero frame must fail closed");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    let mut too_big = Cursor::new(((MAX_FRAME_BYTES as u32) + 1).to_be_bytes());
    let err =
        read_frame::<_, FsRequest>(&mut too_big).expect_err("oversized frame must fail closed");
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn serve_stream_handles_ping_write_read_walk_grep_and_remove() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nested = dir.path().join("a/b/hello.txt");

    let mut req_buf = Vec::new();
    write_frame(&mut req_buf, &FsRequest::Ping).unwrap();
    write_frame(
        &mut req_buf,
        &FsRequest::WriteAtomic {
            path: nested.clone(),
            bytes: b"Alpha\nBeta needle\nGamma".to_vec(),
            create_parents: true,
        },
    )
    .unwrap();
    write_frame(
        &mut req_buf,
        &FsRequest::Read {
            path: nested.clone(),
            max_bytes: Some(5),
        },
    )
    .unwrap();
    write_frame(
        &mut req_buf,
        &FsRequest::Walk {
            root: dir.path().to_path_buf(),
            max_depth: Some(4),
            max_entries: Some(10),
        },
    )
    .unwrap();
    write_frame(
        &mut req_buf,
        &FsRequest::Grep {
            root: dir.path().to_path_buf(),
            needle: "NEEDLE".to_owned(),
            case_sensitive: false,
            max_matches: Some(5),
        },
    )
    .unwrap();
    write_frame(
        &mut req_buf,
        &FsRequest::RemoveFile {
            path: nested.clone(),
        },
    )
    .unwrap();

    let mut resp_buf = Vec::new();
    serve_stream(&mut Cursor::new(req_buf), &mut resp_buf).expect("serve stream");

    let mut reader = Cursor::new(resp_buf);
    assert_eq!(
        read_frame::<_, FsResponse>(&mut reader).unwrap(),
        Some(FsResponse::Pong {
            protocol_version: FS_WORKER_PROTOCOL_VERSION,
        })
    );
    assert_eq!(
        read_frame::<_, FsResponse>(&mut reader).unwrap(),
        Some(FsResponse::Unit)
    );
    assert_eq!(
        read_frame::<_, FsResponse>(&mut reader).unwrap(),
        Some(FsResponse::Bytes {
            data: b"Alpha".to_vec(),
            truncated: true,
        })
    );
    match read_frame::<_, FsResponse>(&mut reader).unwrap() {
        Some(FsResponse::WalkEntries { entries, truncated }) => {
            assert!(!truncated);
            assert!(entries.iter().any(|e| e.path == nested));
        }
        other => panic!("unexpected walk response: {other:?}"),
    }
    match read_frame::<_, FsResponse>(&mut reader).unwrap() {
        Some(FsResponse::GrepMatches { matches, truncated }) => {
            assert!(!truncated);
            assert_eq!(matches.len(), 1);
            assert_eq!(matches[0].line, 2);
            assert_eq!(matches[0].text, "Beta needle");
        }
        other => panic!("unexpected grep response: {other:?}"),
    }
    assert_eq!(
        read_frame::<_, FsResponse>(&mut reader).unwrap(),
        Some(FsResponse::Unit)
    );
    assert_eq!(read_frame::<_, FsResponse>(&mut reader).unwrap(), None);
}

#[test]
fn error_mapping_preserves_not_found_and_invalid_input() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist.txt");
    match handle_request(&FsRequest::Read {
        path: missing,
        max_bytes: None,
    }) {
        FsResponse::Error(err) => assert_eq!(err.kind, FsErrorKind::NotFound),
        other => panic!("expected NotFound error, got {other:?}"),
    }

    match handle_request(&FsRequest::Grep {
        root: dir.path().to_path_buf(),
        needle: String::new(),
        case_sensitive: true,
        max_matches: None,
    }) {
        FsResponse::Error(err) => assert_eq!(err.kind, FsErrorKind::InvalidInput),
        other => panic!("expected InvalidInput error, got {other:?}"),
    }
}

#[test]
fn atomic_write_leaves_no_temp_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let target = dir.path().join("out.txt");
    assert_eq!(
        handle_request(&FsRequest::WriteAtomic {
            path: target.clone(),
            bytes: b"first".to_vec(),
            create_parents: false,
        }),
        FsResponse::Unit
    );
    assert_eq!(
        handle_request(&FsRequest::WriteAtomic {
            path: target.clone(),
            bytes: b"second".to_vec(),
            create_parents: false,
        }),
        FsResponse::Unit
    );
    let entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["out.txt"]);
    assert_eq!(std::fs::read(&target).unwrap(), b"second");
}
