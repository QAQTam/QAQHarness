
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use qaqh_engine::QaqhService;

const FUSE_HOLD_MS: u64 = 400;

const FAST_PATH_MAX_MS: u64 = 150;

const LIST_QUEUED_MIN_MS: u64 = 100;

const DISPATCH_SETTLE_MS: u64 = 30;

const FUSE_COUNT: usize = 4;

static SERVICE: std::sync::OnceLock<QaqhService> = std::sync::OnceLock::new();

fn service() -> &'static QaqhService {
    SERVICE.get_or_init(|| {
        static TMP: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let tmp = TMP.get_or_init(|| {
            let tmp = tempfile::tempdir().expect("isolated data root tempdir");

            unsafe {
                std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
                std::env::set_var("HOME", tmp.path());
                std::env::set_var("USERPROFILE", tmp.path());
            }
            tmp
        });
        let _ = tmp;
        QaqhService::init(qaqh_config_schema::platform::data_dir())
    })
}

fn hold_all_read_connections(db: Arc<qaqh_session::db::Db>) -> mpsc::Receiver<()> {
    let (engaged_tx, engaged_rx) = mpsc::channel();
    for _ in 0..FUSE_COUNT {
        let db = Arc::clone(&db);
        let engaged_tx = engaged_tx.clone();
        std::thread::spawn(move || {
            let _ = db.read_blocking(move |_conn| {
                let _ = engaged_tx.send(());
                std::thread::sleep(Duration::from_millis(FUSE_HOLD_MS));
                Ok::<(), qaqh_session::db::DbError>(())
            });
        });
    }
    drop(engaged_tx);
    engaged_rx
}

#[test]
fn list_sessions_does_not_hold_registry_lock_across_db_io() {
    let service = service();

    service
        .list_sessions(true)
        .expect("warmup session.list");

    let db = Arc::clone(service.owners().db());
    let engaged = hold_all_read_connections(db);
    for _ in 0..FUSE_COUNT {
        engaged
            .recv_timeout(Duration::from_secs(5))
            .expect("read-connection fuse never engaged");
    }

    let list_service = service.clone();
    let list = std::thread::spawn(move || {
        let started = Instant::now();
        let result = list_service.list_sessions(true);
        (started.elapsed(), result)
    });

    std::thread::sleep(Duration::from_millis(DISPATCH_SETTLE_MS));

    let probe_started = Instant::now();
    let _ = service.activity_snapshot();
    let probe_elapsed = probe_started.elapsed();

    let (list_elapsed, list_result) = list.join().expect("session.list thread panicked");
    list_result.expect("session.list must succeed once the read connection frees");
    assert!(
        list_elapsed >= Duration::from_millis(LIST_QUEUED_MIN_MS),
        "反证装置失效：session.list 没有落在被占住的只读连接上（{list_elapsed:?}），\
         本次运行无法判定锁边界，请检查 read_blocking 路径而不是放宽阈值"
    );
    assert!(
        probe_elapsed < Duration::from_millis(FAST_PATH_MAX_MS),
        "L-01.2 复合停摆回归：session.list 持 registry 锁跨越 SQLite 读，把纯内存的 \
         session.activity 一起钉死（探针 {probe_elapsed:?} / 上限 \
         {FAST_PATH_MAX_MS}ms，只读连接被占 {FUSE_HOLD_MS}ms）"
    );
}
