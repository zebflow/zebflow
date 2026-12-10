//! Permanent project configuration contract.
//!
//! The structures in this module own the repository format. Runtime services
//! continue to use [`ZebflowJson`], with explicit conversions at the boundary,
//! so ordinary Rust refactoring cannot silently change `repo/zebflow.yaml`.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::contracts::{ContractError, ContractKind, ContractMetadata, PlatformContract};
use crate::infra::execution::backend::ExecutionProfileKind;
use crate::infra::execution::placement::{
    ProjectRuntimeMode, ProjectRuntimeProfile, ResourceProfile, RuntimeResourceSpec,
};
use crate::platform::model::{
    DEFAULT_ALLOWED_FILE_EXTENSIONS, ProjectBootstrapPlan, ZebflowJson, ZebflowJsonAssistant,
    ZebflowJsonConfigs, ZebflowJsonData, ZebflowJsonDistribution, ZebflowJsonDistributionHub,
    ZebflowJsonFiles, ZebflowJsonGit, ZebflowJsonGitRemote, ZebflowJsonInitialDataDir,
    ZebflowJsonLayout, ZebflowJsonLocks, ZebflowJsonLogging, ZebflowJsonMetadata,
    ZebflowJsonPipelines, ZebflowJsonRwe, ZebflowJsonRweLibraryEntry, ZebflowJsonUploads,
    slug_segment,
};
use crate::zebfs::FileBackend;

/// Canonical repository filename for project configuration.
pub const PROJECT_CONFIGURATION_FILE: &str = "zebflow.yaml";
/// Previous repository filename accepted only by the explicit migration path.
pub const LEGACY_PROJECT_CONFIGURATION_FILE: &str = "zebflow.json";
/// Recovery copy stem retained by the explicit JSON-to-YAML migration,
/// combined with the migration date (`project-directory.md` §5) into
/// `data/recovery/zebflow-config-{date}.json`.
pub const PROJECT_CONFIGURATION_BACKUP_FILE: &str = "zebflow-config";

/// Canonical `zebflow.yaml` contract.
pub struct ProjectConfigurationContract;

impl PlatformContract for ProjectConfigurationContract {
    type Spec = ProjectConfigurationSpec;
    const KIND: ContractKind = ContractKind::ProjectConfiguration;

    fn validate(metadata: &ContractMetadata, spec: &Self::Spec) -> Result<(), ContractError> {
        if metadata.name != slug_segment(&metadata.name) {
            return Err(ContractError::invalid(
                "metadata.name must be a canonical project slug",
            ));
        }
        if metadata.version.is_some()
            || metadata.digest.is_some()
            || !metadata.annotations.is_empty()
        {
            return Err(ContractError::invalid(
                "ProjectConfiguration metadata contains only name",
            ));
        }
        spec.validate()
    }
}

/// Portable, non-secret project configuration stored under the contract envelope.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfigurationSpec {
    #[serde(default)]
    pub profile: ProjectProfileSpec,
    /// Repository layout. Unlike the other sections this one is omitted when it
    /// is empty, so a project that never declared a layout is not rewritten to
    /// carry an empty section it did not author.
    #[serde(default, skip_serializing_if = "is_default")]
    pub layout: ProjectLayoutSpec,
    #[serde(default)]
    pub rwe: ProjectRweSpec,
    #[serde(default)]
    pub pipelines: ProjectPipelinesSpec,
    #[serde(default)]
    pub runtime: ProjectRuntimeSpec,
    #[serde(default)]
    pub bootstrap: ProjectBootstrapSpec,
    #[serde(default)]
    pub git: ProjectGitSpec,
    #[serde(default)]
    pub assistant: ProjectAssistantSpec,
    #[serde(default)]
    pub locks: ProjectLocksSpec,
    /// Reserved for future project-wide data behavior. It never contains records.
    #[serde(default)]
    pub data: ProjectDataSpec,
    #[serde(default)]
    pub files: ProjectFilesSpec,
    #[serde(default)]
    pub distribution: ProjectDistributionSpec,
}

impl ProjectConfigurationSpec {
    fn validate(&self) -> Result<(), ContractError> {
        self.layout.validate()?;
        validate_text("spec.profile.title", &self.profile.title, 256, false)?;
        validate_text(
            "spec.profile.description",
            &self.profile.description,
            16_384,
            true,
        )?;
        for url in &self.rwe.allow_list {
            validate_http_pattern("spec.rwe.allow_list", url)?;
        }
        if self
            .rwe
            .allow_list
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != self.rwe.allow_list.len()
        {
            return Err(ContractError::invalid(
                "spec.rwe.allow_list must contain unique entries",
            ));
        }
        if let Some(base) = &self.rwe.deployment_asset_base {
            validate_http_or_root_path("spec.rwe.deployment_asset_base", base)?;
        }
        validate_browser_modules(&self.rwe.browser_modules)?;
        validate_library_overrides(&self.rwe.library_overrides)?;
        crate::rwe::core::analytics::check_table(self.rwe.analytics.google.as_deref(), &self.rwe.analytics.hosts)
            .map_err(|why| ContractError::invalid(format!("spec.rwe.analytics: {why}")))?;
        for (name, library) in &self.rwe.libraries {
            // `zeb/<name>`, or one word: a library uploaded to this project
            // (amendment 2026-11-19, `rwe-library-manifest` § Project libraries).
            let zeb = name.starts_with("zeb/") && is_safe_logical_name(name, true);
            if !zeb && !is_project_library_name(name) {
                return Err(ContractError::invalid(format!(
                    "spec.rwe.libraries key '{name}' must use the zeb/<name> form, or be one lowercase word for a project's own library"
                )));
            }
            validate_text("spec.rwe.libraries.*.version", &library.version, 128, false)?;
            if library.version.trim().is_empty() {
                return Err(ContractError::invalid(
                    "spec.rwe.libraries.*.version must not be empty",
                ));
            }
            // `hub` joined `offline`/`online` when the local hub gained
            // `rwe_library` packages: a hub-installed library is requested by
            // configuration and resolved against its installed copy.
            if !matches!(library.source.as_str(), "offline" | "online" | "hub") {
                return Err(ContractError::invalid(
                    "spec.rwe.libraries.*.source must be offline, online, or hub",
                ));
            }
        }
        if let Some(capture) = &self.pipelines.logging.trace_capture {
            capture.validate().map_err(|message| {
                ContractError::invalid(format!("spec.pipelines.logging.trace_capture: {message}"))
            })?;
        }
        if let Some(value) = self.pipelines.logging.max_invocations
            && !(1..=1000).contains(&value)
        {
            return Err(ContractError::invalid(
                "spec.pipelines.logging.max_invocations must be between 1 and 1000",
            ));
        }
        if let Some(value) = self.pipelines.logging.max_error_groups
            && !(1..=10_000).contains(&value)
        {
            return Err(ContractError::invalid(
                "spec.pipelines.logging.max_error_groups must be between 1 and 10000",
            ));
        }
        if let Some(value) = self.pipelines.logging.occurrence_ring
            && !(1..=100_000).contains(&value)
        {
            return Err(ContractError::invalid(
                "spec.pipelines.logging.occurrence_ring must be between 1 and 100000",
            ));
        }
        if let Some(value) = self.pipelines.node_timeout_secs
            && !(5..=3600).contains(&value)
        {
            return Err(ContractError::invalid(
                "spec.pipelines.node_timeout_secs must be between 5 and 3600",
            ));
        }

        if let Some(backend) = self.files.backend.as_deref() {
            FileBackend::parse(backend).map_err(|err| {
                ContractError::invalid(format!("spec.files.backend {}", err.message))
            })?;
        }

        validate_optional_mb(
            "spec.files.uploads.max_asset_size_mb",
            self.files.uploads.max_asset_size_mb,
            5,
        )?;
        validate_optional_mb(
            "spec.files.uploads.webhook_body_max_mb",
            self.files.uploads.webhook_body_max_mb,
            100,
        )?;
        validate_optional_mb(
            "spec.files.uploads.max_file_size_mb",
            self.files.uploads.max_file_size_mb,
            5,
        )?;

        if self.runtime.min_replicas == 0 {
            return Err(ContractError::invalid(
                "spec.runtime.min_replicas must be greater than zero",
            ));
        }
        if let Some(max) = self.runtime.max_replicas
            && max < self.runtime.min_replicas
        {
            return Err(ContractError::invalid(
                "spec.runtime.max_replicas must be greater than or equal to min_replicas",
            ));
        }
        let mut runtime_tags = std::collections::BTreeSet::new();
        for tag in &self.runtime.required_tags {
            if !is_safe_logical_name(tag, false) || !runtime_tags.insert(tag) {
                return Err(ContractError::invalid(
                    "spec.runtime.required_tags must contain unique logical names",
                ));
            }
        }
        match (
            self.runtime.resource_profile,
            self.runtime.custom_resources.as_ref(),
        ) {
            (ProjectResourceProfileSpec::Custom, None) => {
                return Err(ContractError::invalid(
                    "spec.runtime.custom_resources is required for the custom resource profile",
                ));
            }
            (ProjectResourceProfileSpec::Custom, Some(resources)) => {
                resources.validate()?;
            }
            (_, Some(_)) => {
                return Err(ContractError::invalid(
                    "spec.runtime.custom_resources is only allowed for the custom resource profile",
                ));
            }
            (_, None) => {}
        }

        validate_unique_paths("spec.bootstrap.activate", &self.bootstrap.activate, true)?;
        validate_git(&self.git.remote)?;
        for (path, value) in [
            (
                "spec.assistant.high_model_credential",
                self.assistant.high_model_credential.as_deref(),
            ),
            (
                "spec.assistant.general_model_credential",
                self.assistant.general_model_credential.as_deref(),
            ),
        ] {
            if let Some(value) = value {
                validate_identifier(path, value)?;
            }
        }
        validate_optional_range(
            "spec.assistant.max_steps",
            self.assistant.max_steps,
            1,
            1000,
        )?;
        validate_optional_range(
            "spec.assistant.max_replans",
            self.assistant.max_replans,
            0,
            64,
        )?;
        validate_optional_range(
            "spec.assistant.chat_history_pairs",
            self.assistant.chat_history_pairs,
            0,
            50,
        )?;
        validate_unique_paths("spec.locks.templates", &self.locks.templates, false)?;
        if !self.distribution.hub.entry_url.is_empty() {
            validate_http_or_root_path(
                "spec.distribution.hub.entry_url",
                &self.distribution.hub.entry_url,
            )?;
        }
        Ok(())
    }
}

