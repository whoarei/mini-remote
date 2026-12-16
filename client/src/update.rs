//! User-initiated updates from the stable GitHub release. Neither the WebView
//! nor the API supplies a URL, local path or command to execute.
use anyhow::{ensure, Context, Result};
use base64::prelude::*;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Cursor, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/whoarei/mini-remote/releases/latest";
const DOWNLOAD: &str = "https://github.com/whoarei/mini-remote/releases/download";
const MAX_DOWNLOAD: u64 = 64 * 1024 * 1024;
const EXE: &str = "mini-remote.exe";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Package {
    Setup,
    Zip,
}

impl Package {
    fn current() -> Result<Self> {
        Ok(
            if super::autostart::is_installed().context("无法读取当前用户的安装位置")?
            {
                Self::Setup
            } else {
                Self::Zip
            },
        )
    }

    fn filename(self, version: &str) -> String {
        let suffix = match self {
            Self::Setup => "-setup.exe",
            Self::Zip => ".zip",
        };
        format!("mini-remote_{version}_windows-x64{suffix}")
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Serialize)]
pub struct Update {
    current: &'static str,
    latest: String,
    available: bool,
    package: Package,
}

impl Release {
    fn info(&self, package: Package) -> Result<Update> {
        let latest = self
            .tag_name
            .strip_prefix('v')
            .context("发布标签格式错误")?;
        let version = Version::parse(latest).context("发布版本号格式错误")?;
        ensure!(
            !self.draft && !self.prerelease && version.pre.is_empty() && version.build.is_empty(),
            "仅支持正式版本"
        );
        Ok(Update {
            current: CURRENT,
            latest: latest.to_owned(),
            available: version > Version::parse(CURRENT)?,
            package,
        })
    }

    fn package(&self, version: &str, package: Package) -> Result<&Asset> {
        let name = package.filename(version);
        self.assets
            .iter()
            .find(|asset| {
                asset.name == name
                    && (1..=MAX_DOWNLOAD).contains(&asset.size)
                    && asset
                        .digest
                        .as_deref()
                        .and_then(|s| s.strip_prefix("sha256:"))
                        .is_some_and(|hex| {
                            hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
                        })
            })
            .with_context(|| format!("找不到有效的更新包 {name}"))
    }

    fn confirmed_package(&self, requested: &str, package: Package) -> Result<&Asset> {
        let info = self.info(package)?;
        ensure!(
            info.available && info.latest == requested,
            "版本已变化，请重新检查更新"
        );
        self.package(requested, package)
    }
}

fn system_command(tool: &str) -> Result<Command> {
    let system = PathBuf::from(env::var_os("SystemRoot").context("找不到 Windows 系统目录")?)
        .join("System32");
    let mut cmd = Command::new(system.join(tool));
    cmd.current_dir(system)
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Ok(cmd)
}

fn fetch(url: &str, limit: u64, timeout: &str) -> Result<Vec<u8>> {
    // Disable user curl configuration and restrict redirects to HTTPS.
    let mut child = system_command("curl.exe")?
        .args([
            "-q",
            "--proto",
            "=https",
            "-fsSL",
            "--max-redirs",
            if url == LATEST { "0" } else { "5" },
            "--connect-timeout",
            "10",
            "--max-time",
            timeout,
            "--max-filesize",
            &limit.to_string(),
            "--user-agent",
            concat!("mini-remote/", env!("CARGO_PKG_VERSION")),
            url,
        ])
        .spawn()
        .context("无法启动 Windows 自带的 curl.exe")?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut bytes);
    let status = child.wait()?;
    ensure!(
        read.is_ok() && status.success() && bytes.len() as u64 <= limit,
        "无法从 GitHub 获取更新，请检查网络或稍后重试"
    );
    Ok(bytes)
}

fn latest_release() -> Result<Release> {
    serde_json::from_slice(&fetch(LATEST, 1024 * 1024, "20")?).context("GitHub 返回的版本信息无效")
}

const INVENTORY: &str = "licenses/mini-remote-files.txt";
type Files = std::collections::BTreeMap<String, String>;

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn verify(asset: &Asset, bytes: &[u8]) -> Result<String> {
    let hash = sha256(bytes);
    ensure!(
        asset.size == bytes.len() as u64
            && asset.digest.as_deref() == Some(&format!("sha256:{hash}")),
        "更新包 SHA-256 校验失败"
    );
    Ok(hash)
}

