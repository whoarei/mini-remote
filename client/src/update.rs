//! User-initiated updates from the stable GitHub release. Neither the WebView
//! nor the API supplies a URL, local path or command to execute.
use anyhow::{ensure, Context, Result};
use base64::prelude::*;
use mini_core::telemetry::upgrade;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Cursor, Read},
    net::Ipv4Addr,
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
// This only confirms application startup. The broker independently checks
// service ownership, binaries, console agent and listener before and at commit.
fn startup_condition(service: &str, enabled: bool, protocol: i32) -> (bool, &'static str) {
    match service {
        "absent" | "residual" => (true, "no_service"),
        "ready" if !enabled => (true, "access_disabled"),
        "ready" if protocol == 2 => (true, "rdp_registration_deferred"),
        "ready" => (false, "await_registration"),
        _ => (false, "service_unavailable"),
    }
}

pub fn confirm_start(registered: bool) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static CONFIRMED: AtomicBool = AtomicBool::new(false);
    if CONFIRMED.load(Ordering::Acquire) {
        return;
    }
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("--upgrade-check") {
        return;
    }
    let Some(token) = args
        .next()
        .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    else {
        return;
    };
    if !registered {
        let Ok(state) = super::host_access::access_status() else {
            upgrade("upgrade_check", "desktop", "access_unreadable", None);
            return;
        };
        let protocol = state["session_protocol"].as_i64().unwrap_or(-1) as i32;
        let (ready, reason) = startup_condition(
            state["service"].as_str().unwrap_or("unknown"),
            state["enabled"].as_bool().unwrap_or(true),
            protocol,
        );
        upgrade("upgrade_check", "desktop", reason, Some(protocol));
        if !ready {
            return;
        }
    }
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    extern "system" {
        fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> HANDLE;
        fn SetEvent(event: HANDLE) -> i32;
    }
    let name: Vec<_> = format!("Local\\mini-remote-{token}-desktop\0")
        .encode_utf16()
        .collect();
    unsafe {
        let event = OpenEventW(2, 0, name.as_ptr());
        if !event.is_null() {
            if SetEvent(event) != 0 {
                CONFIRMED.store(true, Ordering::Release);
                let reason = if registered { "registered" } else { "started" };
                upgrade("upgrade_check", "desktop", reason, None);
            }
            CloseHandle(event);
        }
    }
}

struct Armed {
    prepared: Prepared,
    helper: std::process::Child,
}
static ARMED: std::sync::Mutex<Option<Armed>> = std::sync::Mutex::new(None);

// A different user EXE is diagnostic only. The elevated broker validates
// the service against its own registration and checks the live listener.
fn version_issue(ip: Option<&str>, addresses: &[Ipv4Addr]) -> &'static str {
    if ip
        .and_then(|s| s.parse().ok())
        .is_some_and(|addr| !addresses.is_empty() && !addresses.contains(&addr))
    {
        "service_version_ip_mismatch"
    } else {
        "service_version_differs"
    }
}

fn note_registration(state: &str) {
    if state == "outdated" {
        let (_, ip) = super::session_service::provisioned(None);
        let reason = version_issue(ip.as_deref(), &mini_core::desktop::local().addresses);
        upgrade("upgrade_check", "service_preflight", reason, None);
    }
}

fn service_failure(reason: &str) -> anyhow::Error {
    let detail = match reason {
        "uac_cancelled" => "已取消管理员授权",
        "authorization_failed" => "无法启动管理员授权，请检查 Windows 权限",
        "uac_account_mismatch" => "请用当前 Windows 账户确认管理员授权",
        "upgrade_busy" => "无法取得升级锁，请等待其他升级任务结束后重试",
        "service_unavailable" => "无法读取远控服务配置或文件，请检查 MiniRemoteSession 和 MiniRemoteAccess 的安装状态和权限",
        "service_path_mismatch" => "远控服务启动路径异常，请核对服务安装位置",
        "service_owner_mismatch" => "远控服务由其他 Windows 账户管理，请切换到安装服务的账户升级",
        "service_digest_mismatch" => "远控服务的文件与服务登记不一致或登记已变更。请确认没有其他安装任务，保留备用连接后检查服务文件",
        "service_version_unreadable" => "无法核对服务或安装包的版本，请检查服务文件并重新下载官方安装包",
        "service_newer" => "已安装的远控服务比更新包更新。请使用与服务同版或更高版本的安装包",
        "service_stopped" => "远控服务未运行，请检查 Windows 服务 MiniRemoteSession 和 MiniRemoteAccess",
        "listener_missing" => "访问服务未监听 TCP 47321，请检查端口占用，并确认服务保存的 IP 仍在本机。若网卡或组网连接已断开，请先恢复原地址再重试",
        "service_stage_failed" => "无法暂存远控服务文件，请检查系统盘空间和服务目录权限",
        "service_payload_failed" | "invalid_payload" => "无法准备或校验远控服务文件，请重新下载安装包",
        "service_timeout" => "等待远控服务预检超时，请检查服务状态后重试",
        _ => r"远控服务预检失败，请查看 %LOCALAPPDATA%\mini-remote\logs\upgrade.jsonl",
    };
    anyhow::anyhow!("{detail}。未开始安装")
}

