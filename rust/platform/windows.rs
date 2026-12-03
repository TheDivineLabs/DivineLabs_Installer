use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, ensure};
use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IPersistFile, STGM_READ,
        },
        UI::{
            Shell::{
                FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, IShellLinkW,
                KF_FLAG_DEFAULT, SHGetKnownFolderPath, SLGP_RAWPATH, ShellExecuteW, ShellLink,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{GUID, PCWSTR},
};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

use super::HOST;
use crate::{
    model::Receipt,
    package::hash_file,
    paths::{self, RUNTIME},
};

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

fn known_folder(id: &GUID) -> Result<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None)?;
        let result = path.to_string();
        CoTaskMemFree(Some(path.0.cast()));
        Ok(PathBuf::from(result?))
    }
}

pub fn local_app_data() -> Result<PathBuf> {
    known_folder(&FOLDERID_LocalAppData)
}

fn registry() -> RegKey {
    RegKey::predef(HKEY_CURRENT_USER)
}

fn key(id: &str) -> String {
    format!(r"{UNINSTALL}\{id}")
}

pub fn registered_directory(id: &str) -> Option<PathBuf> {
    let value: String = registry()
        .open_subkey(key(id))
        .ok()?
        .get_value("InstallLocation")
        .ok()?;
    Some(value.into())
}

pub fn shell_open(value: &OsStr, directory: Option<&Path>) -> Result<()> {
    let file = wide(value);
    let folder = directory.map(|path| wide(path.as_os_str()));
    let result = unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            folder
                .as_ref()
                .map_or_else(PCWSTR::null, |value| PCWSTR(value.as_ptr())),
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        result.0 as isize > 32,
        "Windows could not open {}",
        value.to_string_lossy()
    );
    Ok(())
}

pub fn register(root: &Path, receipt: &Receipt) -> Result<()> {
    let host = root.join(RUNTIME).join(HOST);
    paths::no_links(&host)?;
    ensure!(
        host.is_file(),
        "Installed maintenance executable is missing"
    );
    if let Some(other) = registered_directory(&receipt.product_id) {
        ensure!(
            paths::same_host(&other, root),
            "Windows already registers another installation for this product"
        );
    }
    let application = paths::inside(root, &receipt.entry_point)?;
    let (registry, _) = registry().create_subkey(key(&receipt.product_id))?;
    let root_text = root
        .to_str()
        .context("Installation path must be Unicode")?
        .to_owned();
    for (name, value) in [
        ("DisplayName", receipt.product.name.clone()),
        ("Publisher", receipt.product.publisher.clone()),
        ("DisplayVersion", receipt.version.clone()),
        ("InstallLocation", root_text.clone()),
        ("DisplayIcon", application.display().to_string()),
        (
            "UninstallString",
            format!("\"{}\" --uninstall --dir \"{}\"", host.display(), root_text),
        ),
        (
            "QuietUninstallString",
            format!(
                "\"{}\" --uninstall --silent --dir \"{}\"",
                host.display(),
                root_text
            ),
        ),
    ] {
        registry.set_value(name, &value)?;
    }
    registry.set_value("NoModify", &1u32)?;
    registry.set_value("NoRepair", &1u32)?;
    shortcuts(root, receipt, true)
}

pub fn unregister(root: &Path, receipt: &Receipt) -> Result<()> {
    let owned =
        registered_directory(&receipt.product_id).is_some_and(|path| paths::same_host(&path, root));
    if owned {
        registry().delete_subkey_all(key(&receipt.product_id))?;
    }
    shortcuts(root, receipt, false)
}

struct Com;