fn validate_text(
    path: &str,
    value: &str,
    maximum: usize,
    allow_newlines: bool,
) -> Result<(), ContractError> {
    if value.len() > maximum
        || value.chars().any(|character| {
            character == '\0'
                || (character.is_control()
                    && (!allow_newlines || !matches!(character, '\n' | '\r' | '\t')))
        })
    {
        return Err(ContractError::invalid(format!(
            "{path} must be at most {maximum} bytes and contain no unsupported control characters"
        )));
    }
    Ok(())
}

fn validate_identifier(path: &str, value: &str) -> Result<(), ContractError> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(ContractError::invalid(format!(
            "{path} must contain only letters, numbers, dot, underscore, and hyphen"
        )));
    }
    Ok(())
}

/// A project library's name: one word, `[a-z][a-z0-9-]*`, at most 40, never
/// `zeb`-anything nor a word an import specifier already means.
pub fn is_project_library_name(value: &str) -> bool {
    const RESERVED: [&str; 8] = ["npm", "node", "jsr", "http", "https", "data", "blob", "file"];
    let mut bytes = value.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z'))
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && value.len() <= 40
        && !value.starts_with("zeb")
        && !RESERVED.contains(&value)
}

fn is_safe_logical_name(value: &str, allow_slash: bool) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'_' | b'.')
                || (allow_slash && byte == b'/')
        })
        && !value
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
}

fn validate_http_pattern(path: &str, value: &str) -> Result<(), ContractError> {
    if value.len() > 2048
        || value.chars().any(char::is_control)
        || !(value.starts_with("https://") || value.starts_with("http://"))
        || value.split_once("://").is_some_and(|(_, rest)| {
            rest.split('/')
                .next()
                .is_some_and(|authority| authority.contains('@'))
        })
    {
        return Err(ContractError::invalid(format!(
            "{path} entries must be HTTP(S) patterns without embedded credentials"
        )));
    }
    Ok(())
}

fn validate_http_or_root_path(path: &str, value: &str) -> Result<(), ContractError> {
    if value.starts_with('/') {
        if value.starts_with("//") || value.contains("..") || value.chars().any(char::is_control) {
            return Err(ContractError::invalid(format!(
                "{path} must be a normalized root-relative path"
            )));
        }
        return Ok(());
    }
    let url = reqwest::Url::parse(value)
        .map_err(|_| ContractError::invalid(format!("{path} must be HTTP(S) or root-relative")))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ContractError::invalid(format!(
            "{path} must be HTTP(S) without embedded credentials"
        )));
    }
    Ok(())
}

fn validate_git(remote: &ProjectGitRemoteSpec) -> Result<(), ContractError> {
    let empty =
        remote.credential_id.is_empty() && remote.repo_url.is_empty() && remote.branch.is_empty();
    if empty {
        return Ok(());
    }
    if remote.repo_url.is_empty() || remote.branch.is_empty() {
        return Err(ContractError::invalid(
            "spec.git.remote.repo_url and branch are required together",
        ));
    }
    if !remote.credential_id.is_empty() {
        validate_identifier("spec.git.remote.credential_id", &remote.credential_id)?;
    }
    validate_git_url(&remote.repo_url)?;
    validate_git_branch(&remote.branch)
}

fn validate_git_url(value: &str) -> Result<(), ContractError> {
    if value.len() > 2048 || value.chars().any(char::is_control) {
        return Err(ContractError::invalid(
            "spec.git.remote.repo_url is invalid",
        ));
    }
    if value.starts_with("git@") {
        if value.contains(':') && !value.contains(char::is_whitespace) {
            return Ok(());
        }
    }
    let url = reqwest::Url::parse(value)
        .map_err(|_| ContractError::invalid("spec.git.remote.repo_url is invalid"))?;
    let invalid_credentials =
        url.password().is_some() || (url.scheme() == "https" && !url.username().is_empty());
    // `file://` is a bare repository on this machine or a mounted volume — the
    // remote a test and an air-gapped instance use. It carries no credentials.
    if !matches!(url.scheme(), "https" | "ssh" | "file") || invalid_credentials {
        return Err(ContractError::invalid(
            "spec.git.remote.repo_url must use HTTPS, SSH or file:// without embedded credentials",
        ));
    }
    Ok(())
}

fn validate_git_branch(value: &str) -> Result<(), ContractError> {
    if !is_git_branch_name(value) {
        return Err(ContractError::invalid(
            "spec.git.remote.branch is not a valid Git branch name",
        ));
    }
    Ok(())
}

/// Whether `value` may be handed to git as a branch name. Beyond git's own
/// ref rules, a leading `-` is refused: git reads such an argument as an
/// option, and `--upload-pack=<program>` runs a program. Every caller that
/// takes a branch from a request checks it here before git sees it.
pub fn is_git_branch_name(value: &str) -> bool {
    let invalid = value.is_empty()
        || value.len() > 255
        || value.starts_with('-')
        || value.starts_with('.')
        || value.ends_with('.')
        || value.ends_with('/')
        || value.ends_with(".lock")
        || value.contains("..")
        || value.contains("@{")
        || value
            .chars()
            .any(|character| character.is_control() || " ~^:?*[\\".contains(character));
    !invalid
}

fn validate_optional_range(
    path: &str,
    value: Option<u32>,
    minimum: u32,
    maximum: u32,
) -> Result<(), ContractError> {
    if value.is_some_and(|value| value < minimum || value > maximum) {
        return Err(ContractError::invalid(format!(
            "{path} must be between {minimum} and {maximum}"
        )));
    }
    Ok(())
}

fn validate_unique_paths(
    path: &str,
    values: &[String],
    allow_glob: bool,
) -> Result<(), ContractError> {
    let mut seen = std::collections::BTreeSet::new();
    for value in values {
        let invalid_character = value.chars().any(|character| {
            character.is_control()
                || character == '\\'
                || (!allow_glob && matches!(character, '*' | '?' | '[' | ']'))
        });
        if value.is_empty()
            || value.len() > 1024
            || value.starts_with('/')
            || value
                .split('/')
                .any(|segment| segment == "." || segment == "..")
            || invalid_character
            || !seen.insert(value)
        {
            return Err(ContractError::invalid(format!(
                "{path} must contain unique, project-relative paths"
            )));
        }
    }
    Ok(())
}

