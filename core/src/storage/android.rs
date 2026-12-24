//! Set once, before starting any workers. The wrapping key stays in Android Keystore.
use super::*;
use std::sync::OnceLock;

static APP: OnceLock<(PathBuf, [u8; 32])> = OnceLock::new();

pub fn install(dir: PathBuf, key: [u8; 32]) -> Result<()> {
    ensure!(dir.is_absolute() && dir.is_dir());
    let (root, saved) = APP.get_or_init(|| (dir.clone(), key));
    ensure!(root == &dir && saved == &key, "应用身份不匹配");
    Ok(())
}
pub(crate) fn root() -> Result<PathBuf> {
    Ok(APP.get().context("应用未初始化")?.0.clone())
}
pub(crate) fn protect(domain: &[u8], value: &[u8], save: bool) -> Result<Vec<u8>> {
    let key = &APP.get().context("应用未初始化")?.1;
    if save {
        crypto::seal(key, domain, value)
    } else {
        crypto::unseal(key, domain, value)
    }
}