// Use the same Win32-safe relative names for new files and retired files.
// In particular, do not let a previous local inventory name an outside path.
fn relative(name: &str) -> Result<()> {
    for part in name.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap()
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n));
        ensure!(
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !device
                && !part.to_ascii_lowercase().starts_with(".mini-update-")
                && !part
                    .chars()
                    .any(|c| c.is_control() || "\\:*?\"<>|".contains(c)),
            "更新文件路径无效"
        );
    }
    Ok(())
}

fn inventory(bytes: &[u8], version: &str) -> Result<Files> {
    let mut lines = std::str::from_utf8(bytes)?.lines();
    ensure!(
        lines.next() == Some(format!("# mini-remote {version} windows-x64").as_str()),
        "更新清单版本不符"
    );
    let mut files = Files::new();
    let mut seen = std::collections::BTreeSet::new();
    for line in lines {
        let (hash, path) = line.split_once("  ").context("更新清单无效")?;
        relative(path)?;
        ensure!(
            hash.len() == 64
                && hash.bytes().all(|c| c.is_ascii_hexdigit())
                && !path.eq_ignore_ascii_case(INVENTORY)
                && seen.insert(path.to_lowercase()),
            "更新清单无效或存在重名"
        );
        files.insert(path.to_owned(), hash.to_ascii_lowercase());
    }
    ensure!(files.contains_key(EXE), "更新清单缺少主程序");
    Ok(files)
}

fn extract(bytes: &[u8], dir: &Path, version: &str) -> Result<Files> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut remaining = 128 * 1024 * 1024u64;
    let mut files = Files::new();
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        let name = file.name()?.replace('\\', "/");
        let name = if file.is_dir() {
            name.strip_suffix('/').context("无效目录")?
        } else {
            &name
        };
        relative(name)?;
        ensure!(!file.is_symlink(), "更新包不能包含符号链接");
        if file.is_dir() {
            continue;
        }
        let size = file.size();
        ensure!(
            file.is_file() && size <= remaining && (name != EXE || size > 0),
            "更新文件无效或解压总量超过限制"
        );
        remaining -= size;
        let path = dir.join(name);
        fs::create_dir_all(path.parent().context("更新路径无效")?)?;
        let mut target = fs::File::create_new(&path)?;
        ensure!(
            io::copy(&mut file.take(size + 1), &mut target)? == size,
            "解压长度不符"
        );
        if name != INVENTORY {
            files.insert(name.to_owned(), sha256(&fs::read(path)?));
        }
    }
    let manifest = fs::read(dir.join(INVENTORY)).context("更新包缺少文件清单")?;
    ensure!(
        files == inventory(&manifest, version)?,
        "文件内容与更新清单不符"
    );
    files.insert(INVENTORY.into(), sha256(&manifest));
    Ok(files)
}

#[derive(Serialize)]
struct Entry {
    path: String,
    hash: String,
    new: bool,
}
fn portable_plan(root: &Path, files: Files) -> Result<Vec<u8>> {
    // Missing or damaged baseline: update in place without pruning.
    let old = fs::read(root.join(INVENTORY))
        .ok()
        .and_then(|data| inventory(&data, CURRENT).ok());
    let has_baseline = old.is_some();
    let mut prior: std::collections::BTreeMap<_, _> = old
        .unwrap_or_default()
        .into_iter()
        .map(|(path, hash)| {
            (
                path.to_lowercase(),
                Entry {
                    path,
                    hash,
                    new: false,
                },
            )
        })
        .collect();
    let install: Vec<_> = files
        .into_iter()
        .map(|(path, hash)| {
            let known = prior.remove(&path.to_lowercase()).is_some();
            let new = has_baseline && !known && path != INVENTORY;
            Entry { path, hash, new }
        })
        .collect();
    let retire: Vec<_> = prior.into_values().collect();
    Ok(serde_json::to_vec(
        &serde_json::json!({"install":install,"retire":retire}),
    )?)
}

struct Prepared {
    version: String,
    package: Package,
    stage: tempfile::TempDir,
    digest: String,
}

static PENDING: std::sync::Mutex<Option<Prepared>> = std::sync::Mutex::new(None);

