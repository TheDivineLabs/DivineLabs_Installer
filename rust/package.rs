use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{
    model::{Manifest, PackageFile, Product, Progress, RUNTIMES},
    paths,
};

pub const FILE_NAME: &str = "application.dlpack";
const MAX_ASSET: u64 = 16 * 1024 * 1024;
const MAX_MANIFEST: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Operation cancelled")
    }
}

impl std::error::Error for Cancelled {}

pub fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(Cancelled.into());
    }
    Ok(())
}

pub fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit())
}

pub fn hash_file(path: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut File::open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub struct Package {
    archive: ZipArchive<File>,
    pub manifest: Manifest,
}

impl Package {
    pub fn open(path: &Path) -> Result<Self> {
        paths::no_links(path)?;
        let input = File::open(path).with_context(|| path.display().to_string())?;
        let mut directory = input.try_clone()?;
        let mut archive = ZipArchive::new(input)?;
        // The ZIP library indexes by filename. Contiguous central-directory entries prove
        // that exact duplicate names were not collapsed by the library's index.
        let mut position = archive.central_directory_start();
        let mut actual = HashSet::new();
        for index in 0..archive.len() {
            let entry = archive.by_index_raw(index)?;
            ensure!(
                entry.central_header_start() == position,
                "Duplicate archive entry"
            );
            directory.seek(SeekFrom::Start(position))?;
            let mut raw = [0; 46];
            directory.read_exact(&mut raw)?;
            let variable = raw[28..34]
                .chunks_exact(2)
                .map(|pair| u64::from(u16::from_le_bytes([pair[0], pair[1]])))
                .sum::<u64>();
            position = position
                .checked_add(46 + variable)
                .context("Archive directory overflow")?;
            paths::relative(entry.name())?;
            ensure!(
                !entry.is_dir() && !entry.is_symlink() && actual.insert(paths::key(entry.name())),
                "Duplicate or non-file archive entry"
            );
        }
        directory.seek(SeekFrom::Start(position))?;
        let mut signature = [0; 4];
        directory.read_exact(&mut signature)?;
        ensure!(
            signature != *b"PK\x01\x02",
            "Duplicate or trailing archive entry"
        );
        let manifest: Manifest = {
            let entry = archive
                .by_name("manifest.json")
                .context("Package has no manifest")?;
            ensure!(
                entry.size() <= MAX_MANIFEST,
                "Package manifest is too large"
            );
            serde_json::from_reader(entry.take(MAX_MANIFEST + 1))?
        };
        manifest.product.validate()?;
        ensure!(
            manifest.format_version == 1 && RUNTIMES.contains(&manifest.runtime.as_str()),
            "Unsupported package format or runtime"
        );
        let mut expected = HashSet::from(["manifest.json".to_owned()]);
        for (prefix, files) in [("payload", &manifest.files), ("assets", &manifest.assets)] {
            for file in files {
                paths::relative(&file.path)?;
                ensure!(valid_hash(&file.sha256), "Invalid package checksum");
                let name = format!("{prefix}/{}", file.path);
                ensure!(expected.insert(paths::key(&name)), "Duplicate package file");
                ensure!(
                    archive.by_name(&name)?.size() == file.length,
                    "File size mismatch: {}",
                    file.path
                );
                if prefix == "payload" {
                    check_payload(&manifest.product, &file.path)?;
                } else {
                    ensure!(file.length <= MAX_ASSET, "Branding/license exceeds 16 MiB");
                }
            }
        }
        ensure!(actual == expected, "Unlisted package content");
        ensure!(
            manifest
                .files
                .iter()
                .any(|file| file.path == manifest.entry_point),
            "Missing application entry point"
        );
        for path in [
            &manifest.product.branding.icon,
            &manifest.product.branding.cover,
            &manifest.product.license,
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                manifest.assets.iter().any(|file| file.path == *path),
                "Missing asset: {path}"
            );
        }
        Ok(Self { archive, manifest })
    }

    pub fn asset(&mut self, path: &str) -> Result<Vec<u8>> {
        let file = self
            .manifest
            .assets
            .iter()
            .find(|file| file.path == path)
            .context("Asset is outside the inventory")?;
        let mut output = Vec::with_capacity(file.length as usize);
        copy_checked(
            self.archive.by_name(&format!("assets/{path}"))?,
            &mut output,
            file,
            &AtomicBool::new(false),
        )?;
        Ok(output)
    }

    pub fn extract(
        &mut self,
        stage: &Path,
        cancel: &AtomicBool,
        progress: &impl Fn(Progress<'_>),
    ) -> Result<()> {
        let count = self.manifest.files.len().max(1);
        for (index, file) in self.manifest.files.iter().enumerate() {
            check_cancel(cancel)?;
            let target = paths::inside(stage, &file.path)?;
            paths::no_links(&target)?;
            fs::create_dir_all(target.parent().context("Missing file parent")?)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            copy_checked(
                self.archive.by_name(&format!("payload/{}", file.path))?,
                &mut output,
                file,
                cancel,
            )?;
            output.sync_all()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                output.set_permissions(fs::Permissions::from_mode(file.unix_mode & 0o777))?;
            }
            progress(Progress {
                phase: "verify",
                detail: &file.path,
                percent: ((index + 1) * 45 / count) as u8,
            });
        }
        Ok(())
    }
}

