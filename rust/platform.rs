use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(target_os = "linux")]
use anyhow::Context;
use anyhow::{Result, ensure};
#[cfg(not(windows))]
use std::process::Command;

use crate::{
    model::{Product, Receipt},
    paths,
    transaction::{Integrations, read_receipt},
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{relocate_maintenance, wait_for_parent};

#[derive(Clone, Copy)]
pub struct System;

pub const HOST: &str = if cfg!(windows) {
    "DivineLabs.Installer.exe"
} else {
    "DivineLabs.Installer"
};

pub fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map_or_else(std::env::temp_dir, PathBuf::from)
}

#[cfg(target_os = "linux")]
fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|directory| directory.is_absolute())
        .unwrap_or_else(|| home().join(".local/share"))
}

pub fn default_directory(product: &Product) -> Result<PathBuf> {
    product.validate()?;
    #[cfg(windows)]
    let base = windows::local_app_data()?.join("Programs");
    #[cfg(target_os = "macos")]
    let base = home().join("Applications");
    #[cfg(target_os = "linux")]
    let base = data_home();
    Ok(base.join(&product.publisher).join(product.folder_name()))
}

pub fn installations(product: &Product) -> Vec<(PathBuf, String)> {
    let Ok(default) = default_directory(product) else {
        return Vec::new();
    };
    let mut candidates = vec![default.clone()];
    if let Some(parent) = default
        .parent()
        .filter(|parent| paths::no_links(parent).is_ok())
    {
        candidates.extend(
            fs::read_dir(parent)
                .into_iter()
                .flatten()
                .flatten()
                .take(200)
                .map(|child| child.path()),
        );
    }
    #[cfg(windows)]
    if let Some(path) = windows::registered_directory(&product.id) {
        candidates.push(path);
    }
    candidates.sort();
    candidates.dedup_by(|left, right| paths::same_host(left, right));
    candidates
        .into_iter()
        .filter_map(|path| {
            let receipt = read_receipt(&path).ok().flatten()?;
            (receipt.product_id == product.id).then_some((path, receipt.version))
        })
        .collect()
}

pub fn launch(root: &Path, entry_point: &str) -> Result<()> {
    let file = paths::inside(root, entry_point)?;
    paths::no_links(&file)?;
    ensure!(file.is_file(), "Application executable is missing");
    #[cfg(windows)]
    return windows::shell_open(file.as_os_str(), Some(root));
    #[cfg(not(windows))]
    {
        Command::new(file).current_dir(root).spawn()?;
        Ok(())
    }
}

pub fn open_link(url: &str) -> Result<()> {
    let parsed = url::Url::parse(url)?;
    ensure!(
        matches!(parsed.scheme(), "http" | "https"),
        "Unsupported link"
    );
    #[cfg(windows)]
    return windows::shell_open(std::ffi::OsStr::new(parsed.as_str()), None);
    #[cfg(not(windows))]
    {
        Command::new(if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        })
        .arg(parsed.as_str())
        .spawn()?;
        Ok(())
    }
}

impl Integrations for System {
    fn register(&self, root: &Path, receipt: &Receipt) -> Result<()> {
        #[cfg(windows)]
        return windows::register(root, receipt);
        #[cfg(target_os = "linux")]
        return linux_integrations(root, receipt, true);
        #[cfg(target_os = "macos")]
        {
            let _ = (root, receipt);
            Ok(())
        }
    }

    fn unregister(&self, root: &Path, receipt: &Receipt) -> Result<()> {
        #[cfg(windows)]
        return windows::unregister(root, receipt);
        #[cfg(target_os = "linux")]
        return linux_integrations(root, receipt, false);
        #[cfg(target_os = "macos")]
        {
            let _ = (root, receipt);
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_integrations(root: &Path, receipt: &Receipt, register: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fn desktop_value(path: &Path) -> String {
        path.to_string_lossy()
            .replace('\\', "\\\\")
            .replace('\r', "\\r")
            .replace('\n', "\\n")
    }

    fn exec(path: &Path) -> String {
        let value = path.to_string_lossy();
        let value = value
            .replace('\\', "\\\\\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace(char::from(96), "\\\x60")
            .replace('%', "%%");
        format!("\"{value}\"")
    }

    let target = paths::inside(root, &receipt.entry_point)?;
    let host = root.join(paths::RUNTIME).join(HOST);
    let marker = format!("X-DivineLabs-InstallPath={}\n", desktop_value(root));
    let mut body = format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nPath={}\nTerminal=false\nCategories=Utility;\nX-DivineLabs-Product={}\n{marker}",
        receipt.product.name,
        exec(&target),
        desktop_value(root),
        receipt.product_id,
    );
    if host.is_file() {
        body.push_str(&format!("Actions=Uninstall;\n\n[Desktop Action Uninstall]\nName=Uninstall\nExec={} --uninstall --dir {}\n", exec(&host), exec(root)));
    }
    let desktop = home().join("Desktop");
    for (directory, enabled, executable) in [
        (
            data_home().join("applications"),
            receipt.menu_shortcut,
            false,
        ),
        (
            desktop.clone(),
            receipt.desktop_shortcut && desktop.is_dir(),
            true,
        ),
    ] {
        let path = directory.join(format!("{}.desktop", receipt.product_id));
        paths::no_links(&path)?;
        if path.exists() {
            if !fs::read_to_string(&path)?.contains(&marker) {
                ensure!(
                    !register || !enabled,
                    "Shortcut belongs to another installation"
                );
                continue;
            }
            if !register {
                fs::remove_file(&path)?;
                continue;
            }
        }
        if register && enabled {
            fs::create_dir_all(&directory)?;
            let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
            std::io::Write::write_all(&mut temporary, body.as_bytes())?;
            if executable {
                temporary
                    .as_file()
                    .set_permissions(fs::Permissions::from_mode(0o700))?;
            }
            temporary.persist(path).context("Write desktop shortcut")?;
        }
    }
    Ok(())
}
