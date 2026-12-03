use std::{
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};

pub const STATE: &str = ".divinelabs-installer";
pub const RECEIPT: &str = ".divinelabs-installer/receipt.json";
pub const RUNTIME: &str = ".divinelabs-installer/runtime";
pub const BRANDING: &str = ".divinelabs-installer/branding";

pub fn relative(value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty()
            && !value
                .chars()
                .any(|c| c.is_control() || r#"\\:<>"|?*"#.contains(c)),
        "Invalid package path: {value}"
    );
    for part in value.split('/') {
        let stem = part
            .split('.')
            .next()
            .unwrap_or("")
            .trim_end_matches(' ')
            .to_uppercase();
        let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ["COM", "LPT"].iter().any(|prefix| {
                stem.strip_prefix(prefix).is_some_and(|suffix| {
                    let mut chars = suffix.chars();
                    chars
                        .next()
                        .is_some_and(|c| c.is_ascii_digit() || matches!(c, '¹' | '²' | '³'))
                        && chars.next().is_none()
                })
            });
        ensure!(
            !part.is_empty() && !part.ends_with(['.', ' ']) && !device,
            "Non-portable package path: {value}"
        );
    }
    Ok(())
}

pub fn key(value: &str) -> String {
    value.to_lowercase()
}

pub fn within(path: &str, prefix: &str) -> bool {
    let path = key(path);
    let prefix = key(prefix);
    path == prefix
        || path
            .strip_prefix(&prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub fn inside(root: &Path, path: &str) -> Result<PathBuf> {
    relative(path)?;
    Ok(root.join(path))
}

pub fn normal(path: &Path) -> Result<PathBuf> {
    let full = std::path::absolute(path)?;
    #[cfg(target_os = "macos")]
    for alias in ["/var", "/tmp", "/etc"] {
        if let Ok(rest) = full.strip_prefix(alias) {
            let expected = PathBuf::from(format!("/private{alias}"));
            if fs::canonicalize(alias)
                .as_ref()
                .is_ok_and(|actual| *actual == expected)
            {
                return Ok(expected.join(rest));
            }
        }
    }
    Ok(full)
}

pub fn no_links(path: &Path) -> Result<()> {
    for entry in normal(path)?.ancestors() {
        let metadata = match fs::symlink_metadata(entry) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).with_context(|| entry.display().to_string()),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                metadata.file_attributes() & 0x400 == 0,
                "Reparse point: {}",
                entry.display()
            );
        }
        ensure!(!metadata.is_symlink(), "Symbolic link: {}", entry.display());
        ensure!(
            metadata.is_file() || metadata.is_dir(),
            "Unsupported file: {}",
            entry.display()
        );
    }
    Ok(())
}

pub fn target(root: &Path) -> Result<PathBuf> {
    let full = normal(root)?;
    no_links(&full)?;
    ensure!(
        full.parent().is_some()
            && full
                .components()
                .all(|component| component != std::path::Component::ParentDir)
            && !full
                .as_os_str()
                .to_string_lossy()
                .chars()
                .any(char::is_control)
            && !full.join(".git").exists()
            && !["USERPROFILE", "HOME", "SystemRoot"].iter().any(|name| {
                std::env::var_os(name).is_some_and(|value| same_host(&full, Path::new(&value)))
            }),
        "Choose a dedicated application directory"
    );
    Ok(full)
}

pub fn same_host(left: &Path, right: &Path) -> bool {
    if cfg!(windows) {
        fn windows_key(path: &Path) -> String {
            // PathBuf::join can retain '/' inside a component path from the receipt.
            // Compare Windows paths by segments after separator normalization.
            let text = path.to_string_lossy().replace('/', "\\");
            key(text.trim_end_matches('\\'))
        }
        windows_key(left) == windows_key(right)
    } else {
        left == right
    }
}

pub fn inventory(root: &Path) -> Result<Vec<PathBuf>> {
    fn visit(directory: &Path, output: &mut Vec<PathBuf>) -> Result<()> {
        let mut entries = fs::read_dir(directory)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            no_links(&path)?;
            if entry.file_type()?.is_dir() {
                visit(&path, output)?;
            } else {
                output.push(path);
            }
        }
        Ok(())
    }
    no_links(root)?;
    let mut files = Vec::new();
    visit(root, &mut files)?;
    Ok(files)
}

pub fn portable(root: &Path, file: &Path) -> Result<String> {
    let path = file
        .strip_prefix(root)?
        .to_str()
        .context("Package paths must be Unicode")?
        .replace('\\', "/");
    relative(&path)?;
    Ok(path)
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    no_links(path)?;
    let file = File::open(path).with_context(|| path.display().to_string())?;
    let reader = BufReader::new(file);
    serde_json::from_reader(reader).with_context(|| path.display().to_string())
}

pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    no_links(path)?;
    let parent = path.parent().context("Missing parent directory")?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temporary, value)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

pub fn remove_file(path: &Path) -> Result<()> {
    no_links(path)?;
    let Some(metadata) = metadata(path)? else {
        return Ok(());
    };
    #[cfg(windows)]
    {
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            permissions.set_readonly(false);
            fs::set_permissions(path, permissions)?;
        }
    }
    #[cfg(not(windows))]
    let _ = metadata;
    fs::remove_file(path).with_context(|| path.display().to_string())
}

pub fn metadata(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn remove_tree(root: &Path) -> Result<()> {
    no_links(root)?;
    if !root.exists() {
        return Ok(());
    }
    for file in inventory(root)? {
        remove_file(&file)?;
    }
    fs::remove_dir_all(root).with_context(|| root.display().to_string())
}

pub fn runtime_file(path: &str) -> bool {
    let path = key(path);
    path != "application.dlpack"
        && !path.ends_with(".pdb")
        && !path.ends_with(".dbg")
        && !path.split('/').any(|part| part.ends_with(".dsym"))
}
