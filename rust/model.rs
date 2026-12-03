use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::paths;

pub const CLASSIC: &str = "divinelabs-classic";
pub const RUNTIMES: [&str; 6] = [
    "win-x64",
    "win-arm64",
    "osx-x64",
    "osx-arm64",
    "linux-x64",
    "linux-arm64",
];

pub fn host_runtime() -> String {
    let platform = match std::env::consts::OS {
        "windows" => "win",
        "macos" => "osx",
        other => other,
    };
    let architecture = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{platform}-{architecture}")
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Application {
    pub source: String,
    pub entry_point: String,
    pub executable_files: Vec<String>,
}

impl Default for Application {
    fn default() -> Self {
        Self {
            source: "application".into(),
            entry_point: String::new(),
            executable_files: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Branding {
    pub show_framework_branding: bool,
    pub footer_text: String,
    pub icon: Option<String>,
    pub cover: Option<String>,
    pub accent: String,
}

impl Default for Branding {
    fn default() -> Self {
        Self {
            show_framework_branding: true,
            footer_text: String::new(),
            icon: None,
            cover: None,
            accent: "#6658E8".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub label: String,
    pub url: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Product {
    #[serde(rename = "$schema")]
    pub schema: Option<String>,
    pub schema_version: u32,
    pub template: String,
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub version: String,
    pub description: String,
    pub install_directory_name: String,
    pub license: Option<String>,
    pub language: String,
    pub branding: Branding,
    pub applications: BTreeMap<String, Application>,
    pub links: Vec<Link>,
    pub data_directories: Vec<String>,
    pub full_removal_paths: Vec<String>,
}

impl Default for Product {
    fn default() -> Self {
        Self {
            schema: None,
            schema_version: 1,
            template: CLASSIC.into(),
            id: String::new(),
            name: String::new(),
            publisher: String::new(),
            version: String::new(),
            description: String::new(),
            install_directory_name: String::new(),
            license: None,
            language: "en".into(),
            branding: Branding::default(),
            applications: BTreeMap::new(),
            links: Vec::new(),
            data_directories: vec!["data".into(), "logs".into()],
            full_removal_paths: Vec::new(),
        }
    }
}

impl Product {
    pub fn folder_name(&self) -> &str {
        if self.install_directory_name.is_empty() {
            &self.name
        } else {
            &self.install_directory_name
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1
                && !self.template.trim().is_empty()
                && (3..=128).contains(&self.id.len())
                && self.id.as_bytes()[0].is_ascii_alphanumeric()
                && self
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')),
            "Unsupported schema or invalid product identifier"
        );
        for label in [&self.name, &self.publisher, &self.version] {
            ensure!(
                single_line(label),
                "Invalid product name, publisher or version"
            );
        }
        for directory in [self.folder_name(), &self.publisher] {
            paths::relative(directory)?;
            ensure!(!directory.contains('/'), "Expected a single directory name");
        }
        ensure!(
            matches!(self.language.as_str(), "en" | "ru"),
            "Unsupported language"
        );
        let accent = self.branding.accent.as_bytes();
        ensure!(
            accent.len() == 7 && accent[0] == b'#' && accent[1..].iter().all(u8::is_ascii_hexdigit),
            "Expected branding.accent as #RRGGBB"
        );
        for link in &self.links {
            let url = url::Url::parse(&link.url)?;
            ensure!(
                single_line(&link.label) && matches!(url.scheme(), "http" | "https"),
                "Product links require a label and an HTTP(S) URL"
            );
        }
        for directory in self.data_directories.iter().chain(&self.full_removal_paths) {
            paths::relative(directory)?;
            ensure!(
                !paths::within(directory, paths::STATE),
                "Reserved data path"
            );
        }
        Ok(())
    }

    pub fn is_data(&self, path: &str) -> bool {
        self.data_directories
            .iter()
            .any(|directory| paths::within(path, directory))
    }
}

fn single_line(text: &str) -> bool {
    !text.trim().is_empty() && !text.chars().any(char::is_control)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageFile {
    pub path: String,
    pub length: u64,
    pub sha256: String,
    #[serde(default = "regular_mode")]
    pub unix_mode: u32,
}

fn regular_mode() -> u32 {
    0o644
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub format_version: u32,
    pub runtime: String,
    pub product: Product,
    pub entry_point: String,
    pub files: Vec<PackageFile>,
    pub assets: Vec<PackageFile>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedFile {
    pub path: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receipt {
    pub product_id: String,
    pub version: String,
    pub runtime: String,
    pub product: Product,
    pub entry_point: String,
    pub files: Vec<OwnedFile>,
    pub integrations: bool,
    pub desktop_shortcut: bool,
    pub menu_shortcut: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeInfo {
    pub format_version: u32,
    pub runtime: String,
    pub entry_point: String,
    #[serde(default)]
    pub native_aot: bool,
    #[serde(default)]
    pub implementation: Option<String>,
    #[serde(default = "classic")]
    pub template: String,
}

fn classic() -> String {
    CLASSIC.into()
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub integrations: bool,
    pub desktop_shortcut: bool,
    pub menu_shortcut: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            integrations: true,
            desktop_shortcut: true,
            menu_shortcut: true,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Progress<'a> {
    pub phase: &'static str,
    pub detail: &'a str,
    pub percent: u8,
}
