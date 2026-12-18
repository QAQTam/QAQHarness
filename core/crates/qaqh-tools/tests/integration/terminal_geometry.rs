
use qaqh_tools::pty::{SessionSpec, spawn_pty};

fn live_session(cols: u16, rows: u16) -> qaqh_tools::pty::SpawnedSession {
    let mut spec = if cfg!(unix) {
        SessionSpec::new(vec!["/bin/sleep".into(), "30".into()])
    } else {
        SessionSpec::new(vec![
            "cmd.exe".into(),
            "/c".into(),
            "ping".into(),
            "-n".into(),
            "30".into(),
            "127.0.0.1".into(),
        ])
    };
    spec.cols = cols;
    spec.rows = rows;
    spec.env = if cfg!(unix) {
        vec![("PATH".into(), "/bin:/usr/bin".into())]
    } else {
        let system_root =
            std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        vec![
            ("SystemRoot".into(), system_root.clone()),
            ("PATH".into(), format!(r"{system_root}\System32")),
        ]
    };
    spawn_pty(&spec).expect("spawn pty")
}

#[test]
fn spec_geometry_is_honoured_and_resize_roundtrips_through_the_master() {
    let mut session = live_session(90, 30);
    assert_eq!(
        session.terminal_size().expect("read initial size"),
        (90, 30),
        "spawn 尺寸必须等于 spec.cols/rows,而不是硬编码的 80×24"
    );

    session.resize(132, 44).expect("resize");
    assert_eq!(
        session.terminal_size().expect("read resized size"),
        (132, 44),
        "resize 必须被内核记账"
    );

    let _ = session.kill_group();
}

#[test]
fn degenerate_geometry_is_rejected_before_touching_the_master() {
    let mut session = live_session(80, 24);
    for (cols, rows) in [(1u16, 24u16), (80, 1), (0, 0)] {
        let error = match session.resize(cols, rows) {
            Ok(()) => panic!("{cols}×{rows} 必须被拒,不能交给 OS 去猜"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }
    let _ = session.kill_group();
}
