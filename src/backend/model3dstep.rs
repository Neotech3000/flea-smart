use super::{
    archivework::Work, child, codereq, jail, model3dcache as cache, regfile, sandbox, thumbcache,
};
use flea::bytename::ExactText as _;
use flea::ui_logic_model_preview::wire::Failure;
use std::fs::Metadata;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

const STEP_CONVERTER: &str = "flea-step2stl";
const STEP_CPU_SECONDS: u32 = 25;
const STEP_ADDRESS_SPACE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const STEP_MAX_STL_BYTES: u64 = 64 * 1024 * 1024;
const MIN_BINARY_STL_BYTES: u64 = 84;
const MAX_CACHE_FILES: usize = 64;
const STDERR_MAX: usize = 4096;

pub(crate) fn cache_root() -> PathBuf {
    cache::root().join("step")
}

pub(crate) fn cache_key(path: &Path, meta: &Metadata) -> String {
    let raw = format!(
        "step-v1\0{}\0{}\0{}\0{}\0{}\0{}",
        thumbcache::uri_for(path),
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec()
    );
    super::md5::hex(raw.as_bytes())
}

fn find_converter() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe().and_then(|p| p.canonicalize()) {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(STEP_CONVERTER);
            if jail::executable_file(&sibling) {
                return Some(sibling);
            }
        }
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        if dir.is_absolute() {
            let cand = dir.join(STEP_CONVERTER);
            if jail::executable_file(&cand) {
                return Some(cand);
            }
        }
    }
    None
}

fn build_argv(converter: &Path, input: &Path, work_dir: &Path, out_stl: &Path) -> Vec<String> {
    let mut a = Vec::with_capacity(48);
    a.push(sandbox::PRLIMIT.to_string());
    a.push(format!("--cpu={}", STEP_CPU_SECONDS));
    a.push(format!("--as={}", STEP_ADDRESS_SPACE_BYTES));
    a.push(format!("--fsize={}", STEP_MAX_STL_BYTES));
    a.push(sandbox::BWRAP.to_string());
    for flag in sandbox::bwrap_flags() {
        a.push(flag.to_string());
    }
    for ro in [converter, input] {
        a.push("--ro-bind".to_string());
        a.push(ro.exact_text().to_string());
        a.push(ro.exact_text().to_string());
    }
    a.push("--bind".to_string());
    a.push(work_dir.exact_text().to_string());
    a.push(work_dir.exact_text().to_string());
    a.push(converter.exact_text().to_string());
    a.push(input.exact_text().to_string());
    a.push(out_stl.exact_text().to_string());
    a
}

fn drain(mut reader: impl Read) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > STDERR_MAX {
                    buf.drain(..buf.len() - STDERR_MAX);
                }
            }
        }
    }
    String::from_utf8_lossy(&buf)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .chars()
        .take(512)
        .collect()
}

fn evict_old(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) != Some("stl") {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_file() { return None; }
            Some((meta.accessed().or_else(|_| meta.modified()).ok()?, p))
        })
        .collect();
    if files.len() <= MAX_CACHE_FILES { return; }
    files.sort_by_key(|(t, _)| *t);
    let drop_n = files.len() - MAX_CACHE_FILES;
    for (_, p) in files.into_iter().take(drop_n) {
        let _ = std::fs::remove_file(p);
    }
}

pub(crate) fn ensure_stl(
    input: &Path,
    meta: &Metadata,
    ticket: Option<&codereq::Ticket>,
    deadline: Instant,
) -> Result<PathBuf, Failure> {
    if ticket.is_some_and(|t| t.superseded()) {
        return Err("preview superseded".into());
    }
    let root = cache_root();
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&root).map_err(|e| e.to_string())?;
    let dest = root.join(format!("{}.stl", cache_key(input, meta)));
    if let Ok((f, m)) = regfile::open_if_regular_with_meta(&dest, crate::oflags::O_NOFOLLOW) {
        if m.len() > MIN_BINARY_STL_BYTES {
            let _ = f.set_times(std::fs::FileTimes::new().set_accessed(std::time::SystemTime::now()));
            return Ok(dest);
        }
    }
    if !sandbox::available() {
        return Err("STEP previews require bwrap and prlimit".into());
    }
    let converter = find_converter().ok_or("STEP previews require flea-step2stl")?;
    let work = Work::new(&root, "step").map_err(|e| e.msg)?;
    let temp = work.dir.join("mesh.stl");
    let mut argv = build_argv(&converter, input, &work.dir, &temp);
    if let Some(ticket) = ticket {
        sandbox::add_status(&mut argv, 3);
        let mut jailed = jail::spawn_jailed(&argv, |cmd| {
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        }).map_err(|e| e.to_string())?;
        let stderr = jailed.child.stderr.take().ok_or("STEP converter has no error pipe")?;
        let log = std::thread::spawn(move || drain(stderr));
        if !ticket.attach(jailed) { return Err("preview superseded".into()); }
        let status = ticket.reap_until(Some(deadline)).ok_or("preview superseded")?;
        let reason = log.join().unwrap_or_default();
        if !status.map_err(|e| e.to_string())?.success() {
            return Err(if reason.is_empty() { "STEP conversion failed".into() } else { reason.into() });
        }
    } else {
        let remaining = deadline.saturating_duration_since(Instant::now()).max(Duration::from_secs(1));
        if !matches!(child::run_with_timeout(&argv, remaining), child::Ran::Succeeded) {
            return Err("STEP conversion failed".into());
        }
    }
    let (_, stl_meta) = regfile::open_if_regular_with_meta(&temp, crate::oflags::O_NOFOLLOW)
        .map_err(|_| "STEP converter produced no mesh")?;
    if stl_meta.len() <= MIN_BINARY_STL_BYTES {
        return Err("STEP file contains no geometry".into());
    }
    let (_, after) = regfile::open_if_regular_with_meta(input, 0).map_err(|e| e.to_string())?;
    if !cache::same(meta, &after) { return Err("3D file changed during preview".into()); }
    if ticket.is_some_and(|t| t.superseded()) { return Err("preview superseded".into()); }
    std::fs::rename(&temp, &dest).map_err(|e| e.to_string())?;
    evict_old(&root);
    Ok(dest)
}