fn prepare(version: &str, package: Package) -> Result<Prepared> {
    ensure!(
        package == Package::current()?,
        "安装位置已变化，请重新检查更新"
    );
    let exe = env::current_exe()?;
    let dir = exe.parent().context("无法定位安装目录")?;
    ensure!(
        exe.file_name().is_some_and(|n| n == EXE),
        "请保留主程序原始文件名"
    );
    let stage = tempfile::Builder::new()
        .prefix(".mini-update-")
        .tempdir_in(dir)
        .context("程序目录不可写，请手动更新")?;
    let release = latest_release()?;
    let asset = release.confirmed_package(version, package)?;
    let url = format!("{DOWNLOAD}/{}/{}", release.tag_name, asset.name);
    let bytes = fetch(&url, asset.size, "180")?;
    let mut digest = verify(asset, &bytes)?;
    match package {
        Package::Setup => fs::write(stage.path().join("mini-remote-update.exe"), bytes)?,
        Package::Zip => {
            let files = extract(&bytes, &stage.path().join("payload"), version)
                .context("便携包清单校验或解压失败，请重新下载")?;
            let plan = portable_plan(dir, files)?;
            digest = sha256(&plan);
            fs::write(stage.path().join("plan.json"), plan)?;
        }
    }
    Ok(Prepared {
        version: version.to_owned(),
        package,
        stage,
        digest,
    })
}
fn install(version: &str, app: tauri::AppHandle) -> Result<()> {
    let prepared = PENDING
        .lock()
        .map_err(|_| anyhow::anyhow!("无法读取更新状态"))?
        .take()
        .context("请重新下载更新")?;
    ensure!(
        prepared.version == version && prepared.package == Package::current()?,
        "版本或安装位置已变化，请重新检查更新"
    );
    // Reserve the same slot as incoming invitations and outgoing connections.
    let session = super::SESSION
        .try_lock()
        .map_err(|_| anyhow::anyhow!("正在更新或启动会话"))?;
    ensure!(session.idle(), "请先结束配对或会话");
    // Pass paths as data, never interpolate them into the script.
    let script = include_str!("update.ps1")
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let mut helper = system_command(r"WindowsPowerShell\v1.0\powershell.exe")?
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &BASE64_STANDARD.encode(script),
        ])
        .env("MINI_STAGE", prepared.stage.path())
        .env(
            "MINI_KIND",
            match prepared.package {
                Package::Setup => "setup",
                Package::Zip => "zip",
            },
        )
        .env("MINI_VERSION", version)
        .env("MINI_DIGEST", &prepared.digest)
        .env("MINI_PID", std::process::id().to_string())
        .spawn()
        .context("无法启动 Windows PowerShell，请手动更新")?;
    let mut ready = String::new();
    BufReader::new(helper.stdout.take().unwrap()).read_line(&mut ready)?;
    ensure!(
        ready.trim() != "CONFLICT",
        "新版文件与当前目录中的自有文件重名，请移开冲突文件或解压到新目录"
    );
    ensure!(ready.trim() == "READY", "无法准备更新，请手动更新");
    let _ = prepared.stage.keep();
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn check_update() -> Result<Update, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let release = latest_release()?;
        let info = release.info(Package::current()?)?;
        if info.available {
            release.package(&info.latest, info.package)?;
        }
        Ok::<_, anyhow::Error>(info)
    })
    .await
    .map_err(|_| "检查更新时发生异常")?
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn prepare_update(version: String, package: Package) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let prepared = prepare(&version, package).map_err(|e| e.to_string())?;
        *PENDING.lock().map_err(|_| "无法保存更新状态")? = Some(prepared);
        Ok(())
    })
    .await
    .map_err(|_| "准备更新时发生异常")?
}

#[tauri::command]
pub fn discard_update() -> Result<(), String> {
    *PENDING.lock().map_err(|_| "无法清理更新")? = None;
    Ok(())
}