fn launch(prepared: Prepared, manual: bool) -> Result<Armed> {
    use std::io::Write;
    // Load the embedded script from a private pipe to stay below CreateProcess'
    // command line limit. No filename or user input is interpolated as code.
    let pid = if manual { 0 } else { std::process::id() };
    let kind = if prepared.package == Package::Setup {
        "setup"
    } else {
        "zip"
    };
    let loader = "& ([scriptblock]::Create([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String([Console]::ReadLine()))))";
    let mut helper = system_command(r"WindowsPowerShell\v1.0\powershell.exe")?
        .args(["-NoProfile", "-NonInteractive", "-Command", loader])
        .env("MINI_STAGE", prepared.stage.path())
        .env("MINI_KIND", kind)
        .env("MINI_VERSION", &prepared.version)
        .env("MINI_DIGEST", &prepared.digest)
        .env("MINI_PID", pid.to_string())
        .stdin(Stdio::piped())
        .spawn()
        .inspect_err(|e| {
            upgrade(
                "upgrade_failed",
                "helper",
                "launch_failed",
                e.raw_os_error(),
            )
        })
        .context("无法启动 Windows PowerShell，请手动更新")?;
    writeln!(
        helper.stdin.as_mut().unwrap(),
        "{}",
        BASE64_STANDARD.encode(include_bytes!("update.ps1"))
    )?;
    let mut ready = String::new();
    BufReader::new(helper.stdout.take().unwrap()).read_line(&mut ready)?;
    let reply = ready.trim();
    if let Some(reason) = reply.strip_prefix("DENIED ") {
        return Err(service_failure(reason));
    }
    match reply {
        "READY" => Ok(Armed { prepared, helper }),
        "CONFLICT" => {
            anyhow::bail!("新版文件与当前目录中的自有文件重名，请移开冲突文件或解压到新目录")
        }
        "BUSY" => anyhow::bail!("请先结束正在运行的 mrctl 或卸载程序并检查目录权限"),
        _ => anyhow::bail!("无法准备更新，请检查安装包、占用情况和目录权限"),
    }
}

impl Armed {
    fn commit(mut self) -> Result<std::process::Child> {
        use std::io::Write;
        ensure!(self.helper.try_wait()?.is_none(), "安装助手已退出");
        writeln!(self.helper.stdin.take().unwrap(), "INSTALL")?;
        let _ = self.prepared.stage.keep();
        Ok(self.helper)
    }
}

// The interactive installer runs this copy from its own temporary directory.
// Keep the old tray running through UAC, then let the user quit it normally.
pub fn manual() -> Result<()> {
    let mut args = env::args_os().skip(2);
    let setup = PathBuf::from(args.next().context("缺少安装包")?);
    let root = PathBuf::from(args.next().context("缺少安装目录")?);
    // Setup runs a temporary copy of the NEW app. Compare the installed
    // executable with the service, never the temporary process's digest.
    note_registration(super::session_service::status_for_file(&root.join(EXE))?);
    let stage = tempfile::Builder::new()
        .prefix(".mini-update-")
        .tempdir_in(&root)?;
    let copy = stage.path().join("mini-remote-update.exe");
    fs::copy(setup, &copy)?;
    let armed = launch(
        Prepared {
            version: CURRENT.into(),
            package: Package::Setup,
            stage,
            digest: sha256(&fs::read(copy)?),
        },
        true,
    )?;
    if !super::tray::message("准备完成。选「是」后请在 90 秒内从托盘退出旧版 mini-remote。连接可能中断，助手将继续安装并重启。若已退出则直接安装。现在继续吗？", true) {
        return Ok(());
    }
    ensure!(
        armed.commit()?.wait()?.success(),
        r"未完成升级，请检查旧程序是否已退出及远控服务状态。升级日志位于 %LOCALAPPDATA%\mini-remote\logs\upgrade.jsonl"
    );
    Ok(())
}

