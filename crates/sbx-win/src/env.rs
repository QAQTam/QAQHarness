
use std::path::Path;

const PASSTHROUGH: &[&str] = &[
    "SystemRoot",
    "SystemDrive",
    "ComSpec",
    "PATH",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "WINDIR",
];

pub fn minimal_child_env(scratch_tmp: &Path, scratch_home: &Path) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = PASSTHROUGH
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect();
    let tmp = scratch_tmp.display().to_string();
    env.push(("TEMP".into(), tmp.clone()));
    env.push(("TMP".into(), tmp));
    env.push(("USERPROFILE".into(), scratch_home.display().to_string()));

    env.push(("HOME".into(), scratch_home.display().to_string()));
    env
}