#[tauri::command]
pub async fn install_update(version: String, app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || install(&version, app))
        .await
        .map_err(|_| "安装更新时发生异常")?
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn asset(name: &str, bytes: &[u8]) -> Asset {
        Asset {
            name: name.into(),
            size: bytes.len() as u64,
            digest: Some(format!("sha256:{}", sha256(bytes))),
        }
    }

    #[test]
    fn only_install_confirmed_new_stable_release() {
        let zip = "mini-remote_99.10.0_windows-x64.zip";
        let setup = "mini-remote_99.10.0_windows-x64-setup.exe";
        let mut release = Release {
            tag_name: format!("v{CURRENT}"),
            draft: false,
            prerelease: false,
            assets: vec![asset(zip, b"zip")],
        };
        assert!(!release.info(Package::Setup).unwrap().available);
        assert!(release.confirmed_package(CURRENT, Package::Zip).is_err());
        for bad in ["v1.0", "v9.0.0-rc.1", "v1.0.0+build", "v2.0.0/../"] {
            release.tag_name = bad.into();
            assert!(release.info(Package::Zip).is_err());
        }
        release.tag_name = "v99.10.0".into();
        assert!(release
            .confirmed_package("99.10.0", Package::Setup)
            .is_err());
        release.assets.push(asset(setup, b"setup"));
        for (kind, name) in [(Package::Zip, zip), (Package::Setup, setup)] {
            let chosen = release.confirmed_package("99.10.0", kind).unwrap();
            assert_eq!(chosen.name, name);
            assert!(release.confirmed_package("99.9.0", kind).is_err());
            assert!(verify(chosen, b"bogus").is_err());
        }
        release.assets[1].digest = None;
        assert!(release
            .confirmed_package("99.10.0", Package::Setup)
            .is_err());
        release.prerelease = true;
        assert!(release.confirmed_package("99.10.0", Package::Zip).is_err());
    }

    fn manifest(version: &str, paths: &[&str]) -> String {
        let mut text = format!("# mini-remote {version} windows-x64\n");
        for name in paths {
            text.push_str(&format!("{}  {name}\n", sha256(b"data")));
        }
        text
    }
    fn archive(paths: &[&str], manifest: Option<&str>) -> Result<Vec<u8>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for name in paths {
            zip.start_file(*name, SimpleFileOptions::default())?;
            zip.write_all(b"data")?;
        }
        if let Some(text) = manifest {
            zip.start_file(INVENTORY, SimpleFileOptions::default())?;
            zip.write_all(text.as_bytes())?;
        }
        Ok(zip.finish()?.into_inner())
    }

    #[test]
    fn portable_supports_new_components_and_checks_each_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let paths = [
            EXE,
            "mrctl.exe",
            "datachannel.dll",
            "plugins/新组件/tool.exe",
            "licenses/example.txt",
        ];
        let text = manifest(CURRENT, &paths);
        let bytes = archive(&paths, Some(&text))?;
        let files = extract(&bytes, &root.path().join("good"), CURRENT)?;
        assert_eq!(files.len(), paths.len() + 1);
        assert_eq!(fs::read(root.path().join("good").join(paths[3]))?, b"data");
        for invalid in [
            None,
            Some(manifest("0.1.0", &paths)),
            Some(manifest(CURRENT, &paths[..3])),
            Some(text.replace(&sha256(b"data"), &sha256(b"changed"))),
            Some(format!("{text}{}  extra.txt\n", sha256(b"data"))),
        ] {
            let zip = archive(&paths, invalid.as_deref())?;
            assert!(extract(&zip, tempfile::tempdir()?.path(), CURRENT).is_err());
        }
        Ok(())
    }

    #[test]
    fn portable_rejects_unsafe_or_ambiguous_names() {
        for bad in [
            "../other.dll",
            "licenses/../x.txt",
            "x//a",
            "/absolute",
            r"\\server\share",
            "C:/bad",
            "file:stream",
            "a./b",
            "aux.txt",
            "lpt1",
            "NUL ",
            ".mini-update-x/test",
        ] {
            assert!(
                inventory(manifest(CURRENT, &[EXE, bad]).as_bytes(), CURRENT).is_err(),
                "{bad}"
            );
        }
        assert!(inventory(
            manifest(CURRENT, &[EXE, "file", "FILE"]).as_bytes(),
            CURRENT
        )
        .is_err());
    }

    #[test]
    fn only_a_valid_previous_inventory_can_retire_files() -> Result<()> {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("licenses"))?;
        let current = inventory(manifest(CURRENT, &[EXE, "added.dll"]).as_bytes(), CURRENT)?;
        let plan = || -> Result<serde_json::Value> {
            Ok(serde_json::from_slice(&portable_plan(
                root.path(),
                current.clone(),
            )?)?)
        };
        assert_eq!(plan()?["retire"], serde_json::json!([]));
        fs::write(
            root.path().join(INVENTORY),
            manifest(CURRENT, &[EXE, "gone.dll"]),
        )?;
        let valid = plan()?;
        assert_eq!(valid["retire"][0]["path"], "gone.dll");
        assert_eq!(valid["retire"][0]["hash"], sha256(b"data"));
        assert_eq!(valid["install"][0]["new"], true);
        fs::write(
            root.path().join(INVENTORY),
            manifest(CURRENT, &[EXE, "../escape"]),
        )?;
        assert_eq!(plan()?["retire"], serde_json::json!([]));
        Ok(())
    }

    #[test]
    fn built_portable_archive_matches_inventory() -> Result<()> {
        let Some(zip) = env::var_os("MINI_TEST_ZIP") else {
            return Ok(());
        };
        let stage = tempfile::tempdir()?;
        let files = extract(&fs::read(zip)?, stage.path(), CURRENT)?;
        assert!(files.contains_key("mrctl.exe") && files.contains_key("datachannel.dll"));
        Ok(())
    }
}