#[tauri::command]
pub async fn authorize_update(version: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || -> Result<()> {
        let prepared = PENDING.lock().unwrap().take().context("请重新下载更新")?;
        ensure!(
            prepared.version == version && prepared.package == Package::current()?,
            "版本或安装位置已变化，请重新检查更新"
        );
        let mut armed = ARMED.try_lock().map_err(|_| anyhow::anyhow!("正在授权"))?;
        ensure!(armed.is_none(), "已有安装助手");
        *armed = Some(launch(prepared, false)?);
        Ok(())
    })
    .await
    .map_err(|_| "安装助手启动失败")?
    .map_err(|e| e.to_string())
}

fn install(version: &str, app: tauri::AppHandle) -> Result<()> {
    let armed = ARMED.lock().unwrap().take().context("请重新授权")?;
    ensure!(
        armed.prepared.version == version && armed.prepared.package == Package::current()?,
        "版本或安装位置已变化，请重新检查更新"
    );
    let session = super::SESSION
        .try_lock()
        .map_err(|_| anyhow::anyhow!("正在更新或启动会话"))?;
    ensure!(session.idle(), "请先结束会话");
    let _helper = armed.commit()?;
    super::EXITING.store(true, std::sync::atomic::Ordering::SeqCst);
    drop(session);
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
        note_registration(super::session_service::status());
        upgrade("upgrade_phase", "download", "started", None);
        let prepared = prepare(&version, package).map_err(|e| {
            upgrade("upgrade_failed", "download", "prepare_failed", None);
            e.to_string()
        })?;
        *PENDING.lock().map_err(|_| "无法保存更新状态")? = Some(prepared);
        Ok(())
    })
    .await
    .map_err(|_| "准备更新时发生异常")?
}

#[tauri::command]
pub fn discard_update() -> Result<(), String> {
    ARMED.try_lock().map_err(|_| "正在准备安装")?.take();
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
    fn a_different_app_is_a_diagnostic_not_an_install_refusal() {
        let local = [Ipv4Addr::new(192, 168, 1, 7)];
        let saved = "192.168.1.8";
        let problem = version_issue(Some(saved), &local);
        assert_eq!(problem, "service_version_ip_mismatch");
        for ip in [None, Some(""), Some("invalid"), Some("192.168.1.7")] {
            assert_eq!(version_issue(ip, &local), "service_version_differs");
        }
        assert_eq!(version_issue(Some(saved), &[]), "service_version_differs");
    }

    #[test]
    fn service_refusals_are_actionable_and_do_not_echo_helper_output() {
        for (reason, hint) in [
            ("service_owner_mismatch", "安装服务的账户"),
            ("uac_account_mismatch", "当前 Windows 账户"),
            ("uac_cancelled", "已取消"),
            ("service_stopped", "MiniRemoteAccess"),
            ("service_digest_mismatch", "文件与服务登记不一致"),
            ("service_version_unreadable", "无法核对"),
            ("service_newer", "同版或更高版本"),
            ("listener_missing", "47321"),
            ("preflight_failed", "upgrade.jsonl"),
            ("unexpected private text", "upgrade.jsonl"),
        ] {
            let message = service_failure(reason).to_string();
            assert!(message.contains(hint) && message.contains("未开始安装"));
            assert!(!message.contains(reason));
        }
    }

    #[test]
    fn rdp_defers_only_registration_not_service_validation() {
        assert_eq!(
            startup_condition("ready", true, 2),
            (true, "rdp_registration_deferred")
        );
        for protocol in [0, -1, 1] {
            assert_eq!(
                startup_condition("ready", true, protocol),
                (false, "await_registration")
            );
        }
        for bad in ["stopped", "other_user", "outdated", "incomplete", "unknown"] {
            assert_eq!(
                startup_condition(bad, true, 2),
                (false, "service_unavailable")
            );
        }
        assert_eq!(
            startup_condition("ready", false, 0),
            (true, "access_disabled")
        );
        assert_eq!(startup_condition("absent", true, 0), (true, "no_service"));
        assert_eq!(startup_condition("residual", true, 0), (true, "no_service"));
    }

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
