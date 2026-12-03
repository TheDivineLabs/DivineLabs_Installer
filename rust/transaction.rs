use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    model::{Options, OwnedFile, Product, Progress, RUNTIMES, Receipt, host_runtime},
    package::{Package, check_cancel, hash_file, valid_hash},
    paths::{self, BRANDING, RECEIPT, RUNTIME, STATE},
};

const OWNER: &str = ".divinelabs-installer/owner.json";
const TRANSACTION: &str = ".divinelabs-installer/transaction";

pub trait Integrations {
    fn register(&self, root: &Path, receipt: &Receipt) -> Result<()>;
    fn unregister(&self, root: &Path, receipt: &Receipt) -> Result<()>;
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Owner {
    format_version: u32,
    product_id: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Item {
    path: String,
    had_original: bool,
    new_hash: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Applying,
    Committed,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Journal {
    product_id: String,
    state: State,
    previous_receipt: Option<Receipt>,
    items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    data_backups: Vec<String>,
}

pub struct Engine<I> {
    pub platform: I,
    pub scratch: PathBuf,
}

impl<I: Integrations> Engine<I> {
    pub fn new(platform: I) -> Self {
        Self {
            platform,
            scratch: std::env::temp_dir().join("DivineLabsInstaller"),
        }
    }

    pub fn install(
        &self,
        package_path: &Path,
        target: &Path,
        runtime: Option<&Path>,
        options: Options,
        cancel: &AtomicBool,
        progress: impl Fn(Progress<'_>),
    ) -> Result<Vec<String>> {
        let target = paths::target(target)?;
        let mut package = Package::open(package_path)?;
        ensure!(
            package.manifest.runtime == host_runtime(),
            "Package targets {}. This system is {}.",
            package.manifest.runtime,
            host_runtime()
        );
        let id = package.manifest.product.id.clone();
        let _lock = self.acquire(&target)?;
        self.recover(&target, Some(&id))?;
        let previous = read_receipt(&target)?;
        let owner = read_owner(&target)?;
        if let Some(owner) = owner {
            ensure!(
                owner.product_id == id,
                "This directory belongs to another product"
            );
        } else if previous.is_none() && target.exists() {
            ensure!(
                fs::read_dir(&target)?
                    .all(|entry| entry.is_ok_and(|entry| entry.file_name() == STATE)),
                "Choose an empty application directory"
            );
        }
        if let Some(previous) = &previous {
            ensure!(
                previous.product_id == id && previous.runtime == package.manifest.runtime,
                "This directory belongs to another product or architecture"
            );
            ensure!(
                previous
                    .product
                    .data_directories
                    .iter()
                    .map(|path| paths::key(path))
                    .eq(package
                        .manifest
                        .product
                        .data_directories
                        .iter()
                        .map(|path| paths::key(path))),
                "Changes to dataDirectories require a data migration"
            );
        }
        let txn = target.join(TRANSACTION);
        let stage = txn.join("stage");
        paths::no_links(&stage)?;
        fs::create_dir_all(&stage)?;
        let success = (|| {
            let next = Self::stage(&mut package, &stage, runtime, options, cancel, &progress)?;
            let previous_files = previous
                .iter()
                .flat_map(|receipt| &receipt.files)
                .map(|file| paths::key(&file.path))
                .collect::<HashSet<_>>();
            let desired = next
                .files
                .iter()
                .map(|file| paths::key(&file.path))
                .collect::<HashSet<_>>();
            let mut items = Vec::new();
            for file in &next.files {
                let destination = paths::inside(&target, &file.path)?;
                paths::no_links(&destination)?;
                let exists = destination.exists();
                ensure!(
                    !exists
                        || (destination.is_file()
                            && previous_files.contains(&paths::key(&file.path))),
                    "Update would replace an unowned file: {}",
                    file.path
                );
                items.push(Item {
                    path: file.path.clone(),
                    had_original: exists,
                    new_hash: Some(file.sha256.clone()),
                });
            }
            for file in previous.iter().flat_map(|receipt| &receipt.files) {
                if !desired.contains(&paths::key(&file.path)) {
                    items.push(removal(&target, &file.path)?);
                }
            }
            let mut journal = Journal {
                product_id: id.clone(),
                state: State::Applying,
                previous_receipt: previous.clone(),
                items,
                data_backups: Vec::new(),
            };
            let journal_path = txn.join("journal.json");
            paths::write_json(&journal_path, &journal)?;
            apply(&target, &txn, &journal.items, cancel, &progress)?;
            paths::write_json(&target.join(RECEIPT), &next)?;
            paths::write_json(
                &target.join(OWNER),
                &Owner {
                    format_version: 1,
                    product_id: id.clone(),
                },
            )?;
            journal.state = State::Committed;
            paths::write_json(&journal_path, &journal)?;
            Ok::<_, anyhow::Error>(next)
        })();
        let receipt = self.complete(&target, &id, success)?;
        let mut warnings = Vec::new();
        if let Some(previous) = previous.as_ref().filter(|previous| previous.integrations) {
            warn(&mut warnings, self.platform.unregister(&target, previous));
        }
        if receipt.integrations {
            warn(&mut warnings, self.platform.register(&target, &receipt));
        }
        progress(Progress {
            phase: "complete",
            detail: &receipt.product.name,
            percent: 100,
        });
        Ok(warnings)
    }

    fn stage(
        package: &mut Package,
        stage: &Path,
        runtime: Option<&Path>,
        options: Options,
        cancel: &AtomicBool,
        progress: &impl Fn(Progress<'_>),
    ) -> Result<Receipt> {
        package.extract(stage, cancel, progress)?;
        let mut files = package
            .manifest
            .files
            .iter()
            .map(|file| OwnedFile {
                path: file.path.clone(),
                sha256: file.sha256.clone(),
            })
            .collect::<Vec<_>>();
        for asset in package.manifest.assets.clone() {
            check_cancel(cancel)?;
            let relative = format!("{BRANDING}/{}", asset.path);
            let destination = paths::inside(stage, &relative)?;
            fs::create_dir_all(destination.parent().context("Missing asset parent")?)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(destination)?;
            use std::io::Write;
            output.write_all(&package.asset(&asset.path)?)?;
            output.sync_all()?;
            files.push(OwnedFile {
                path: relative,
                sha256: asset.sha256,
            });
        }
        if let Some(runtime) = runtime {
            for source in paths::inventory(runtime)? {
                check_cancel(cancel)?;
                let relative = paths::portable(runtime, &source)?;
                if !paths::runtime_file(&relative) {
                    continue;
                }
                let relative = format!("{RUNTIME}/{relative}");
                let destination = paths::inside(stage, &relative)?;
                fs::create_dir_all(destination.parent().context("Missing runtime parent")?)?;
                let mut input = File::open(&source)?;
                let mut output = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&destination)?;
                std::io::copy(&mut input, &mut output)?;
                output.sync_all()?;
                output.set_permissions(input.metadata()?.permissions())?;
                drop(output);
                files.push(OwnedFile {
                    sha256: hash_file(&destination)?,
                    path: relative,
                });
            }
        }
        let manifest = &package.manifest;
        let receipt = Receipt {
            product_id: manifest.product.id.clone(),
            version: manifest.product.version.clone(),
            runtime: manifest.runtime.clone(),
            product: manifest.product.clone(),
            entry_point: manifest.entry_point.clone(),
            files,
            integrations: options.integrations,
            desktop_shortcut: options.desktop_shortcut,
            menu_shortcut: options.menu_shortcut,
        };
        validate_receipt(&receipt)?;
        Ok(receipt)
    }

    pub fn uninstall(
        &self,
        target: &Path,
        remove_data: bool,
        cancel: &AtomicBool,
        progress: impl Fn(Progress<'_>),
    ) -> Result<Vec<String>> {
        let target = paths::target(target)?;
        let _lock = self.acquire(&target)?;
        self.recover(&target, None)?;
        let receipt = read_receipt(&target)?
            .context("No DivineLabs installation receipt in this directory")?;
        let id = &receipt.product_id;
        let txn = target.join(TRANSACTION);
        let journal_path = txn.join("journal.json");
        let items: Vec<_> = receipt
            .files
            .iter()
            .map(|file| removal(&target, &file.path))
            .collect::<Result<_>>()?;
        let data_backups = if remove_data {
            full_removal(&receipt.product)
        } else {
            Vec::new()
        };
        for relative in &data_backups {
            let path = paths::inside(&target, relative)?;
            paths::no_links(&path)?;
            if path.is_dir() {
                paths::inventory(&path)?;
            }
        }
        let mut journal = Journal {
            product_id: id.clone(),
            state: State::Applying,
            previous_receipt: Some(receipt.clone()),
            items,
            data_backups,
        };
        paths::write_json(&journal_path, &journal)?;
        let success = (|| {
            apply(&target, &txn, &journal.items, cancel, &progress)?;
            for relative in &journal.data_backups {
                check_cancel(cancel)?;
                let source = paths::inside(&target, relative)?;
                let backup = paths::inside(&txn.join("data"), relative)?;
                move_if_present(&source, &backup)?;
            }
            check_cancel(cancel)?;
            paths::remove_file(&target.join(RECEIPT))?;
            journal.state = State::Committed;
            paths::write_json(&journal_path, &journal)
        })();
        self.complete(&target, id, success)?;
        let mut warnings = Vec::new();
        if receipt.integrations {
            warn(&mut warnings, self.platform.unregister(&target, &receipt));
        }
        prune_empty(&target, &receipt);
        progress(Progress {
            phase: "complete",
            detail: &receipt.product.name,
            percent: 100,
        });
        Ok(warnings)
    }

    pub fn recover_interrupted(&self, target: &Path) -> Result<()> {
        let target = paths::target(target)?;
        let _lock = self.acquire(&target)?;
        self.recover(&target, None)
    }

    fn acquire(&self, target: &Path) -> Result<File> {
        paths::no_links(&self.scratch)?;
        fs::create_dir_all(&self.scratch)?;
        let target = target.to_string_lossy();
        let key = if cfg!(windows) {
            target.to_uppercase()
        } else {
            target.into_owned()
        };
        let name = format!("{:X}.lock", Sha256::digest(key.as_bytes()));
        let path = self.scratch.join(name);
        paths::no_links(&path)?;
        let mut options = OpenOptions::new();
        options.create(true).truncate(false).read(true).write(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(0);
        }
        let lock = options
            .open(path)
            .context("Another operation is using this installation")?;
        #[cfg(not(windows))]
        lock.try_lock()
            .context("Another operation is using this installation")?;
        Ok(lock)
    }

    fn complete<T>(&self, target: &Path, id: &str, result: Result<T>) -> Result<T> {
        match result {
            Ok(value) => {
                let txn = target.join(TRANSACTION);
                paths::remove_tree(&txn)
                    .context("Operation committed. Cleanup will be retried on next run")?;
                Ok(value)
            }
            Err(error) => {
                self.recover(target, Some(id))
                    .with_context(|| format!("{error:#}. Recovery needs attention"))?;
                Err(error)
            }
        }
    }

    fn recover(&self, target: &Path, expected: Option<&str>) -> Result<()> {
        let txn = target.join(TRANSACTION);
        let file = txn.join("journal.json");
        paths::no_links(&file)?;
        if !txn.exists() {
            return Ok(());
        }
        if !file.exists() {
            // A crash during staging cannot have moved any application files yet.
            return paths::remove_tree(&txn);
        }
        let journal: Journal = paths::read_json(&file)?;
        ensure!(
            expected.is_none_or(|id| id == journal.product_id),
            "Recovery belongs to another product"
        );
        let mut previous_files = HashSet::new();
        let mut data_paths = Vec::new();
        if let Some(previous) = &journal.previous_receipt {
            validate_receipt(previous)?;
            ensure!(
                previous.product_id == journal.product_id,
                "Recovery identity mismatch"
            );
            previous_files.extend(previous.files.iter().map(|file| paths::key(&file.path)));
            data_paths = full_removal(&previous.product);
        }
        ensure!(
            journal
                .data_backups
                .iter()
                .all(|path| data_paths.contains(path)),
            "Invalid data backup inventory"
        );
        let mut seen = HashSet::new();
        for item in &journal.items {
            validate_managed(&item.path)?;
            let path_key = paths::key(&item.path);
            ensure!(
                seen.insert(path_key.clone())
                    && (!item.had_original || previous_files.contains(&path_key))
                    && item.new_hash.as_ref().is_none_or(|hash| valid_hash(hash)),
                "Invalid recovery inventory"
            );
            ensure!(
                journal
                    .previous_receipt
                    .as_ref()
                    .is_none_or(|receipt| !receipt.product.is_data(&item.path)),
                "Recovery cannot replace preserved data"
            );
            paths::no_links(&paths::inside(target, &item.path)?)?;
            paths::no_links(&paths::inside(&txn.join("backup"), &item.path)?)?;
        }
        if matches!(journal.state, State::Applying) {
            for relative in journal.data_backups.iter().rev() {
                let destination = paths::inside(target, relative)?;
                let backup = paths::inside(&txn.join("data"), relative)?;
                ensure!(
                    !backup.exists() || !destination.exists(),
                    "Recovery found externally modified data"
                );
                move_if_present(&backup, &destination)?;
            }
            for item in journal.items.iter().rev() {
                let destination = paths::inside(target, &item.path)?;
                let backup = paths::inside(&txn.join("backup"), &item.path)?;
                if backup.exists() || !item.had_original {
                    if destination.exists() {
                        ensure!(
                            item.new_hash.as_ref().is_some_and(|expected| {
                                hash_file(&destination)
                                    .is_ok_and(|hash| hash.eq_ignore_ascii_case(expected))
                            }),
                            "Recovery found an externally modified file: {}",
                            item.path
                        );
                        paths::remove_file(&destination)?;
                    }
                    move_if_present(&backup, &destination)?;
                }
            }
            let path = target.join(RECEIPT);
            match journal.previous_receipt {
                Some(previous) => paths::write_json(&path, &previous)?,
                None => paths::remove_file(&path)?,
            }
        }
        paths::remove_tree(&txn)
    }
}

fn warn(warnings: &mut Vec<String>, result: Result<()>) {
    if let Err(error) = result {
        warnings.push(format!("{error:#}"));
    }
}

fn apply(
    target: &Path,
    txn: &Path,
    items: &[Item],
    cancel: &AtomicBool,
    progress: &impl Fn(Progress<'_>),
) -> Result<()> {
    for (index, item) in items.iter().enumerate() {
        check_cancel(cancel)?;
        let path = paths::inside(target, &item.path)?;
        paths::no_links(&path)?;
        ensure!(
            path.exists() == item.had_original,
            "File changed during operation: {}",
            item.path
        );
        if item.had_original {
            let backup = paths::inside(&txn.join("backup"), &item.path)?;
            move_file(&path, &backup)?;
        }
        if item.new_hash.is_some() {
            let staged = paths::inside(&txn.join("stage"), &item.path)?;
            move_file(&staged, &path)?;
        }
        progress(Progress {
            phase: if item.new_hash.is_some() {
                "install"
            } else {
                "remove"
            },
            detail: &item.path,
            percent: (45 + (index + 1) * 50 / items.len().max(1)) as u8,
        });
    }
    check_cancel(cancel)
}

fn move_if_present(from: &Path, to: &Path) -> Result<()> {
    paths::no_links(from)?;
    if from.exists() {
        move_file(from, to)?;
    }
    Ok(())
}

fn move_file(from: &Path, to: &Path) -> Result<()> {
    paths::no_links(from)?;
    paths::no_links(to)?;
    let parent = to.parent().context("Missing destination parent")?;
    fs::create_dir_all(parent)?;
    ensure!(!to.exists(), "Destination already exists: {}", to.display());
    fs::rename(from, to).with_context(|| format!("Move {} to {}", from.display(), to.display()))
}

fn validate_managed(path: &str) -> Result<()> {
    paths::relative(path)?;
    ensure!(
        !paths::within(path, STATE)
            || path.starts_with(&format!("{RUNTIME}/"))
            || path.starts_with(&format!("{BRANDING}/")),
        "Invalid managed path: {path}"
    );
    Ok(())
}

fn removal(target: &Path, relative: &str) -> Result<Item> {
    let path = paths::inside(target, relative)?;
    paths::no_links(&path)?;
    ensure!(
        !path.is_dir(),
        "A directory occupies an installed file path: {relative}"
    );
    Ok(Item {
        path: relative.into(),
        had_original: path.exists(),
        new_hash: None,
    })
}

fn validate_receipt(receipt: &Receipt) -> Result<()> {
    receipt.product.validate()?;
    ensure!(
        receipt.product_id == receipt.product.id
            && receipt.version == receipt.product.version
            && RUNTIMES.contains(&receipt.runtime.as_str()),
        "Invalid installation identity"
    );
    let mut names = HashSet::new();
    for file in &receipt.files {
        validate_managed(&file.path)?;
        ensure!(
            names.insert(paths::key(&file.path))
                && valid_hash(&file.sha256)
                && !receipt.product.is_data(&file.path),
            "Invalid owned file inventory"
        );
    }
    ensure!(
        receipt
            .files
            .iter()
            .any(|file| file.path == receipt.entry_point),
        "Receipt has no application entry point"
    );
    Ok(())
}

fn read_owner(root: &Path) -> Result<Option<Owner>> {
    let path = root.join(OWNER);
    paths::no_links(&path)?;
    if !path.exists() {
        return Ok(None);
    }
    let value: Owner = paths::read_json(&path)?;
    ensure!(value.format_version == 1, "Unsupported ownership record");
    Ok(Some(value))
}

pub fn read_receipt(root: &Path) -> Result<Option<Receipt>> {
    let path = root.join(RECEIPT);
    paths::no_links(&path)?;
    if !path.exists() {
        return Ok(None);
    }
    let value: Receipt = paths::read_json(&path)?;
    validate_receipt(&value)?;
    Ok(Some(value))
}

fn full_removal(product: &Product) -> Vec<String> {
    let candidates: Vec<_> = product
        .data_directories
        .iter()
        .chain(&product.full_removal_paths)
        .cloned()
        .chain([RUNTIME.into(), BRANDING.into()])
        .collect();
    let mut result = Vec::new();
    for path in &candidates {
        if result
            .iter()
            .any(|previous: &String| paths::key(previous) == paths::key(path))
        {
            continue;
        }
        if !candidates
            .iter()
            .any(|parent| paths::key(parent) != paths::key(path) && paths::within(path, parent))
        {
            result.push(path.clone());
        }
    }
    result
}

fn prune_empty(root: &Path, receipt: &Receipt) {
    for file in &receipt.files {
        if let Ok(path) = paths::inside(root, &file.path) {
            for directory in path.ancestors().skip(1).take_while(|path| *path != root) {
                if paths::no_links(directory).is_err() || fs::remove_dir(directory).is_err() {
                    break;
                }
            }
        }
    }
    let occupied = fs::read_dir(root)
        .map(|mut entries| {
            entries
                .any(|entry| entry.is_err() || entry.is_ok_and(|entry| entry.file_name() != STATE))
        })
        .unwrap_or(true);
    if !occupied {
        let _ = paths::remove_file(&root.join(OWNER));
        let _ = fs::remove_dir(root.join(STATE));
        let _ = fs::remove_dir(root);
    }
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::atomic::Ordering};

    use super::*;
    use crate::{model::Application, package};

    struct IntegrationDisabled;

    impl Integrations for IntegrationDisabled {
        fn register(&self, _: &Path, _: &Receipt) -> Result<()> {
            Ok(())
        }
        fn unregister(&self, _: &Path, _: &Receipt) -> Result<()> {
            Ok(())
        }
    }

    fn fixture(root: &Path, version: &str, bytes: &[u8]) -> Result<PathBuf> {
        let config = root.join(format!("source-{version}/installer.json"));
        let base = config.parent().context("fixture config parent")?;
        let application = base.join("application");
        fs::create_dir_all(&application)?;
        fs::write(application.join("application.dat"), bytes)?;
        if version == "1.0.0" {
            fs::write(application.join("obsolete.txt"), b"owned")?;
        }
        paths::write_json(
            &config,
            &Product {
                id: "org.divinelabs.test".into(),
                name: "Test Application".into(),
                publisher: "DivineLabs".into(),
                version: version.into(),
                applications: BTreeMap::from([(
                    host_runtime(),
                    Application {
                        source: "application".into(),
                        entry_point: "application.dat".into(),
                        executable_files: Vec::new(),
                    },
                )]),
                ..Product::default()
            },
        )?;
        let output = root.join(format!("{version}.dlpack"));
        package::build(&config, &host_runtime(), &output)?;
        Ok(output)
    }

    #[test]
    fn cancelled_update_recovers_previous_receipt_and_keeps_user_data() -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let root = scratch.path();
        let target = root.join("installed");
        let engine = Engine {
            platform: IntegrationDisabled,
            scratch: root.join("locks"),
        };
        let original = fixture(root, "1.0.0", b"first")?;
        let updated = fixture(root, "1.1.0", b"updated")?;
        let cancel = AtomicBool::new(false);
        let options = Options::default();
        engine.install(&original, &target, None, options, &cancel, |_| {})?;
        let data = target.join("data");
        fs::create_dir(&data)?;
        fs::write(data.join("profile"), b"retained")?;

        let interrupted = engine.install(&updated, &target, None, options, &cancel, |progress| {
            if progress.phase == "install" {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert!(interrupted.is_err_and(|error| error.is::<package::Cancelled>()));
        assert_eq!(fs::read(target.join("application.dat"))?, b"first");
        assert_eq!(fs::read(target.join("obsolete.txt"))?, b"owned");
        assert_eq!(read_receipt(&target)?.expect("installed").version, "1.0.0");
        assert!(!target.join(TRANSACTION).exists());

        cancel.store(false, Ordering::Relaxed);
        engine.install(&updated, &target, None, options, &cancel, |_| {})?;
        assert_eq!(fs::read(target.join("application.dat"))?, b"updated");
        assert!(!target.join("obsolete.txt").exists());
        assert_eq!(fs::read(data.join("profile"))?, b"retained");
        engine.uninstall(&target, false, &cancel, |_| {})?;
        assert_eq!(fs::read(data.join("profile"))?, b"retained");
        assert!(read_receipt(&target)?.is_none());
        Ok(())
    }
}
