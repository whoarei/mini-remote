//! User-initiated updates from the stable GitHub release. Neither the WebView
//! nor the API supplies a URL, local path or command to execute.
use anyhow::{ensure, Context, Result};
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
const MAX_ZIP: u64 = 64 * 1024 * 1024;
const EXE: &str = "mini-remote.exe";
const CLI: &str = "mrctl.exe";
const DLL: &str = "datachannel.dll";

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
}

impl Release {
    fn info(&self) -> Result<Update> {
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
        })
    }

    fn package(&self, version: &str) -> Result<&Asset> {
        let name = format!("mini-remote_{version}_windows-x64.zip");
        self.assets
            .iter()
            .find(|asset| {
                asset.name == name
                    && (1..=MAX_ZIP).contains(&asset.size)
                    && asset
                        .digest
                        .as_deref()
                        .and_then(|s| s.strip_prefix("sha256:"))
                        .is_some_and(|hex| {
                            hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
                        })
            })
            .context("找不到有效的 Windows x64 更新包")
    }

    fn confirmed_package(&self, requested: &str) -> Result<&Asset> {
        let info = self.info()?;
        ensure!(
            info.available && info.latest == requested,
            "版本已变化，请重新检查更新"
        );
        self.package(requested)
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

fn extract(asset: &Asset, bytes: &[u8], dir: &Path) -> Result<()> {
    let digest = format!("sha256:{:x}", Sha256::digest(bytes));
    ensure!(
        asset.size == bytes.len() as u64 && asset.digest.as_ref() == Some(&digest),
        "更新包 SHA-256 校验失败"
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    fs::create_dir(dir.join("licenses"))?;
    let mut remaining = 128 * 1024 * 1024u64;
    for i in 0..archive.len() {
        let file = archive.by_index(i)?;
        let name = file.name()?;
        let name = name.as_ref();
        if name == "licenses/" {
            continue;
        }
        let license = name
            .strip_prefix("licenses/")
            .and_then(|n| n.strip_suffix(".txt"))
            .is_some_and(|stem| {
                !stem.is_empty()
                    && stem
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            });
        ensure!(file.is_file() && (matches!(name, EXE | CLI | DLL) || license));
        let size = file.size();
        ensure!(size > 0 && size <= remaining);
        remaining -= size;
        let mut target = fs::File::create_new(dir.join(name))?;
        ensure!(io::copy(&mut file.take(size + 1), &mut target)? == size);
    }
    ensure!([EXE, CLI, DLL].iter().all(|file| dir.join(file).is_file()));
    Ok(())
}

// Only the backend owns the verified directory. Dropping it cancels the update.
static PENDING: std::sync::Mutex<Option<(String, tempfile::TempDir)>> = std::sync::Mutex::new(None);

fn prepare(version: &str) -> Result<tempfile::TempDir> {
    let exe = env::current_exe()?;
    let dir = exe.parent().context("无法定位安装目录")?;
    ensure!(
        exe.file_name().is_some_and(|n| n == EXE) && dir.join(DLL).is_file(),
        "请使用完整的 Windows 便携包，保留原始文件名"
    );
    let stage = tempfile::Builder::new()
        .prefix(".mini-update-")
        .tempdir_in(dir)
        .context("安装目录不可写，请手动更新")?;
    let release = latest_release()?;
    let asset = release.confirmed_package(version)?;
    let url = format!("{DOWNLOAD}/{}/{}", release.tag_name, asset.name);
    let bytes = fetch(&url, asset.size, "180")?;
    extract(asset, &bytes, stage.path()).context("更新包校验或解压失败，请重新下载")?;
    Ok(stage)
}

fn install(version: &str, app: tauri::AppHandle) -> Result<()> {
    let (prepared, stage) = PENDING
        .lock()
        .map_err(|_| anyhow::anyhow!("无法读取更新状态"))?
        .take()
        .context("请重新下载更新")?;
    ensure!(prepared == version, "版本已变化，请重新检查更新");
    // Reserve the same slot as incoming invitations and outgoing connections.
    let session = super::SESSION
        .try_lock()
        .map_err(|_| anyhow::anyhow!("正在更新或启动会话"))?;
    ensure!(session.is_none(), "请先结束配对或会话");
    // Pass paths as data, never interpolate them into the script.
    let mut helper = system_command(r"WindowsPowerShell\v1.0\powershell.exe")?
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("update.ps1"),
        ])
        .env("MINI_STAGE", stage.path())
        .env("MINI_PID", std::process::id().to_string())
        .spawn()
        .context("无法启动 Windows PowerShell，请手动更新")?;
    let mut ready = String::new();
    BufReader::new(helper.stdout.take().unwrap()).read_line(&mut ready)?;
    ensure!(ready.trim() == "READY", "无法准备更新，请手动更新");
    let _ = stage.keep();
    app.exit(0);
    Ok(())
}

#[tauri::command]
pub async fn check_update() -> Result<Update, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let release = latest_release()?;
        let info = release.info()?;
        if info.available {
            release.package(&info.latest)?;
        }
        Ok::<_, anyhow::Error>(info)
    })
    .await
    .map_err(|_| "检查更新时发生异常")?
    .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn prepare_update(version: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let stage = prepare(&version).map_err(|e| e.to_string())?;
        *PENDING.lock().map_err(|_| "无法保存更新状态")? = Some((version, stage));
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

    #[test]
    fn only_install_confirmed_new_stable_release() {
        let mut release = Release {
            tag_name: format!("v{CURRENT}"),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: "mini-remote_99.10.0_windows-x64.zip".into(),
                size: 1234,
                digest: Some(format!("sha256:{}", "0".repeat(64))),
            }],
        };
        assert!(!release.info().unwrap().available);
        assert!(release.confirmed_package(CURRENT).is_err());
        for bad in ["v1.0", "v9.0.0-rc.1", "v1.0.0+build", "v2.0.0/../"] {
            release.tag_name = bad.into();
            assert!(release.info().is_err());
        }
        release.tag_name = "v99.10.0".into();
        assert!(release.confirmed_package("99.10.0").is_ok());
        assert!(release.confirmed_package("99.9.0").is_err());
        release.prerelease = true;
        assert!(release.confirmed_package("99.10.0").is_err());
    }

    #[test]
    fn verify_hash_and_allow_only_packaged_files() -> Result<()> {
        for extra in [
            "licenses/lib.txt",
            "../other.dll",
            "licenses/../x.txt",
            "x.exe",
        ] {
            let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
            for file in [EXE, CLI, DLL, extra] {
                zip.start_file(file, SimpleFileOptions::default())?;
                zip.write_all(b"content")?;
            }
            let bytes = zip.finish()?.into_inner();
            let mut asset = Asset {
                name: String::new(),
                size: bytes.len() as u64,
                digest: Some(format!("sha256:{:x}", Sha256::digest(&bytes))),
            };
            let stage = tempfile::tempdir()?;
            let extracted = extract(&asset, &bytes, stage.path());
            if extra == "licenses/lib.txt" {
                extracted?;
                assert_eq!(fs::read(stage.path().join(EXE))?, b"content");
                assert_eq!(fs::read(stage.path().join(CLI))?, b"content");
                asset.digest = None;
                assert!(extract(&asset, &bytes, tempfile::tempdir()?.path()).is_err());
            } else {
                assert!(extracted.is_err());
            }
        }
        Ok(())
    }
}
