use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-env-changed=FERRA_SEAL_NAME");
    println!("cargo:rerun-if-env-changed=FERRA_SEAL_SALT");

    // The device seal name/salt pair is generated once and reused from then on.
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let stamp = out.join("ferra-seal.txt");
    let (name, salt) = match (
        std::env::var("FERRA_SEAL_NAME").ok().filter(|s| !s.is_empty()),
        std::env::var("FERRA_SEAL_SALT").ok().filter(|s| !s.is_empty()),
    ) {
        (Some(name), Some(salt)) => (name, salt),
        _ => {
            if let Ok(raw) = fs::read_to_string(&stamp) {
                let mut lines = raw.lines();
                if let (Some(n), Some(s)) = (lines.next(), lines.next()) {
                    if !n.is_empty() && !s.is_empty() {
                        (n.to_string(), s.to_string())
                    } else {
                        fresh_pair()
                    }
                } else {
                    fresh_pair()
                }
            } else {
                fresh_pair()
            }
        }
    };
    let _ = fs::write(&stamp, format!("{name}\n{salt}\n"));
    println!("cargo:rustc-env=FERRA_SEAL_NAME={name}");
    println!("cargo:rustc-env=FERRA_SEAL_SALT={salt}");

    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_manifest_file("app.manifest");
        res.set("ProductName", "FerraSSH");
        res.set("FileDescription", "FerraSSH");
        res.set("LegalCopyright", "Copyright 2026 Guizhou Lixian Network Technology Co., Ltd.");
        let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
        let file_version = match version.split('.').count() {
            3 => format!("{version}.0"),
            _ => version,
        };
        res.set("FileVersion", &file_version);
        res.set("ProductVersion", &file_version);
        let ico = std::path::Path::new("icons/icon.ico");
        println!("cargo:rerun-if-changed={}", ico.display());
        if ico.exists() {
            res.set_icon("icons/icon.ico");
        }
        res.compile().expect("embed windows resources");
    }

    // Embed all root `skills/*/SKILL.md` so the standalone binary ships with every built-in ops skill.
    emit_builtin_skills(&out);

    // The About page shows the UTC build date (`__BUILD_DATE__` of the web build).
    println!("cargo:rustc-env=FERRA_BUILD_DATE={}", utc_date());
}

fn emit_builtin_skills(out_dir: &std::path::Path) {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let skills_root = manifest_dir.join("..").join("..").join("skills");
    println!("cargo:rerun-if-changed={}", skills_root.display());

    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = fs::read_dir(&skills_root) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                let md = p.join("SKILL.md");
                if md.is_file() {
                    if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                        println!("cargo:rerun-if-changed={}", md.display());
                        entries.push((name.to_string(), md));
                    }
                }
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut code = String::from("pub const BUILTIN_SKILLS: &[(&str, &str)] = &[\n");
    for (name, md) in entries {
        let abs = fs::canonicalize(&md).unwrap_or(md);
        let abs_s = abs.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"");
        let name_s = name.replace('\\', "\\\\").replace('"', "\\\"");
        code.push_str(&format!("    (\"{name_s}\", include_str!(\"{abs_s}\")),\n"));
    }
    code.push_str("];\n");
    fs::write(out_dir.join("builtin_skills.rs"), code).expect("write builtin_skills.rs");
}

/// Today's date in UTC as `YYYY-MM-DD` (`new Date().toISOString().slice(0, 10)`).
fn utc_date() -> String {
    let days = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86_400) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn fresh_pair() -> (String, String) {
    (random_hex(16), random_hex(32))
}

fn random_hex(nbytes: usize) -> String {
    let mut x = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0x9e3779b97f4a7c15)
        ^ ((std::process::id() as u128) << 32)
        ^ (std::ptr::addr_of!(nbytes) as u128);
    let mut out = String::with_capacity(nbytes * 2);
    for _ in 0..nbytes {
        x ^= x << 7;
        x ^= x >> 9;
        x ^= x << 8;
        x = x.wrapping_mul(0x2545F4914F6CDD1D);
        out.push_str(&format!("{:02x}", x as u8));
    }
    out
}