impl Com {
    fn initialize() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn shortcuts(root: &Path, receipt: &Receipt, register: bool) -> Result<()> {
    use windows::core::Interface;

    if !receipt.desktop_shortcut && !receipt.menu_shortcut {
        return Ok(());
    }
    let _com = Com::initialize()?;
    let target = paths::inside(root, &receipt.entry_point)?;
    let target_wide = wide(target.as_os_str());
    let root_wide = wide(root.as_os_str());
    let label = wide(OsStr::new(&receipt.product.name));
    for (kind, enabled) in [
        (FOLDERID_Desktop, receipt.desktop_shortcut),
        (FOLDERID_Programs, receipt.menu_shortcut),
    ] {
        if !enabled {
            continue;
        }
        let mut directory = known_folder(&kind)?;
        if kind == FOLDERID_Programs {
            directory.push(&receipt.product.publisher);
        }
        let path = directory.join(format!("{}.lnk", receipt.product_id));
        paths::no_links(&path)?;
        let path_wide = wide(path.as_os_str());
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let document: IPersistFile = link.cast()?;
            if path.exists() {
                document.Load(PCWSTR(path_wide.as_ptr()), STGM_READ)?;
                let mut value = [0u16; 32768];
                link.GetPath(&mut value, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)?;
                let end = value
                    .iter()
                    .position(|character| *character == 0)
                    .unwrap_or(value.len());
                use std::os::windows::ffi::OsStringExt;
                let installed = PathBuf::from(OsString::from_wide(&value[..end]));
                if !paths::same_host(&installed, &target) {
                    ensure!(
                        !register,
                        "Shortcut belongs to another installation: {}",
                        path.display()
                    );
                    continue;
                }
                if !register {
                    drop(document);
                    drop(link);
                    fs::remove_file(&path)?;
                    continue;
                }
            }
            if register {
                fs::create_dir_all(&directory)?;
                link.SetPath(PCWSTR(target_wide.as_ptr()))?;
                link.SetWorkingDirectory(PCWSTR(root_wide.as_ptr()))?;
                link.SetDescription(PCWSTR(label.as_ptr()))?;
                document.Save(PCWSTR(path_wide.as_ptr()), true)?;
            }
        }
    }
    Ok(())
}

pub fn relocate_maintenance(root: &Path, arguments: &[OsString]) -> Result<bool> {
    let resolved_root = paths::target(root)?;
    let installed = resolved_root.join(RUNTIME).join(HOST);
    let executable = std::env::current_exe()?;
    if !paths::same_host(&installed, &executable) {
        return Ok(false);
    }
    // Windows keeps a mapped executable locked. Move maintenance outside the owned runtime.
    let directory = std::env::temp_dir()
        .join("DivineLabsInstaller")
        .join("maintenance");
    paths::no_links(&directory)?;
    fs::create_dir_all(&directory)?;
    let hash = hash_file(&executable)?;
    let helper = directory.join(format!("DivineLabs.Installer-{hash}.exe"));
    paths::no_links(&helper)?;
    if !helper.exists() {
        let mut temporary = tempfile::NamedTempFile::new_in(&directory)?;
        std::io::copy(&mut File::open(&executable)?, &mut temporary)?;
        temporary.as_file().sync_all()?;
        if let Err(error) = temporary.persist_noclobber(&helper) {
            if error.error.kind() != std::io::ErrorKind::AlreadyExists {
                return Err(error.into());
            }
        }
    }
    ensure!(
        hash_file(&helper)? == hash,
        "Maintenance helper checksum differs from the installed executable"
    );
    Command::new(helper)
        .current_dir(directory)
        .args(arguments)
        .arg("--wait-for")
        .arg(std::process::id().to_string())
        .creation_flags(0x0800_0000)
        .spawn()?;
    Ok(true)
}

pub fn wait_for_parent(pid: u32) -> Result<()> {
    use windows::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
    };

    let handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, pid) } {
        Ok(handle) => handle,
        Err(error) if error.code() == windows::core::HRESULT::from_win32(87) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let result = unsafe { WaitForSingleObject(handle, 15_000) };
    unsafe { CloseHandle(handle)? };
    ensure!(
        result == WAIT_OBJECT_0,
        "Previous installer did not close in time"
    );
    Ok(())
}
