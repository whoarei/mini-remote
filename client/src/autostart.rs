//! One login entry per Windows user. The installed copy takes precedence.
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};
use winreg::{enums::KEY_SET_VALUE, types::FromRegValue, HKCU};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\mini-remote";
const SETTINGS: &str = r"Software\mini-remote";
const NAME: &str = "mini-remote";

fn read<T: FromRegValue>(key: &str, name: &str) -> io::Result<Option<T>> {
    match HKCU.open_subkey(key).and_then(|k| k.get_value(name)) {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn login_command(current: &Path, installed: Option<&Path>) -> (OsString, bool) {
    let is_installed =
        installed.is_some_and(|exe| exe.as_os_str().eq_ignore_ascii_case(current.as_os_str()));
    let mut command = OsString::from("\"");
    command.push(installed.unwrap_or(current));
    command.push("\" --tray");
    (command, is_installed)
}

fn target() -> io::Result<(OsString, bool)> {
    let installed = read::<OsString>(UNINSTALL, "InstallLocation")?
        .map(|dir| PathBuf::from(dir).join("mini-remote.exe"))
        .filter(|exe| exe.is_absolute() && exe.is_file());
    Ok(login_command(
        &std::env::current_exe()?,
        installed.as_deref(),
    ))
}

// Use the same per-user installation identity for updates and autostart.
// A portable executable can run alongside a registered installation.
pub fn is_installed() -> io::Result<bool> {
    target().map(|(_, installed)| installed)
}

fn write_run(command: Option<&OsString>) -> io::Result<()> {
    let (key, _) = HKCU.create_subkey_with_flags(RUN, KEY_SET_VALUE)?;
    match command {
        Some(value) => key.set_value(NAME, value),
        None => key.delete_value(NAME),
    }
}

fn error(e: io::Error) -> String {
    format!("无法设置登录自启动，请检查当前用户的注册表权限。{e}")
}

pub fn enabled() -> bool {
    matches!((target(), read::<OsString>(RUN, NAME)),
        (Ok((command, _)), Ok(Some(value))) if value.eq_ignore_ascii_case(&command))
}

pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let (command, _) = target().map_err(error)?;
    let previous = read::<OsString>(RUN, NAME).map_err(error)?;
    let desired = enabled.then_some(&command);
    let (settings, _) = HKCU
        .create_subkey_with_flags(SETTINGS, KEY_SET_VALUE)
        .map_err(error)?;
    if previous.as_ref() != desired {
        write_run(desired).map_err(error)?;
    }
    if let Err(e) = settings.set_value("AutoStart", &u32::from(enabled)) {
        if previous.as_ref() != desired {
            let _ = write_run(previous.as_ref());
        }
        return Err(error(e));
    }
    Ok(())
}

pub fn initialize() -> Result<(), String> {
    // A ZIP update from an older installer bypasses the new install script.
    // Merely launching a portable copy must never change the login entry.
    let (command, is_installed) = target().map_err(error)?;
    if is_installed
        && read::<u32>(SETTINGS, "AutoStart").map_err(error)? != Some(0)
        && read::<OsString>(RUN, NAME).map_err(error)?.as_ref() != Some(&command)
    {
        write_run(Some(&command)).map_err(error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_never_claims_an_installation_on_launch() {
        let portable = Path::new(r"D:\Tools\mini-remote.exe");
        let installed = Path::new(r"C:\Users\测试 User\mini-remote.exe");
        let (command, automatic) = login_command(portable, None);
        assert_eq!(command, r#""D:\Tools\mini-remote.exe" --tray"#);
        assert!(!automatic);
        let (target, automatic) = login_command(portable, Some(installed));
        assert_eq!(target, r#""C:\Users\测试 User\mini-remote.exe" --tray"#);
        assert!(!automatic);
        assert_eq!(login_command(installed, Some(installed)), (target, true));
    }
}
