
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use qaqh_config::secrets::{SecretSlot, SecretStore};

fn temp_root(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "qaqh-secrets-concurrency-{tag}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn read_raw(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn atomic_write_leaves_no_temp_and_targets_same_dir() {
    let dir = temp_root("tmpname");
    let secrets_path = dir.join("secrets.toml");
    let store = SecretStore::new(secrets_path.clone());

    store.set(SecretSlot::Main, "sk-main").expect("set");
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp") || name.starts_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "残留 tmp：{leftovers:?}");

    store.set(SecretSlot::Main, "sk-second").expect("re-set");
    assert_eq!(store.load(SecretSlot::Main).as_deref(), Some("sk-second"));
    let leftovers: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp") || name.starts_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "覆盖写残留 tmp：{leftovers:?}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn concurrent_writers_never_lose_keys_in_process() {
    let dir = temp_root("threads");
    let secrets_path = dir.join("secrets.toml");
    const WRITERS: usize = 8;
    const ROUNDS: usize = 6;

    let mut handles = Vec::with_capacity(WRITERS);
    for writer in 0..WRITERS {
        let path = secrets_path.clone();
        handles.push(std::thread::spawn(move || {
            let store = SecretStore::new(path);
            for round in 0..ROUNDS {
                store
                    .set(SecretSlot::Main, &format!("sk-main-{writer}"))
                    .unwrap_or_else(|e| panic!("writer {writer} round {round} set failed: {e}"));
                store
                    .set_mcp(&format!("key_{writer}"), &format!("v-{writer}"))
                    .unwrap_or_else(|e| {
                        panic!("writer {writer} round {round} set_mcp failed: {e}")
                    });
            }
        }));
    }
    for handle in handles {
        handle.join().expect("writer thread panicked");
    }

    let reader = SecretStore::new(secrets_path);
    for writer in 0..WRITERS {
        let name = format!("key_{writer}");
        assert!(
            reader.has_mcp(&name),
            "并发写后键 {name} 丢失（写事务未跨进程串行化）：{}",
            read_raw(reader.path())
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

const EXE_SUFFIX: &str = std::env::consts::EXE_SUFFIX;

const CFG_SET_EXAMPLE: &str = "cfgset";

fn exe_name_with(suffix: &str, base: &str) -> String {
    format!("{base}{suffix}")
}

fn exe_name(base: &str) -> String {
    exe_name_with(EXE_SUFFIX, base)
}

fn is_hashed_example(name: &str, suffix: &str) -> bool {
    let stripped = name.strip_suffix(suffix).unwrap_or(name);
    stripped.starts_with(&format!("{CFG_SET_EXAMPLE}-")) && !stripped.ends_with(".d")
}

fn cfgset_candidates_in(dir: &Path, suffix: &str) -> Vec<PathBuf> {
    let mut candidates = vec![dir.join(exe_name_with(suffix, CFG_SET_EXAMPLE))];
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if is_hashed_example(&name, suffix) {
                candidates.push(entry.path());
            }
        }
    }
    candidates
}

fn cfgset_bin() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {

        if let Some(profile_dir) = exe.parent().and_then(|deps| deps.parent()) {
            candidates.extend(cfgset_candidates_in(
                &profile_dir.join("examples"),
                EXE_SUFFIX,
            ));
        }
    }
    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        candidates.push(
            PathBuf::from(target_dir)
                .join("debug")
                .join("examples")
                .join(exe_name(CFG_SET_EXAMPLE)),
        );
    }
    candidates.push(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/debug/examples")
            .join(exe_name(CFG_SET_EXAMPLE)),
    );
    candidates.into_iter().find(|path| path.exists())
}

fn spawn_writer(bin: &Path, secrets: &Path, writer: usize) -> Child {
    Command::new(bin)
        .arg("set")
        .arg("--path")
        .arg(secrets)
        .arg("--mcp")
        .arg(format!("key_{writer}"))
        .arg(format!("v-{writer}"))
        .arg("--repeat")
        .arg("12")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn cfgset")
}