/// Decodes the known pre-contract `zebflow.json` shape for explicit migration.
/// Normal project configuration reads never call this function.
pub fn decode_legacy_project_configuration(
    bytes: &[u8],
) -> Result<ProjectConfigurationSpec, ContractError> {
    let legacy: LegacyProjectConfiguration =
        serde_json::from_slice(bytes).map_err(ContractError::Json)?;
    if legacy.version != "1.0" {
        return Err(ContractError::invalid(format!(
            "unsupported legacy project configuration version '{}'",
            legacy.version
        )));
    }
    if !legacy.configs.pipelines.nodes.is_empty() {
        return Err(ContractError::invalid(
            "legacy configs.pipelines.nodes must be empty before migration",
        ));
    }
    let LegacyProjectConfigs {
        rwe,
        pipelines,
        runtime,
        bootstrap,
        git,
        assistant,
        locks,
        data,
        files,
    } = legacy.configs;
    let hub = match (legacy.distribution.marketplace, legacy.distribution.hub) {
        (Some(_), Some(_)) => {
            return Err(ContractError::invalid(
                "legacy distribution cannot contain both marketplace and hub",
            ));
        }
        (Some(value), None) | (None, Some(value)) => value,
        (None, None) => ZebflowJsonDistributionHub::default(),
    };
    let spec: ProjectConfigurationSpec = ZebflowJson {
        metadata: legacy.metadata,
        configs: ZebflowJsonConfigs {
            // The legacy shape has no layout section, so a migrated project
            // declares nothing and keeps the directories it already used.
            layout: ZebflowJsonLayout::default(),
            rwe,
            pipelines: ZebflowJsonPipelines {
                logging: pipelines.logging,
                node_timeout_secs: pipelines.node_timeout_secs,
            },
            runtime,
            bootstrap,
            git,
            assistant,
            locks,
            data,
            files,
        },
        distribution: ZebflowJsonDistribution { hub },
    }
    .into();
    spec.validate()?;
    Ok(spec)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyProjectConfiguration {
    version: String,
    #[serde(default)]
    metadata: ZebflowJsonMetadata,
    #[serde(default)]
    configs: LegacyProjectConfigs,
    #[serde(default)]
    distribution: LegacyProjectDistribution,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LegacyProjectConfigs {
    #[serde(default)]
    rwe: ZebflowJsonRwe,
    #[serde(default)]
    pipelines: LegacyProjectPipelines,
    #[serde(default)]
    runtime: ProjectRuntimeProfile,
    #[serde(default)]
    bootstrap: ProjectBootstrapPlan,
    #[serde(default)]
    git: ZebflowJsonGit,
    #[serde(default)]
    assistant: ZebflowJsonAssistant,
    #[serde(default)]
    locks: ZebflowJsonLocks,
    #[serde(default)]
    data: ZebflowJsonData,
    #[serde(default)]
    files: ZebflowJsonFiles,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LegacyProjectPipelines {
    #[serde(default)]
    logging: ZebflowJsonLogging,
    #[serde(default)]
    node_timeout_secs: Option<u64>,
    #[serde(default)]
    nodes: HashMap<String, Value>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LegacyProjectDistribution {
    #[serde(default)]
    marketplace: Option<ZebflowJsonDistributionHub>,
    #[serde(default)]
    hub: Option<ZebflowJsonDistributionHub>,
}

fn validate_optional_mb(path: &str, value: Option<u32>, minimum: u32) -> Result<(), ContractError> {
    if let Some(value) = value
        && !(minimum..=1024).contains(&value)
    {
        return Err(ContractError::invalid(format!(
            "{path} must be between {minimum} and 1024"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectProfileSpec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// Declared repository layout.
///
/// Every entry is optional. An absent entry resolves to the platform default in
/// [`ZebflowJsonLayout::resolve`], which is what keeps a project written before
/// this section existed on exactly the directories it already used.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectLayoutSpec {
    /// Source root: pipelines, pages, styles, and shared components. It is also
    /// the RWE template root, which is one directory today and not two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#static: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Directory holding the portable SQLite schema export.
    ///
    /// This is a separate entry from `schema` because the two exports are
    /// different documents produced by different engines, and a project may
    /// carry one without the other.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sqlite_schema: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_interfaces: Option<String>,
    /// Prefixes an install replays as initial data, each bound to one engine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_data: Option<Vec<ProjectInitialDataDirSpec>>,
    /// File extensions this project accepts inside `repo/`, without a dot.
    ///
    /// This is the one layout entry that is not a directory, and it belongs
    /// here for the same reason the directories do: it answers "what is this
    /// project's repository allowed to contain", and every consumer that has to
    /// agree on that already resolves through the same layout.
    ///
    /// Declaring it narrows the platform set. It cannot widen it -- an entry
    /// the platform does not allow is refused by name rather than ignored,
    /// because the install refusal built on this set is not overridable and a
    /// project that could widen it would be overriding it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_extensions: Option<Vec<String>>,
}

/// One initial-data prefix and the database engine that would replay it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectInitialDataDirSpec {
    pub path: String,
    pub engine: String,
}

/// Engine tokens the installer dispatches on. A prefix bound to anything else
/// would name a replay path that no code performs.
const INITIAL_DATA_ENGINES: &[&str] = &["sekejap", "sqlite"];

impl ProjectLayoutSpec {
    fn validate(&self) -> Result<(), ContractError> {
        for (path, value) in [
            ("spec.layout.source", self.source.as_deref()),
            ("spec.layout.r#static", self.r#static.as_deref()),
            ("spec.layout.docs", self.docs.as_deref()),
            ("spec.layout.schema", self.schema.as_deref()),
            ("spec.layout.sqlite_schema", self.sqlite_schema.as_deref()),
            (
                "spec.layout.node_interfaces",
                self.node_interfaces.as_deref(),
            ),
        ] {
            if let Some(value) = value {
                validate_layout_dir(path, value)?;
            }
        }
        self.validate_allowed_extensions()?;
        let Some(entries) = &self.initial_data else {
            return Ok(());
        };
        let mut seen = std::collections::BTreeSet::new();
        for entry in entries {
            validate_layout_dir("spec.layout.initial_data.*.path", &entry.path)?;
            if !INITIAL_DATA_ENGINES.contains(&entry.engine.as_str()) {
                return Err(ContractError::invalid(format!(
                    "spec.layout.initial_data.*.engine must be one of {}",
                    INITIAL_DATA_ENGINES.join(", ")
                )));
            }
            if !seen.insert(&entry.path) {
                return Err(ContractError::invalid(
                    "spec.layout.initial_data paths must be unique",
                ));
            }
        }
        Ok(())
    }

    /// Accepts a declared subset of the platform's extension set, refusing
    /// anything else by name.
    ///
    /// An unknown entry is refused rather than dropped so that a project cannot
    /// believe it accepts a file type no install would ever write, and a
    /// platform entry cannot be widened past what the install gate enforces.
    fn validate_allowed_extensions(&self) -> Result<(), ContractError> {
        let Some(declared) = &self.allowed_extensions else {
            return Ok(());
        };
        if declared.is_empty() {
            return Err(ContractError::invalid(
                "spec.layout.allowed_extensions must name at least one extension",
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in declared {
            if !DEFAULT_ALLOWED_FILE_EXTENSIONS.contains(&entry.as_str()) {
                return Err(ContractError::invalid(format!(
                    "spec.layout.allowed_extensions entry '{entry}' is not one of the \
                     extensions this platform accepts; the list may narrow the platform \
                     set and may not widen it"
                )));
            }
            if !seen.insert(entry) {
                return Err(ContractError::invalid(
                    "spec.layout.allowed_extensions entries must be unique",
                ));
            }
        }
        Ok(())
    }
}

/// `spec.rwe.library_overrides`: a built-in `zeb/<name>` library, replaced in
/// this project's pages by an entry of a library uploaded to it.
fn validate_library_overrides(overrides: &BTreeMap<String, ProjectRweLibraryOverrideSpec>) -> Result<(), ContractError> {
    for (name, with) in overrides {
        let path = format!("spec.rwe.library_overrides['{name}']");
        if !(name.starts_with("zeb/") && is_safe_logical_name(name, true)) {
            return Err(ContractError::invalid(format!("{path}: the key is the built-in library replaced, zeb/<name>")));
        }
        if !is_project_library_name(&with.library) {
            return Err(ContractError::invalid(format!("{path}.library names a library uploaded to this project")));
        }
        let bad_entry = with.entry.is_empty()
            || with.entry.len() > 256
            || with.entry.starts_with('/')
            || with.entry.contains('\\')
            || with.entry.split('/').any(|part| part.is_empty() || part == "." || part == "..");
        if bad_entry {
            return Err(ContractError::invalid(format!("{path}.entry names one entry of that library, such as three")));
        }
    }
    Ok(())
}

/// `spec.rwe.browser_modules`: each folder a plain directory, named once and
/// never inside another, with at least one entry pattern that stays inside it.
fn validate_browser_modules(folders: &[ProjectRweBrowserModulesSpec]) -> Result<(), ContractError> {
    for (index, folder) in folders.iter().enumerate() {
        let path = format!("spec.rwe.browser_modules[{index}]");
        if folder.path.is_empty() {
            return Err(ContractError::invalid(format!("{path}.path names a folder")));
        }
        validate_layout_dir(&format!("{path}.path"), &folder.path)?;
        if folder.entries.is_empty() {
            return Err(ContractError::invalid(format!("{path}.entries names at least one file a page may import")));
        }
        for (at, entry) in folder.entries.iter().enumerate() {
            let bad = entry.is_empty()
                || entry.len() > 512
                || entry.starts_with('/')
                || entry.contains('\\')
                || entry.split('/').any(|part| part.is_empty() || part == "." || part == "..");
            if bad {
                return Err(ContractError::invalid(format!(
                    "{path}.entries[{at}] must be a pattern inside the folder, such as main.ts or islands/*.ts"
                )));
            }
        }
        for other in &folders[..index] {
            let nested = folder.path == other.path
                || folder.path.starts_with(&format!("{}/", other.path))
                || other.path.starts_with(&format!("{}/", folder.path));
            if nested {
                return Err(ContractError::invalid(format!(
                    "{path}.path '{}' overlaps '{}'; a file belongs to one browser module folder",
                    folder.path, other.path
                )));
            }
        }
    }
    Ok(())
}

/// Accepts one normalized, project-relative directory.
///
/// Layout entries name directories that other paths are built on top of, so a
/// trailing slash or a traversal segment here would be inherited by every path
/// derived from it rather than failing at the one place it was written.
///
/// `HubPackage` records the layout a publisher's paths were produced by and
/// validates it through this same rule, because a package layout an install
/// would translate against has to be exactly as safe as one a project declares.
/// One layout directory: a normalized, project-relative path, or empty.
///
/// Empty names the repository root, and is how a project says a kind is not
/// gathered under a directory of its own — a pipeline, a page and a README
/// side by side at the top of the repository. It is the default for
/// `spec.layout.source`, so a project that declares nothing is a project with
/// no imposed folders at all.
pub(crate) fn validate_layout_dir(path: &str, value: &str) -> Result<(), ContractError> {
    if value.is_empty() {
        return Ok(());
    }
    let invalid = value.len() > 1024
        || value.starts_with('/')
        || value.ends_with('/')
        || value
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
        || value.chars().any(|character| {
            character.is_control()
                || character == '\\'
                || matches!(character, '*' | '?' | '[' | ']')
        });
    if invalid {
        return Err(ContractError::invalid(format!(
            "{path} must be a normalized, project-relative directory"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRweSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow_list: Vec<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub minify_html: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub strict_mode: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub libraries: BTreeMap<String, ProjectRweLibrarySpec>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_asset_base: Option<String>,
    /// Folders whose files are browser modules (`kinds/rwe-source` § Browser
    /// modules): built per entry, loaded by the browser, never run on the server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub browser_modules: Vec<ProjectRweBrowserModulesSpec>,
    /// Built-in libraries this project's pages load from a library uploaded to
    /// it instead (`rwe-library-manifest` § Overrides): `zeb/threejs` → an
    /// entry exporting every name the built-in one does.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub library_overrides: BTreeMap<String, ProjectRweLibraryOverrideSpec>,
    /// Analytics tags written into every page the project renders.
    #[serde(default, skip_serializing_if = "ProjectRweAnalyticsSpec::is_empty")]
    pub analytics: ProjectRweAnalyticsSpec,
}

/// `spec.rwe.analytics`: `google` is the default GA4 measurement id
/// (`G-EXAMPLE01`), `hosts` a public domain's own id or `""`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRweAnalyticsSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google: Option<String>,
    /// Domain → its own tag, `""` for none there (`discoverability.md` §1).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hosts: BTreeMap<String, String>,
}

impl ProjectRweAnalyticsSpec {
    fn is_empty(&self) -> bool {
        self.google.is_none() && self.hosts.is_empty()
    }
}

impl Default for ProjectRweSpec {
    fn default() -> Self {
        Self {
            allow_list: Vec::new(),
            minify_html: false,
            strict_mode: true,
            libraries: BTreeMap::new(),
            deployment_asset_base: None,
            browser_modules: Vec::new(),
            library_overrides: BTreeMap::new(),
            analytics: ProjectRweAnalyticsSpec::default(),
        }
    }
}

/// One browser module folder: where it is, and which of its files a page may
/// import (each becomes one script).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRweBrowserModulesSpec {
    /// Relative to the project's source folder (`spec.layout.source`).
    pub path: String,
    /// Patterns relative to the folder: `main.ts`, `islands/*.ts`.
    pub entries: Vec<String>,
}

/// One `spec.rwe.library_overrides` value: which uploaded library, and which
/// of its entries, stands in for the built-in library.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRweLibraryOverrideSpec {
    /// A library uploaded to this project, e.g. `threejs-r188`.
    pub library: String,
    /// One of its entries, e.g. `three`.
    pub entry: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRweLibrarySpec {
    pub version: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectPipelinesSpec {
    #[serde(default, skip_serializing_if = "is_default")]
    pub logging: ProjectPipelineLoggingSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectPipelineLoggingSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_invocations: Option<u32>,
    /// Distinct error groups kept per project; 1–10000, default 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_error_groups: Option<u32>,
    /// Occurrences remembered per error group; 1–100000, default 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence_ring: Option<u32>,
    /// Default capture bounds for node input/output previews. Pipelines may
    /// override individual fields; execution payloads are never compacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_capture: Option<crate::pipeline::trace_capture::TraceCaptureSettings>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProjectRuntimeModeSpec {
    #[default]
    Shared,
    Pinned,
    Dedicated,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProjectExecutionSpec {
    #[default]
    Resident,
    DockerJob,
    K8sJob,
    SparkSubmit,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProjectResourceProfileSpec {
    Tiny,
    #[default]
    Small,
    Medium,
    Large,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRuntimeSpec {
    #[serde(default, skip_serializing_if = "is_default")]
    pub mode: ProjectRuntimeModeSpec,
    #[serde(default, skip_serializing_if = "is_default")]
    pub execution: ProjectExecutionSpec,
    #[serde(default, skip_serializing_if = "is_default")]
    pub resource_profile: ProjectResourceProfileSpec,
    #[serde(default = "default_min_replicas", skip_serializing_if = "is_one")]
    pub min_replicas: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_replicas: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_resources: Option<ProjectRuntimeResourceSpec>,
}

impl Default for ProjectRuntimeSpec {
    fn default() -> Self {
        Self {
            mode: ProjectRuntimeModeSpec::Shared,
            execution: ProjectExecutionSpec::Resident,
            resource_profile: ProjectResourceProfileSpec::Small,
            min_replicas: 1,
            max_replicas: None,
            required_tags: Vec::new(),
            custom_resources: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectRuntimeResourceSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_request_millis: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_request_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_limit_millis: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral_disk_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accelerator_count: Option<u16>,
}

impl ProjectRuntimeResourceSpec {
    fn validate(&self) -> Result<(), ContractError> {
        if [
            self.cpu_request_millis,
            self.memory_request_mb,
            self.cpu_limit_millis,
            self.memory_limit_mb,
            self.ephemeral_disk_mb,
        ]
        .into_iter()
        .flatten()
        .any(|value| value == 0)
            || self.accelerator_count.is_some_and(|value| value == 0)
        {
            return Err(ContractError::invalid(
                "spec.runtime.custom_resources values must be greater than zero",
            ));
        }
        if let (Some(request), Some(limit)) = (self.cpu_request_millis, self.cpu_limit_millis)
            && request > limit
        {
            return Err(ContractError::invalid(
                "spec.runtime.custom_resources.cpu_request_millis must not exceed cpu_limit_millis",
            ));
        }
        if let (Some(request), Some(limit)) = (self.memory_request_mb, self.memory_limit_mb)
            && request > limit
        {
            return Err(ContractError::invalid(
                "spec.runtime.custom_resources.memory_request_mb must not exceed memory_limit_mb",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectBootstrapSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activate: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectGitSpec {
    #[serde(default, skip_serializing_if = "is_default")]
    pub remote: ProjectGitRemoteSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectGitRemoteSpec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub credential_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectAssistantSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_model_credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub general_model_credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_replans: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_history_pairs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectLocksSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub templates: Vec<String>,
}

/// Reserved v1 section for future data policy settings.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectDataSpec {}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectFilesSpec {
    /// The native store this project's files live in.
    ///
    /// This answers "where does this project keep its files", and it is the
    /// same word a FileRef carries in `backend`. It does not answer "which
    /// outside bucket may a pipeline read" -- an external S3 or MinIO bucket a
    /// pipeline talks to is a connection with a credential, chosen per
    /// pipeline, and bytes fetched from one still land in the native store.
    ///
    /// Optional. An absent entry resolves to [`FileBackend::default`], so a
    /// project that declares nothing keeps the store it always used and is not
    /// rewritten to carry a section it did not author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub uploads: ProjectUploadSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectUploadSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_asset_size_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webhook_body_max_mb: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_file_size_mb: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectDistributionSpec {
    #[serde(default)]
    pub hub: ProjectHubDistributionSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ProjectHubDistributionSpec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry_url: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub as_app: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub producer_enabled: bool,
}

impl From<ZebflowJson> for ProjectConfigurationSpec {
    fn from(value: ZebflowJson) -> Self {
        let default_uploads = ZebflowJsonUploads::default();
        Self {
            profile: ProjectProfileSpec {
                title: value.metadata.title,
                description: value.metadata.description,
            },
            layout: ProjectLayoutSpec {
                source: value.configs.layout.source,
                r#static: value.configs.layout.r#static,
                docs: value.configs.layout.docs,
                schema: value.configs.layout.schema,
                sqlite_schema: value.configs.layout.sqlite_schema,
                node_interfaces: value.configs.layout.node_interfaces,
                initial_data: value.configs.layout.initial_data.map(|entries| {
                    entries
                        .into_iter()
                        .map(|entry| ProjectInitialDataDirSpec {
                            path: entry.path,
                            engine: entry.engine,
                        })
                        .collect()
                }),
                allowed_extensions: value.configs.layout.allowed_extensions,
            },
            rwe: ProjectRweSpec {
                allow_list: value.configs.rwe.allow_list,
                minify_html: value.configs.rwe.minify_html,
                strict_mode: value.configs.rwe.strict_mode,
                libraries: value
                    .configs
                    .rwe
                    .libraries
                    .into_iter()
                    .map(|(name, item)| {
                        (
                            name,
                            ProjectRweLibrarySpec {
                                version: item.version,
                                source: item.source,
                            },
                        )
                    })
                    .collect(),
                deployment_asset_base: value.configs.rwe.deployment_asset_base,
                browser_modules: value
                    .configs
                    .rwe
                    .browser_modules
                    .into_iter()
                    .map(|folder| ProjectRweBrowserModulesSpec { path: folder.path, entries: folder.entries })
                    .collect(),
                library_overrides: value
                    .configs
                    .rwe
                    .library_overrides
                    .into_iter()
                    .map(|(name, with)| (name, ProjectRweLibraryOverrideSpec { library: with.library, entry: with.entry }))
                    .collect(),
                analytics: ProjectRweAnalyticsSpec { google: value.configs.rwe.analytics.google, hosts: value.configs.rwe.analytics.hosts },
            },
            pipelines: ProjectPipelinesSpec {
                logging: ProjectPipelineLoggingSpec {
                    max_invocations: value.configs.pipelines.logging.max_invocations,
                    max_error_groups: value.configs.pipelines.logging.max_error_groups,
                    occurrence_ring: value.configs.pipelines.logging.occurrence_ring,
                    trace_capture: value.configs.pipelines.logging.trace_capture,
                },
                node_timeout_secs: value.configs.pipelines.node_timeout_secs,
            },
            runtime: value.configs.runtime.into(),
            bootstrap: ProjectBootstrapSpec {
                activate: value.configs.bootstrap.activate,
            },
            git: ProjectGitSpec {
                remote: ProjectGitRemoteSpec {
                    credential_id: value.configs.git.remote.credential_id,
                    repo_url: value.configs.git.remote.repo_url,
                    branch: value.configs.git.remote.branch,
                },
            },
            assistant: ProjectAssistantSpec {
                high_model_credential: value.configs.assistant.high_model_credential,
                general_model_credential: value.configs.assistant.general_model_credential,
                max_steps: value.configs.assistant.max_steps,
                max_replans: value.configs.assistant.max_replans,
                chat_history_pairs: value.configs.assistant.chat_history_pairs,
                enabled: value.configs.assistant.enabled,
            },
            locks: ProjectLocksSpec {
                templates: value.configs.locks.templates,
            },
            data: ProjectDataSpec {},
            files: ProjectFilesSpec {
                backend: value.configs.files.backend,
                uploads: ProjectUploadSpec {
                    max_asset_size_mb: (value.configs.files.uploads.max_asset_size_mb
                        != default_uploads.max_asset_size_mb)
                        .then_some(value.configs.files.uploads.max_asset_size_mb),
                    webhook_body_max_mb: (value.configs.files.uploads.webhook_body_max_mb
                        != default_uploads.webhook_body_max_mb)
                        .then_some(value.configs.files.uploads.webhook_body_max_mb),
                    max_file_size_mb: value.configs.files.uploads.max_file_size_mb,
                },
            },
            distribution: ProjectDistributionSpec {
                hub: ProjectHubDistributionSpec {
                    entry_url: value.distribution.hub.entry_url,
                    as_app: value.distribution.hub.as_app,
                    producer_enabled: value.distribution.hub.producer_enabled,
                },
            },
        }
    }
}

impl From<ProjectConfigurationSpec> for ZebflowJson {
    fn from(value: ProjectConfigurationSpec) -> Self {
        let default_uploads = ZebflowJsonUploads::default();
        Self {
            metadata: ZebflowJsonMetadata {
                title: value.profile.title,
                description: value.profile.description,
            },
            configs: ZebflowJsonConfigs {
                layout: ZebflowJsonLayout {
                    source: value.layout.source,
                    r#static: value.layout.r#static,
                    docs: value.layout.docs,
                    schema: value.layout.schema,
                    sqlite_schema: value.layout.sqlite_schema,
                    node_interfaces: value.layout.node_interfaces,
                    initial_data: value.layout.initial_data.map(|entries| {
                        entries
                            .into_iter()
                            .map(|entry| ZebflowJsonInitialDataDir {
                                path: entry.path,
                                engine: entry.engine,
                            })
                            .collect()
                    }),
                    allowed_extensions: value.layout.allowed_extensions,
                },
                rwe: ZebflowJsonRwe {
                    allow_list: value.rwe.allow_list,
                    minify_html: value.rwe.minify_html,
                    strict_mode: value.rwe.strict_mode,
                    libraries: value
                        .rwe
                        .libraries
                        .into_iter()
                        .map(|(name, item)| {
                            (
                                name,
                                ZebflowJsonRweLibraryEntry {
                                    version: item.version,
                                    source: item.source,
                                },
                            )
                        })
                        .collect(),
                    deployment_asset_base: value.rwe.deployment_asset_base,
                    browser_modules: value
                        .rwe
                        .browser_modules
                        .into_iter()
                        .map(|folder| crate::platform::model::ZebflowJsonBrowserModules { path: folder.path, entries: folder.entries })
                        .collect(),
                    library_overrides: value
                        .rwe
                        .library_overrides
                        .into_iter()
                        .map(|(name, with)| (name, crate::platform::model::ZebflowJsonLibraryOverride { library: with.library, entry: with.entry }))
                        .collect(),
                    analytics: crate::platform::model::ZebflowJsonRweAnalytics { google: value.rwe.analytics.google, hosts: value.rwe.analytics.hosts },
                },
                pipelines: ZebflowJsonPipelines {
                    logging: ZebflowJsonLogging {
                        max_invocations: value.pipelines.logging.max_invocations,
                        max_error_groups: value.pipelines.logging.max_error_groups,
                        occurrence_ring: value.pipelines.logging.occurrence_ring,
                        trace_capture: value.pipelines.logging.trace_capture,
                    },
                    node_timeout_secs: value.pipelines.node_timeout_secs,
                },
                runtime: value.runtime.into(),
                bootstrap: ProjectBootstrapPlan {
                    activate: value.bootstrap.activate,
                },
                git: ZebflowJsonGit {
                    remote: ZebflowJsonGitRemote {
                        credential_id: value.git.remote.credential_id,
                        repo_url: value.git.remote.repo_url,
                        branch: value.git.remote.branch,
                    },
                },
                assistant: ZebflowJsonAssistant {
                    high_model_credential: value.assistant.high_model_credential,
                    general_model_credential: value.assistant.general_model_credential,
                    max_steps: value.assistant.max_steps,
                    max_replans: value.assistant.max_replans,
                    chat_history_pairs: value.assistant.chat_history_pairs,
                    enabled: value.assistant.enabled,
                },
                locks: ZebflowJsonLocks {
                    templates: value.locks.templates,
                },
                data: ZebflowJsonData {},
                files: ZebflowJsonFiles {
                    backend: value.files.backend,
                    uploads: ZebflowJsonUploads {
                        max_asset_size_mb: value
                            .files
                            .uploads
                            .max_asset_size_mb
                            .unwrap_or(default_uploads.max_asset_size_mb),
                        webhook_body_max_mb: value
                            .files
                            .uploads
                            .webhook_body_max_mb
                            .unwrap_or(default_uploads.webhook_body_max_mb),
                        max_file_size_mb: value.files.uploads.max_file_size_mb,
                    },
                },
            },
            distribution: ZebflowJsonDistribution {
                hub: ZebflowJsonDistributionHub {
                    entry_url: value.distribution.hub.entry_url,
                    as_app: value.distribution.hub.as_app,
                    producer_enabled: value.distribution.hub.producer_enabled,
                },
            },
        }
    }
}

impl From<ProjectRuntimeProfile> for ProjectRuntimeSpec {
    fn from(value: ProjectRuntimeProfile) -> Self {
        Self {
            mode: match value.mode {
                ProjectRuntimeMode::Shared => ProjectRuntimeModeSpec::Shared,
                ProjectRuntimeMode::Pinned => ProjectRuntimeModeSpec::Pinned,
                ProjectRuntimeMode::Dedicated => ProjectRuntimeModeSpec::Dedicated,
            },
            execution: match value.execution {
                ExecutionProfileKind::Resident => ProjectExecutionSpec::Resident,
                ExecutionProfileKind::DockerJob => ProjectExecutionSpec::DockerJob,
                ExecutionProfileKind::K8sJob => ProjectExecutionSpec::K8sJob,
                ExecutionProfileKind::SparkSubmit => ProjectExecutionSpec::SparkSubmit,
            },
            resource_profile: match value.resource_profile {
                ResourceProfile::Tiny => ProjectResourceProfileSpec::Tiny,
                ResourceProfile::Small => ProjectResourceProfileSpec::Small,
                ResourceProfile::Medium => ProjectResourceProfileSpec::Medium,
                ResourceProfile::Large => ProjectResourceProfileSpec::Large,
                ResourceProfile::Custom => ProjectResourceProfileSpec::Custom,
            },
            min_replicas: value.min_replicas,
            max_replicas: value.max_replicas,
            required_tags: value.required_tags,
            custom_resources: value.custom_resources.map(Into::into),
        }
    }
}

impl From<ProjectRuntimeSpec> for ProjectRuntimeProfile {
    fn from(value: ProjectRuntimeSpec) -> Self {
        Self {
            mode: match value.mode {
                ProjectRuntimeModeSpec::Shared => ProjectRuntimeMode::Shared,
                ProjectRuntimeModeSpec::Pinned => ProjectRuntimeMode::Pinned,
                ProjectRuntimeModeSpec::Dedicated => ProjectRuntimeMode::Dedicated,
            },
            execution: match value.execution {
                ProjectExecutionSpec::Resident => ExecutionProfileKind::Resident,
                ProjectExecutionSpec::DockerJob => ExecutionProfileKind::DockerJob,
                ProjectExecutionSpec::K8sJob => ExecutionProfileKind::K8sJob,
                ProjectExecutionSpec::SparkSubmit => ExecutionProfileKind::SparkSubmit,
            },
            resource_profile: match value.resource_profile {
                ProjectResourceProfileSpec::Tiny => ResourceProfile::Tiny,
                ProjectResourceProfileSpec::Small => ResourceProfile::Small,
                ProjectResourceProfileSpec::Medium => ResourceProfile::Medium,
                ProjectResourceProfileSpec::Large => ResourceProfile::Large,
                ProjectResourceProfileSpec::Custom => ResourceProfile::Custom,
            },
            min_replicas: value.min_replicas,
            max_replicas: value.max_replicas,
            required_tags: value.required_tags,
            custom_resources: value.custom_resources.map(Into::into),
        }
    }
}

impl From<RuntimeResourceSpec> for ProjectRuntimeResourceSpec {
    fn from(value: RuntimeResourceSpec) -> Self {
        Self {
            cpu_request_millis: value.cpu_request_millis,
            memory_request_mb: value.memory_request_mb,
            cpu_limit_millis: value.cpu_limit_millis,
            memory_limit_mb: value.memory_limit_mb,
            ephemeral_disk_mb: value.ephemeral_disk_mb,
            accelerator_count: value.accelerator_count,
        }
    }
}

impl From<ProjectRuntimeResourceSpec> for RuntimeResourceSpec {
    fn from(value: ProjectRuntimeResourceSpec) -> Self {
        Self {
            cpu_request_millis: value.cpu_request_millis,
            memory_request_mb: value.memory_request_mb,
            cpu_limit_millis: value.cpu_limit_millis,
            memory_limit_mb: value.memory_limit_mb,
            ephemeral_disk_mb: value.ephemeral_disk_mb,
            accelerator_count: value.accelerator_count,
        }
    }
}

const fn default_true() -> bool {
    true
}

const fn default_min_replicas() -> u32 {
    1
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_one(value: &u32) -> bool {
    *value == 1
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::contracts::{
        ContractMetadata, decode_contract_value, decode_contract_yaml, encode_contract,
        encode_contract_yaml,
    };
    use crate::platform::model::ResolvedProjectLayout;

    #[test]
    fn trace_capture_defaults_survive_runtime_and_yaml_roundtrip() {
        let mut spec = ProjectConfigurationSpec::default();
        let capture = crate::pipeline::trace_capture::TraceCaptureSettings {
            level: Some(crate::pipeline::trace_capture::CaptureLevel::Full),
            array_sample_count: Some(1),
            max_string_chars: Some(1024),
            max_depth: Some(4),
            max_node_bytes: Some(4096),
            max_run_bytes: Some(16384),
        };
        spec.pipelines.logging.trace_capture = Some(capture.clone());
        let runtime: ZebflowJson = spec.into();
        let restored: ProjectConfigurationSpec = runtime.into();
        assert_eq!(
            restored.pipelines.logging.trace_capture,
            Some(capture.clone())
        );
        let bytes = encode_contract_yaml::<ProjectConfigurationContract>(
            ContractMetadata::named("project"),
            restored,
        )
        .unwrap();
        let decoded = decode_contract_yaml::<ProjectConfigurationContract>(&bytes).unwrap();
        assert_eq!(decoded.spec.pipelines.logging.trace_capture, Some(capture));
    }

    /// An override survives the round trip through the runtime settings and
    /// YAML, and only a built-in name, a project library and an entry pass.
    #[test]
    fn library_overrides_roundtrip_and_are_checked() {
        let mut spec = ProjectConfigurationSpec::default();
        let with = ProjectRweLibraryOverrideSpec { library: "threejs-next".to_string(), entry: "three".to_string() };
        spec.rwe.library_overrides.insert("zeb/threejs".to_string(), with.clone());
        let runtime: ZebflowJson = spec.clone().into();
        let restored: ProjectConfigurationSpec = runtime.into();
        assert_eq!(restored.rwe.library_overrides.get("zeb/threejs"), Some(&with));
        let bytes = encode_contract_yaml::<ProjectConfigurationContract>(ContractMetadata::named("project"), restored).unwrap();
        let decoded = decode_contract_yaml::<ProjectConfigurationContract>(&bytes).unwrap();
        assert_eq!(decoded.spec.rwe.library_overrides.get("zeb/threejs"), Some(&with));

        for (key, library, entry) in [
            ("threejs", "threejs-next", "three"),
            ("zeb/threejs", "zeb-next", "three"),
            ("zeb/threejs", "threejs-next", ""),
            ("zeb/threejs", "threejs-next", "../three"),
        ] {
            let mut bad = spec.clone();
            bad.rwe.library_overrides =
                BTreeMap::from([(key.to_string(), ProjectRweLibraryOverrideSpec { library: library.to_string(), entry: entry.to_string() })]);
            assert!(
                encode_contract::<ProjectConfigurationContract>(ContractMetadata::named("project"), bad).is_err(),
                "{key} {library} {entry}"
            );
        }
    }

    /// `spec.rwe.analytics`: the default and the domain table read when
    /// written, absent when not (and not written back), refused when an id is
    /// not a GA4 measurement id or a key is not a domain.
    #[test]
    fn google_analytics_table_parses_roundtrips_and_is_checked() {
        let doc = |rwe: &str| format!("apiVersion: zebflow.com/v1\nkind: ProjectConfiguration\nmetadata:\n  name: site-a\nspec:\n  rwe:{rwe}\n");
        let table = "\n    analytics:\n      google: G-TEST12345\n      hosts:\n        '*.example.org': ''\n        lagu.example.com: G-TEST67890";
        let with = decode_contract_yaml::<ProjectConfigurationContract>(doc(table).as_bytes()).unwrap();
        assert_eq!(with.spec.rwe.analytics.google.as_deref(), Some("G-TEST12345"));
        assert_eq!(with.spec.rwe.analytics.hosts.get("lagu.example.com").map(String::as_str), Some("G-TEST67890"));
        assert_eq!(with.spec.rwe.analytics.hosts.get("*.example.org").map(String::as_str), Some(""));
        let runtime: ZebflowJson = with.spec.clone().into();
        assert_eq!(runtime.configs.rwe.analytics.hosts.len(), 2);
        let restored: ProjectConfigurationSpec = runtime.into();
        assert_eq!(restored, with.spec);
        let bytes = encode_contract_yaml::<ProjectConfigurationContract>(ContractMetadata::named("site-a"), restored).unwrap();
        let text = String::from_utf8_lossy(&bytes).to_string();
        assert!(text.contains("analytics:\n      google: G-TEST12345\n      hosts:"), "{text}");
        assert!(text.contains("lagu.example.com: G-TEST67890"), "{text}");

        let without = decode_contract_yaml::<ProjectConfigurationContract>(doc(" {}").as_bytes()).unwrap();
        assert_eq!(without.spec.rwe.analytics, ProjectRweAnalyticsSpec::default());
        let runtime: ZebflowJson = without.spec.into();
        assert!(runtime.configs.rwe.analytics.is_empty());
        let bytes = encode_contract_yaml::<ProjectConfigurationContract>(ContractMetadata::named("site-a"), runtime.into()).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("analytics"), "absent stays absent");

        let refuse = |google: Option<&str>, domain: &str, id: &str| {
            let mut spec = ProjectConfigurationSpec::default();
            spec.rwe.analytics.google = google.map(str::to_string);
            if !domain.is_empty() {
                spec.rwe.analytics.hosts.insert(domain.to_string(), id.to_string());
            }
            let refused = encode_contract_yaml::<ProjectConfigurationContract>(ContractMetadata::named("site-a"), spec);
            assert!(refused.is_err(), "{google:?} {domain} {id}");
            assert!(refused.unwrap_err().to_string().contains("spec.rwe.analytics"));
        };
        for bad in ["UA-12345-1", "G-test12345", "G-ABC", "", "G-TEST12345\"><script>"] {
            refuse(Some(bad), "", "");
        }
        refuse(None, "lagu.example.com", "UA-1");
        refuse(None, "Lagu.Example.com", "G-TEST67890");
        refuse(None, "localhost", "G-TEST67890");
        refuse(None, "https://example.org", "");
        assert!(decode_contract_yaml::<ProjectConfigurationContract>(doc("\n    analytics:\n      google: UA-12345-1").as_bytes()).is_err());
        assert!(decode_contract_yaml::<ProjectConfigurationContract>(doc("\n    analytics:\n      matomo: x").as_bytes()).is_err());
    }

    #[test]
    fn trace_capture_defaults_reject_invalid_limits() {
        let mut spec = ProjectConfigurationSpec::default();
        spec.pipelines.logging.trace_capture =
            Some(crate::pipeline::trace_capture::TraceCaptureSettings {
                max_node_bytes: Some(0),
                ..Default::default()
            });
        assert!(
            encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                spec,
            )
            .is_err()
        );
    }

    const COMPLETE_V1: &[u8] =
        include_bytes!("../../../tests/fixtures/contracts/project-configuration/v1-complete.yaml");
    const COMPLETE_LEGACY_V1: &[u8] = include_bytes!(
        "../../../tests/fixtures/contracts/project-configuration/legacy-1.0-complete.json"
    );
    const DECLARED_LAYOUT_V1: &[u8] =
        include_bytes!("../../../tests/fixtures/contracts/project-configuration/v1-layout.yaml");

    fn declared_layout() -> ProjectLayoutSpec {
        ProjectLayoutSpec {
            source: Some("src".to_string()),
            r#static: Some("src/static".to_string()),
            docs: Some("documentation".to_string()),
            schema: Some("db/schema".to_string()),
            sqlite_schema: Some("db/sqlite".to_string()),
            node_interfaces: Some("vendor/nodes".to_string()),
            initial_data: Some(vec![ProjectInitialDataDirSpec {
                path: "db/seeds".to_string(),
                engine: "sekejap".to_string(),
            }]),
            allowed_extensions: Some(
                ["tsx", "ts", "css", "json", "md"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
            ),
        }
    }

    #[test]
    fn an_undeclared_layout_resolves_to_the_hardcoded_platform_directories() {
        let document = decode_contract_yaml::<ProjectConfigurationContract>(COMPLETE_V1).unwrap();
        assert_eq!(document.spec.layout, ProjectLayoutSpec::default());

        let layout = ZebflowJson::from(document.spec).layout();
        // Undeclared means the repository itself: no imposed folders.
        assert_eq!(layout.source, "");
        assert_eq!(layout.r#static, "static");
        assert_eq!(layout.docs, "docs");
        assert_eq!(layout.schema, "schemas/sekejap");
        assert_eq!(layout.sqlite_schema, "schemas/sqlite");
        assert_eq!(layout.node_interfaces, "nodes");
        assert_eq!(
            layout
                .initial_data
                .iter()
                .map(|entry| (entry.path.as_str(), entry.engine.as_str()))
                .collect::<Vec<_>>(),
            [
                ("initial-data/sekejap", "sekejap"),
                ("initial-data/sqlite", "sqlite"),
                ("init/sekejap", "sekejap"),
                ("init/sqlite", "sqlite"),
                ("seeds/sekejap", "sekejap"),
                ("seeds/sqlite", "sqlite"),
            ]
        );
        assert_eq!(layout, ResolvedProjectLayout::platform_default());
    }

    #[test]
    fn declared_layout_fixture_roundtrips_byte_for_byte() {
        let document =
            decode_contract_yaml::<ProjectConfigurationContract>(DECLARED_LAYOUT_V1).unwrap();
        assert_eq!(document.spec.layout, declared_layout());
        assert_eq!(
            encode_contract_yaml::<ProjectConfigurationContract>(document.metadata, document.spec)
                .unwrap(),
            DECLARED_LAYOUT_V1
        );
    }

    #[test]
    fn a_declared_layout_survives_the_runtime_model_roundtrip() {
        let expected = ProjectConfigurationSpec {
            layout: declared_layout(),
            ..ProjectConfigurationSpec::default()
        };
        let runtime: ZebflowJson = expected.clone().into();
        assert_eq!(runtime.layout().source, "src");
        // Undeclared entries still resolve to the platform default.
        assert_eq!(runtime.layout().r#static, "src/static");
        assert_eq!(ProjectConfigurationSpec::from(runtime), expected);
    }

    #[test]
    fn unusable_layout_directories_and_engines_are_rejected() {
        let seed = |path: &str, engine: &str| ProjectInitialDataDirSpec {
            path: path.to_string(),
            engine: engine.to_string(),
        };
        for layout in [
            ProjectLayoutSpec {
                source: Some("/pipelines".to_string()),
                ..ProjectLayoutSpec::default()
            },
            ProjectLayoutSpec {
                source: Some("pipelines/".to_string()),
                ..ProjectLayoutSpec::default()
            },
            ProjectLayoutSpec {
                source: Some("../pipelines".to_string()),
                ..ProjectLayoutSpec::default()
            },
            ProjectLayoutSpec {
                r#static: Some("pipelines/*".to_string()),
                ..ProjectLayoutSpec::default()
            },
            ProjectLayoutSpec {
                initial_data: Some(vec![seed("seeds/mysql", "mysql")]),
                ..ProjectLayoutSpec::default()
            },
            ProjectLayoutSpec {
                initial_data: Some(vec![
                    seed("seeds/sekejap", "sekejap"),
                    seed("seeds/sekejap", "sqlite"),
                ]),
                ..ProjectLayoutSpec::default()
            },
        ] {
            assert!(
                encode_contract::<ProjectConfigurationContract>(
                    ContractMetadata::named("project"),
                    ProjectConfigurationSpec {
                        layout,
                        ..ProjectConfigurationSpec::default()
                    },
                )
                .is_err()
            );
        }
    }

    /// The extension list narrows the platform set and cannot widen it. A
    /// widening entry is refused by name rather than dropped, because a project
    /// that silently kept an extension no install would ever write would
    /// believe it accepted a file type the gate refuses.
    #[test]
    fn an_extension_list_may_narrow_the_platform_set_and_may_not_widen_it() {
        let with = |extensions: &[&str]| ProjectConfigurationSpec {
            layout: ProjectLayoutSpec {
                allowed_extensions: Some(
                    extensions.iter().map(|value| value.to_string()).collect(),
                ),
                ..ProjectLayoutSpec::default()
            },
            ..ProjectConfigurationSpec::default()
        };
        let encoded = |spec: ProjectConfigurationSpec| {
            encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                spec,
            )
        };

        encoded(with(&["tsx", "json"])).expect("a subset of the platform set is a narrowing");
        for refused in [
            vec!["tsx", "sh"],
            vec!["tsx", ".tsx"],
            vec!["tsx", "TSX"],
            vec!["tsx", "tsx"],
            vec![],
        ] {
            assert!(
                encoded(with(&refused)).is_err(),
                "accepted {refused:?}, which is not a narrowing of the platform set"
            );
        }
    }

    /// A project that declares nothing inherits the platform set whole, which
    /// is what keeps the install gate on for every project written before this
    /// entry existed.
    #[test]
    fn an_undeclared_extension_list_resolves_to_the_platform_set() {
        let layout = ProjectLayoutSpec::default();
        assert_eq!(layout.allowed_extensions, None);
        assert_eq!(
            ZebflowJson::from(ProjectConfigurationSpec {
                layout,
                ..ProjectConfigurationSpec::default()
            })
            .layout()
            .allowed_extensions,
            DEFAULT_ALLOWED_FILE_EXTENSIONS
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>()
        );
    }

    /// A project that declares nothing keeps the store it always used, and is
    /// not rewritten to carry an entry it did not author.
    #[test]
    fn an_undeclared_backend_resolves_to_the_local_store() {
        let spec = ProjectConfigurationSpec::default();
        assert_eq!(spec.files.backend, None);

        let runtime = ZebflowJson::from(spec);
        assert_eq!(runtime.configs.files.backend, None);
        assert_eq!(
            runtime.configs.files.effective_backend().unwrap(),
            FileBackend::Zebfs
        );

        let encoded = encode_contract_yaml::<ProjectConfigurationContract>(
            ContractMetadata::named("project"),
            ProjectConfigurationSpec::from(runtime),
        )
        .unwrap();
        assert!(
            !String::from_utf8(encoded).unwrap().contains("backend"),
            "an absent declaration must stay absent on rewrite"
        );
    }

    /// The declaration and the FileRef field name the same store, so the same
    /// word has to be accepted here that a stored FileRef already carries.
    #[test]
    fn a_declared_backend_survives_the_runtime_model_roundtrip() {
        let expected = ProjectConfigurationSpec {
            files: ProjectFilesSpec {
                backend: Some(crate::pipeline::nodes::shared::file_ref::BACKEND_ZEBFS.to_string()),
                ..ProjectFilesSpec::default()
            },
            ..ProjectConfigurationSpec::default()
        };
        let runtime: ZebflowJson = expected.clone().into();
        assert_eq!(
            runtime.configs.files.effective_backend().unwrap(),
            FileBackend::Zebfs
        );
        assert_eq!(ProjectConfigurationSpec::from(runtime), expected);
    }

    /// An unknown backend is refused by name with the accepted list, rather
    /// than defaulted -- a project whose bytes went to a store it did not
    /// declare is worse than a project that will not start.
    #[test]
    fn an_unknown_backend_is_refused_by_name() {
        let with = |backend: &str| ProjectConfigurationSpec {
            files: ProjectFilesSpec {
                backend: Some(backend.to_string()),
                ..ProjectFilesSpec::default()
            },
            ..ProjectConfigurationSpec::default()
        };
        encode_contract::<ProjectConfigurationContract>(
            ContractMetadata::named("project"),
            with("zebfs"),
        )
        .expect("the local backend is accepted by its declared name");

        for refused in ["ftp", "local", "ZebFS", "", "minio"] {
            let error = encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                with(refused),
            )
            .expect_err("only a backend this build can open is accepted");
            let message = error.to_string();
            assert!(message.contains("spec.files.backend"), "{message}");
            assert!(message.contains(&format!("'{refused}'")), "{message}");
            assert!(message.contains("accepted: zebfs"), "{message}");
        }
    }

    #[test]
    fn default_document_uses_the_permanent_section_layout() {
        let encoded = encode_contract::<ProjectConfigurationContract>(
            ContractMetadata::named("project-development"),
            ProjectConfigurationSpec::default(),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&encoded).unwrap();

        assert_eq!(value["apiVersion"], "zebflow.com/v1");
        assert_eq!(value["kind"], "ProjectConfiguration");
        assert_eq!(value["spec"]["data"], json!({}));
        assert_eq!(value["spec"]["distribution"]["hub"], json!({}));
        assert!(value["spec"].get("configs").is_none());
        assert!(value["spec"].get("settings").is_none());
    }

    #[test]
    fn complete_v1_fixture_is_canonical_and_roundtrips_byte_for_byte() {
        let document = decode_contract_yaml::<ProjectConfigurationContract>(COMPLETE_V1).unwrap();
        assert_eq!(document.metadata.name, "project-development");
        assert_eq!(document.spec.runtime.min_replicas, 2);
        assert_eq!(document.spec.files.uploads.webhook_body_max_mb, Some(512));
        assert_eq!(
            encode_contract_yaml::<ProjectConfigurationContract>(document.metadata, document.spec,)
                .unwrap(),
            COMPLETE_V1
        );
    }

    #[test]
    fn unknown_and_invalid_settings_are_rejected() {
        let unknown = json!({
            "apiVersion": "zebflow.com/v1",
            "kind": "ProjectConfiguration",
            "metadata": {"name": "project"},
            "spec": {"data": {"records": []}}
        });
        assert!(decode_contract_value::<ProjectConfigurationContract>(unknown).is_err());

        let invalid = json!({
            "apiVersion": "zebflow.com/v1",
            "kind": "ProjectConfiguration",
            "metadata": {"name": "project"},
            "spec": {"pipelines": {"node_timeout_secs": 1}}
        });
        assert!(decode_contract_value::<ProjectConfigurationContract>(invalid).is_err());
    }

    #[test]
    fn disk_and_runtime_models_roundtrip() {
        let document = decode_contract_yaml::<ProjectConfigurationContract>(COMPLETE_V1).unwrap();
        let expected = document.spec;
        let runtime: ZebflowJson = expected.clone().into();
        let restored = ProjectConfigurationSpec::from(runtime);
        assert_eq!(restored, expected);
    }

    #[test]
    fn runtime_defaults_match_frozen_contract_defaults() {
        let runtime = ZebflowJson::default();
        let runtime_spec = ProjectConfigurationSpec::from(runtime);
        assert_eq!(runtime_spec, ProjectConfigurationSpec::default());
    }

    #[test]
    fn assistant_limits_match_the_settings_interface() {
        let mut spec = ProjectConfigurationSpec::default();
        spec.assistant.max_steps = Some(1);
        spec.assistant.max_replans = Some(0);
        spec.assistant.chat_history_pairs = Some(0);
        assert!(
            encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                spec.clone(),
            )
            .is_ok()
        );

        spec.assistant.max_replans = Some(65);
        assert!(
            encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                spec,
            )
            .is_err()
        );
    }

    #[test]
    fn explicit_legacy_decoder_maps_data_and_marketplace() {
        let legacy = br#"{
            "version":"1.0",
            "metadata":{"title":"Legacy","description":""},
            "configs":{"data":{},"pipelines":{"nodes":{}}},
            "distribution":{"marketplace":{"as_app":true}}
        }"#;
        let migrated = decode_legacy_project_configuration(legacy).unwrap();
        assert_eq!(migrated.profile.title, "Legacy");
        assert!(migrated.distribution.hub.as_app);
        assert_eq!(migrated.data, ProjectDataSpec {});
    }

    #[test]
    fn complete_legacy_fixture_preserves_every_owned_section() {
        let migrated = decode_legacy_project_configuration(COMPLETE_LEGACY_V1).unwrap();
        assert_eq!(migrated.profile.title, "Legacy Project");
        assert_eq!(migrated.rwe.libraries["zeb/deckgl"].version, "bridge-0.1");
        assert_eq!(migrated.runtime.min_replicas, 2);
        assert_eq!(migrated.runtime.max_replicas, Some(4));
        assert_eq!(migrated.bootstrap.activate, ["pipelines/main.zf.json"]);
        assert_eq!(migrated.files.uploads.webhook_body_max_mb, Some(512));
        assert!(migrated.distribution.hub.as_app);
    }

    #[test]
    fn project_metadata_is_identity_only() {
        for metadata in [
            ContractMetadata {
                version: Some("1.0.0".to_string()),
                ..ContractMetadata::named("project")
            },
            ContractMetadata {
                digest: Some(format!("sha256:{}", "0".repeat(64))),
                ..ContractMetadata::named("project")
            },
            ContractMetadata {
                annotations: [("owner".to_string(), "team".to_string())]
                    .into_iter()
                    .collect(),
                ..ContractMetadata::named("project")
            },
        ] {
            assert!(
                encode_contract::<ProjectConfigurationContract>(
                    metadata,
                    ProjectConfigurationSpec::default()
                )
                .is_err()
            );
        }
    }

    #[test]
    fn secret_bearing_urls_and_ambiguous_lists_are_rejected() {
        let mut spec = ProjectConfigurationSpec::default();
        spec.git.remote.repo_url = "https://token@git.example.com/project.git".to_string();
        spec.git.remote.branch = "main".to_string();
        assert!(
            encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                spec
            )
            .is_err()
        );

        for branch in ["--upload-pack=touch /tmp/x", "-b", "main..x", ".hidden"] {
            let mut spec = ProjectConfigurationSpec::default();
            spec.git.remote.repo_url = "https://git.example.com/project.git".to_string();
            spec.git.remote.branch = branch.to_string();
            assert!(
                encode_contract::<ProjectConfigurationContract>(
                    ContractMetadata::named("project"),
                    spec
                )
                .is_err(),
                "branch {branch:?} must be refused"
            );
        }
        assert!(is_git_branch_name("feature/a-b"));

        let mut spec = ProjectConfigurationSpec::default();
        spec.rwe.allow_list = vec![
            "https://cdn.example.com/*".to_string(),
            "https://cdn.example.com/*".to_string(),
        ];
        assert!(
            encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                spec
            )
            .is_err()
        );

        let mut spec = ProjectConfigurationSpec::default();
        spec.rwe.libraries.insert(
            "zeb/deckgl".to_string(),
            ProjectRweLibrarySpec {
                version: " ".to_string(),
                source: "offline".to_string(),
            },
        );
        assert!(
            encode_contract::<ProjectConfigurationContract>(
                ContractMetadata::named("project"),
                spec
            )
            .is_err()
        );
    }
}