fn copy_checked(
    mut input: impl Read,
    output: &mut impl Write,
    file: &PackageFile,
    cancel: &AtomicBool,
) -> Result<()> {
    let mut bytes = 0u64;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        check_cancel(cancel)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        ensure!(
            bytes <= file.length,
            "File exceeds declared size: {}",
            file.path
        );
        hash.update(&buffer[..count]);
        output.write_all(&buffer[..count])?;
    }
    ensure!(
        bytes == file.length && format!("{:x}", hash.finalize()).eq_ignore_ascii_case(&file.sha256),
        "File checksum or size mismatch: {}",
        file.path
    );
    Ok(())
}

fn check_payload(product: &Product, path: &str) -> Result<()> {
    ensure!(
        !paths::within(path, paths::STATE) && !product.is_data(path),
        "Reserved payload path: {path}"
    );
    Ok(())
}

pub fn read_product(config: &Path) -> Result<Product> {
    // Windows PowerShell 5 emits an optional UTF-8 BOM in existing build recipes.
    let bytes = fs::read(config).with_context(|| config.display().to_string())?;
    let product: Product =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
    product.validate()?;
    Ok(product)
}

pub fn build(config: &Path, runtime: &str, output: &Path) -> Result<Manifest> {
    ensure!(
        RUNTIMES.contains(&runtime),
        "Unsupported runtime: {runtime}"
    );
    let config = paths::normal(config)?;
    let mut product = read_product(&config)?;
    let app = product
        .applications
        .get(runtime)
        .cloned()
        .context("Runtime is not configured")?;
    let config_dir = config.parent().context("Missing config parent")?;
    let source = paths::normal(&config_dir.join(&app.source))?;
    let destination = paths::normal(output)?;
    ensure!(
        !destination.starts_with(&source),
        "Package output cannot be inside the application source"
    );
    let inventory = paths::inventory(&source)?;
    let parent = destination.parent().context("Missing package parent")?;
    paths::no_links(parent)?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    let mut writer = ZipWriter::new(temporary.as_file_mut());
    let mut files = Vec::with_capacity(inventory.len());
    let mut names = HashSet::new();
    for file in inventory {
        let path = paths::portable(&source, &file)?;
        ensure!(
            names.insert(paths::key(&path)),
            "Duplicate payload file: {path}"
        );
        check_payload(&product, &path)?;
        let mut mode = 0o644;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            mode = fs::metadata(&file)?.permissions().mode() & 0o777;
        }
        if path == app.entry_point || app.executable_files.contains(&path) {
            mode |= 0o111;
        }
        files.push(add_file(&mut writer, &file, path, "payload", mode)?);
    }
    ensure!(
        files.iter().any(|file| file.path == app.entry_point),
        "Missing application entry point"
    );
    let mut assets = Vec::new();
    for (name, value) in [
        ("icon", &mut product.branding.icon),
        ("cover", &mut product.branding.cover),
        ("license", &mut product.license),
    ] {
        if let Some(asset) = value {
            let source = config_dir.join(asset.as_str());
            paths::no_links(&source)?;
            ensure!(
                fs::metadata(&source)?.len() <= MAX_ASSET,
                "Branding/license exceeds 16 MiB"
            );
            let path = match source.extension().and_then(|value| value.to_str()) {
                Some(ext) => format!("{name}.{}", ext.to_ascii_lowercase()),
                None => name.to_owned(),
            };
            paths::relative(&path)?;
            assets.push(add_file(
                &mut writer,
                &source,
                path.clone(),
                "assets",
                0o644,
            )?);
            *asset = path;
        }
    }
    product.applications.clear();
    product.schema = None;
    let manifest = Manifest {
        format_version: 1,
        runtime: runtime.into(),
        product,
        entry_point: app.entry_point,
        files,
        assets,
    };
    writer.start_file("manifest.json", SimpleFileOptions::default())?;
    serde_json::to_writer_pretty(&mut writer, &manifest)?;
    writer.finish()?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(destination)?;
    Ok(manifest)
}

fn add_file(
    zip: &mut ZipWriter<&mut File>,
    source: &Path,
    path: String,
    prefix: &str,
    mode: u32,
) -> Result<PackageFile> {
    let mut input = File::open(source)?;
    let length = input.metadata()?.len();
    zip.start_file(
        format!("{prefix}/{path}"),
        SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .last_modified_time(
                zip::DateTime::from_date_and_time(2000, 1, 1, 0, 0, 0)
                    .expect("fixed ZIP timestamp"),
            )
            .unix_permissions(mode)
            .large_file(length > u32::MAX as u64),
    )?;
    let mut buffer = vec![0; 128 * 1024];
    let mut hash = Sha256::new();
    let mut bytes = 0;
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        bytes += count as u64;
        hash.update(&buffer[..count]);
        zip.write_all(&buffer[..count])?;
    }
    ensure!(
        bytes == length,
        "Source file changed while packaging: {path}"
    );
    Ok(PackageFile {
        path,
        length,
        sha256: format!("{:x}", hash.finalize()),
        unix_mode: mode,
    })
}