#[test]
fn concurrent_process_writers_never_lose_keys() {

    let Some(bin) = cfgset_bin() else {
        panic!(
            "cfgset 示例二进制缺失：先执行 `cargo build -p qaqh-config --examples` \
             （`cargo test -p qaqh-config` 会自动构建）"
        );
    };

    let dir = temp_root("processes");
    let secrets_path = dir.join("secrets.toml");

    SecretStore::new(secrets_path.clone())
        .set(SecretSlot::Main, "sk-main-slot")
        .expect("seed main slot");

    const WRITERS: usize = 6;
    let children: Vec<Child> = (0..WRITERS)
        .map(|writer| spawn_writer(&bin, &secrets_path, writer))
        .collect();
    for child in children {
        let output = child.wait_with_output().expect("wait cfgset");
        assert!(
            output.status.success(),
            "cfgset 子进程失败（修复前典型：secrets rename failed: ENOENT）：{} / {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let reader = SecretStore::new(secrets_path.clone());
    for writer in 0..WRITERS {
        let name = format!("key_{writer}");
        assert!(
            reader.has_mcp(&name),
            "跨进程并发写后键 {name} 丢失：{}",
            read_raw(&secrets_path)
        );
        assert_eq!(
            reader.load_mcp(&name).as_deref(),
            Some(format!("v-{writer}").as_str())
        );
    }
    assert_eq!(
        reader.load(SecretSlot::Main).as_deref(),
        Some("sk-main-slot"),
        "并发写不得覆盖既有槽位密钥：{}",
        read_raw(&secrets_path)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

fn fake_windows_examples_dir(tag: &str) -> PathBuf {
    let dir = temp_root(tag).join("examples");
    std::fs::create_dir_all(&dir).expect("create fake examples dir");
    dir
}

#[test]
fn cfgset_candidates_honor_exe_suffix() {
    let dir = fake_windows_examples_dir("win-candidates");

    let hashed = dir.join("cfgset-1a2b3c4d5e6f7890.exe");
    std::fs::write(&hashed, b"stub").expect("write hashed example");
    let hashed_dep = dir.join("cfgset-1a2b3c4d5e6f7890.exe.d");
    std::fs::write(&hashed_dep, b"dep").expect("write hashed dep");
    let plain_dep = dir.join("cfgset.d");
    std::fs::write(&plain_dep, b"dep").expect("write plain dep");

    std::fs::write(dir.join("other-example.exe"), b"stub").expect("write other example");

    let candidates = cfgset_candidates_in(&dir, ".exe");

    assert!(
        candidates.contains(&dir.join("cfgset.exe")),
        "候选必须含带后缀的 `cfgset.exe`：{candidates:?}"
    );
    assert!(
        candidates.contains(&hashed),
        "候选必须含 `cfgset-<hash>.exe`：{candidates:?}"
    );
    assert!(
        !candidates.contains(&hashed_dep),
        "`cfgset-<hash>.exe.d` 依赖清单必须被排除：{candidates:?}"
    );
    assert!(
        !candidates.iter().any(|p| p.ends_with("cfgset.d")),
        "`cfgset.d` 依赖清单必须被排除：{candidates:?}"
    );
    assert!(
        !candidates.iter().any(|p| p.ends_with("other-example.exe")),
        "非 cfgset 示例不得入选：{candidates:?}"
    );
}

#[test]
fn is_hashed_example_filters_deps_after_stripping_suffix() {

    assert!(is_hashed_example("cfgset-1a2b3c.exe", ".exe"));
    assert!(!is_hashed_example("cfgset-1a2b3c.exe.d", ".exe"));
    assert!(!is_hashed_example("cfgset.d", ".exe"));
    assert!(!is_hashed_example("cfgset.exe", ".exe"));
    assert!(is_hashed_example("cfgset-abc", ""));
}

#[test]
fn cfgset_bin_resolves_and_runs_suffixed_example() {
    let dir = fake_windows_examples_dir("win-spawn");
    let bin = dir.join("cfgset-suffixed-test.exe");

    std::fs::write(&bin, b"#!/bin/sh\nexit 0\n").expect("write stub exe");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&bin).expect("stat stub").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&bin, perms).expect("chmod stub");
    }

    let resolved = cfgset_candidates_in(&dir, ".exe")
        .into_iter()
        .find(|path| path.exists())
        .expect("必须解析出存在的可执行路径（旧逻辑在此恒 None → panic）");
    assert_eq!(resolved, bin, "应解析到带后缀的示例产物");

    #[cfg(unix)]
    {
        let status = Command::new(&resolved)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("spawn resolved example");
        assert!(status.success(), "解析出的路径必须可执行：{status}");
    }

    let _ = std::fs::remove_dir_all(dir.parent().unwrap());
}
