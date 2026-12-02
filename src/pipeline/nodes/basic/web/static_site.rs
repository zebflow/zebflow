//! Shared static-site artifact helpers for static-producing web nodes.
//!
//! This layer does not publish content. It only organizes generated artifacts
//! into one coherent site tree and records a manifest so multiple generators can
//! cooperate on the same static root.

use std::collections::{BTreeSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::pipeline::PipelineError;
use crate::platform::web::embedded::{PLATFORM_LIBRARY_ASSETS, platform_public_asset};
use crate::zebfs::ZebFs;

/// The file every generator of one site root shares, inside that root.
pub const SITE_MANIFEST_FILE: &str = ".zebflow-static-site.json";

/// One generated site's place in the project's store.
///
/// Every page, asset and manifest goes through the project's one active
/// backend — local disk or a bucket — never a path on this machine's disk, so
/// a project whose files live in a bucket gets its site in that bucket.
pub struct SiteStore<'a> {
    pub store: &'a ZebFs,
    /// The folder the site lives in, relative to the store; empty for the
    /// store's top level.
    pub root_rel: String,
}

impl SiteStore<'_> {
    pub fn key(&self, rel: &str) -> String {
        let rel = rel.trim_start_matches('/');
        let root = self.root_rel.trim_matches('/');
        if root.is_empty() {
            rel.to_string()
        } else {
            format!("{root}/{rel}")
        }
    }

    /// Writes `bytes` unless the object already holds exactly them: a run
    /// that changes nothing leaves the store as it was (`--on-conflict skip`
    /// is then a true no-op, and a bucket sees no needless PUTs).
    pub fn put(&self, rel: &str, bytes: &[u8]) -> Result<(), PipelineError> {
        let key = self.key(rel);
        let unchanged = self.store.head(&key).is_ok_and(|stat| stat.size == bytes.len() as u64)
            && self.get(rel).ok().flatten().is_some_and(|stored| stored == bytes);
        if unchanged {
            return Ok(());
        }
        self.store.put(&key, bytes).map(|_| ()).map_err(|err| {
            PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_WRITE",
                format!("failed writing '{key}': {err}"),
            )
        })
    }

    /// The object's bytes, or `None` when there is no such object.
    pub fn get(&self, rel: &str) -> Result<Option<Vec<u8>>, PipelineError> {
        let key = self.key(rel);
        match self.store.head(&key) {
            Ok(_) => crate::pipeline::nodes::shared::project_store::read_capped(self.store, &key, "FW_NODE_WEB_SITE_GENERATE_READ").map(Some),
            Err(err) if err.code == "ZEBFS_NOT_FOUND" => Ok(None),
            Err(err) => Err(PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_READ",
                format!("failed reading '{key}': {err}"),
            )),
        }
    }

    pub fn delete(&self, rel: &str) -> Result<(), PipelineError> {
        let key = self.key(rel);
        match self.store.delete(&key) {
            Ok(()) => Ok(()),
            Err(err) if err.code == "ZEBFS_NOT_FOUND" => Ok(()),
            Err(err) => Err(PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_DELETE",
                format!("failed deleting stale file '{key}': {err}"),
            )),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StaticTemplateGroup {
    pub template: String,
    pub asset_group: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StaticPageRecord {
    pub path: String,
    pub route: String,
    pub template: String,
    pub asset_group: String,
    pub generator: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StaticAssetRecord {
    pub path: String,
    pub source_url: String,
    pub kind: String,
    pub content_hash: String,
    pub asset_group: String,
}

#[derive(Debug, Clone)]
pub struct StaticAssetSources<'a> {
    pub owner: Option<&'a str>,
    pub project: Option<&'a str>,
    pub project_asset_root_abs: Option<&'a Path>,
}

#[derive(Debug, Clone)]
pub struct LocalizedStaticHtml {
    pub html: String,
    pub assets: Vec<StaticAssetRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StaticSiteManifest {
    pub version: u32,
    pub site_root: String,
    pub deploy_base_url: Option<String>,
    pub deploy_base_path: String,
    pub updated_at_unix: u64,
    pub generators: Vec<String>,
    pub templates: Vec<StaticTemplateGroup>,
    pub pages: Vec<StaticPageRecord>,
    pub assets: Vec<StaticAssetRecord>,
}

impl StaticSiteManifest {
    fn new(site_root: String, deploy_base_url: Option<String>, deploy_base_path: String) -> Self {
        Self {
            version: 1,
            site_root,
            deploy_base_url,
            deploy_base_path,
            updated_at_unix: now_unix(),
            generators: Vec::new(),
            templates: Vec::new(),
            pages: Vec::new(),
            assets: Vec::new(),
        }
    }
}

pub fn normalize_site_root_rel_path(raw: &str) -> Result<String, PipelineError> {
    let mut parts = Vec::new();
    for part in raw.trim().replace('\\', "/").split('/') {
        let part = part.trim();
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains('\0') {
            return Err(PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_ROOT",
                "--folder must stay inside the store",
            ));
        }
        parts.push(part.to_string());
    }
    if parts.is_empty() {
        return Err(PipelineError::new(
            "FW_NODE_WEB_SITE_GENERATE_ROOT",
            "--folder must not be empty",
        ));
    }
    Ok(parts.join("/"))
}

pub fn normalize_page_output_path(raw: &str) -> Result<String, PipelineError> {
    let mut parts = Vec::new();
    for part in raw.trim().replace('\\', "/").split('/') {
        let part = part.trim();
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains('\0') {
            return Err(PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_OUTPUT_PATH",
                "--path must stay inside the site folder",
            ));
        }
        parts.push(part.to_string());
    }
    if parts.is_empty() {
        return Err(PipelineError::new(
            "FW_NODE_WEB_SITE_GENERATE_OUTPUT_PATH",
            "--path must not be empty",
        ));
    }
    Ok(parts.join("/"))
}

pub fn page_rel_path_from_site_root(
    site_root_rel: &str,
    page_output_path: &str,
) -> Result<String, PipelineError> {
    let page_output_path = normalize_page_output_path(page_output_path)?;
    Ok(format!(
        "{}/{}",
        site_root_rel.trim_end_matches('/'),
        page_output_path
    ))
}

pub fn site_manifest_rel_path(site_root_rel: &str) -> String {
    format!("{}/{SITE_MANIFEST_FILE}", site_root_rel.trim_end_matches('/'))
}

/// The origin a site folder is served on: the origin of the first `serve`
/// entry of the `public_execute` rule covering it (`node-conventions.md` §7).
/// A site with no such rule has no origin, and writes host-relative links
/// only. An origin is scheme, host and port: a mount path is not part of it
/// (the base path carries it).
pub fn site_origin(
    platform: Option<&std::sync::Arc<crate::platform::services::PlatformService>>,
    owner: &str,
    project: &str,
    site_root: &str,
) -> Option<String> {
    let layout = platform?.file.ensure_project_layout(owner, project).ok()?;
    let (_, rule) = crate::platform::services::zebfs_acl::effective_rule(&layout.data_store_dir(), site_root).ok()??;
    if rule.access != crate::zebfs::acl::ZebFsAccess::PublicExecute {
        return None;
    }
    normalize_deploy_base_url(rule.serve.first().map(|entry| crate::zebfs::acl::serve_origin(entry)))
}

/// Where a site's pages answer on its serve address: the mount path of the
/// rule's `serve` entry, then the site folder's place under the folder the
/// `public_execute` rule is set on. A served `site` with the docs written to
/// `site/docs` answers them at `/docs/`; the same rule mounted at `/learn/`
/// answers them at `/learn/docs/`; a site folder not served yet answers at `/`.
pub fn site_base_path(
    platform: Option<&std::sync::Arc<crate::platform::services::PlatformService>>,
    owner: &str,
    project: &str,
    site_root: &str,
) -> String {
    let served = platform.and_then(|platform| {
        let layout = platform.file.ensure_project_layout(owner, project).ok()?;
        let (folder, rule) = crate::platform::services::zebfs_acl::effective_rule(&layout.data_store_dir(), site_root).ok()??;
        if rule.access != crate::zebfs::acl::ZebFsAccess::PublicExecute {
            return None;
        }
        let mount = rule.serve.first().map(|entry| crate::zebfs::acl::serve_mount_path(entry).to_string()).unwrap_or_else(|| "/".to_string());
        Some((folder, mount))
    });
    match served {
        Some((folder, mount)) => join_base(&mount, &base_path_under(Some(&folder), site_root)),
        None => base_path_under(None, site_root),
    }
}

/// A mount path and a base path under it: `/learn/` and `/docs/` make
/// `/learn/docs/`. Both start and end with `/`.
fn join_base(mount: &str, below: &str) -> String {
    format!("{}{}", mount.trim_end_matches('/'), below)
}

/// `site_root`'s path below `served`, as a base path: `/`, or `/docs/`.
pub fn base_path_under(served: Option<&str>, site_root: &str) -> String {
    let root = site_root.trim_matches('/');
    let below = served
        .map(|served| served.trim_matches('/'))
        .and_then(|served| if served.is_empty() { Some(root) } else { root.strip_prefix(served).filter(|rest| rest.is_empty() || rest.starts_with('/')) })
        .map(|rest| rest.trim_matches('/'))
        .unwrap_or("");
    if below.is_empty() { "/".to_string() } else { format!("/{below}/") }
}

pub fn normalize_deploy_base_url(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_end_matches('/').to_string())
}

pub fn normalize_deploy_base_path(
    raw: Option<&str>,
    default_base_path: &str,
) -> Result<String, PipelineError> {
    let source = raw.unwrap_or(default_base_path);
    let mut parts = Vec::new();
    for part in source
        .trim()
        .trim_matches('/')
        .replace('\\', "/")
        .split('/')
    {
        let trimmed = part.trim();
        if trimmed.is_empty() || trimmed == "." {
            continue;
        }
        if trimmed == ".." || trimmed.contains('\0') {
            return Err(PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_DEPLOY_BASE_PATH",
                "deploy_base_path must stay inside the generated site URL space",
            ));
        }
        parts.push(trimmed.to_string());
    }
    if parts.is_empty() {
        Ok("/".to_string())
    } else {
        Ok(format!("/{}", parts.join("/")))
    }
}

pub fn route_path_for_output_path(
    deploy_base_path: &str,
    page_output_path: &str,
) -> Result<String, PipelineError> {
    let page_output_path = normalize_page_output_path(page_output_path)?;
    let base = if deploy_base_path == "/" {
        String::new()
    } else {
        normalize_deploy_base_path(Some(deploy_base_path), "/")?
            .trim_end_matches('/')
            .to_string()
    };

    let route_suffix = if page_output_path == "index.html" {
        "/".to_string()
    } else if let Some(prefix) = page_output_path.strip_suffix("/index.html") {
        format!("/{prefix}/")
    } else {
        format!("/{}", page_output_path)
    };

    if base.is_empty() {
        Ok(route_suffix)
    } else if route_suffix == "/" {
        Ok(format!("{base}/"))
    } else {
        Ok(format!("{base}{route_suffix}"))
    }
}

pub fn absolute_deploy_url(base_url: Option<&str>, route_path: &str) -> Option<String> {
    normalize_deploy_base_url(base_url).map(|base| format!("{base}{route_path}"))
}

/// The platform asset URLs a rendered page links, each with where its copy
/// lives inside the site.
fn page_asset_origins(
    html: &str,
    asset_sources: &StaticAssetSources<'_>,
) -> Result<Vec<(String, AssetOrigin)>, PipelineError> {
    collect_static_asset_refs(html, asset_sources.owner, asset_sources.project)
        .into_iter()
        .map(|asset_url| {
            let origin = AssetOrigin::from_url(&asset_url, asset_sources.owner, asset_sources.project).ok_or_else(|| {
                PipelineError::new(
                    "FW_NODE_WEB_SITE_GENERATE_ASSET_URL",
                    format!("unsupported static asset reference '{asset_url}'"),
                )
            })?;
            Ok((asset_url, origin))
        })
        .collect()
}

/// The page's HTML with every platform asset URL pointed at its copy under
/// `_assets/`, relative to the page — without writing anything, so a caller
/// can decide about a conflict before the first byte lands
/// ([`localize_static_html_assets`] writes the copies).
pub fn relink_static_html(
    page_output_path: &str,
    html: &str,
    asset_sources: &StaticAssetSources<'_>,
) -> Result<String, PipelineError> {
    let origins = page_asset_origins(html, asset_sources)?;
    if origins.is_empty() {
        return Ok(html.to_string());
    }
    let page_output_path = normalize_page_output_path(page_output_path)?;
    let mut rewritten = html.to_string();
    for (asset_url, origin) in origins {
        rewritten = rewritten.replace(&asset_url, &relative_href(&page_output_path, &origin.local_rel_path()));
    }
    Ok(rewritten)
}

/// [`relink_static_html`], and the copies it links written under `_assets/`.
pub fn localize_static_html_assets(
    site: &SiteStore<'_>,
    page_output_path: &str,
    html: &str,
    asset_sources: StaticAssetSources<'_>,
    asset_group: &str,
) -> Result<LocalizedStaticHtml, PipelineError> {
    let mut asset_records = Vec::new();
    let mut written = BTreeSet::new();
    for (_, origin) in page_asset_origins(html, &asset_sources)? {
        materialize_asset(site, &origin, &asset_sources, asset_group, &mut written, &mut asset_records)?;
    }
    asset_records.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(LocalizedStaticHtml {
        html: relink_static_html(page_output_path, html, &asset_sources)?,
        assets: asset_records,
    })
}

pub fn asset_group_id(template_rel_path: &str, template_markup: &str) -> String {
    let mut hasher = DefaultHasher::new();
    template_rel_path.hash(&mut hasher);
    template_markup.hash(&mut hasher);
    format!("tpl-{:016x}", hasher.finish())
}

/// Records one generation in the site's manifest.
///
/// `whole_template` says `pages` is every page the template builds (a docs
/// build): a page the manifest lists under that template and this build did
/// not produce is no longer generated, so its record and its file go — the
/// site serves what its source holds, nothing left over. Pruning keys on the
/// template, not on its asset group: the group is a hash of the markup, so
/// keying on it stranded every earlier page and asset after a template edit.
/// Assets the build no longer links go with them: those of this build's group,
/// and those of the template's previous group once no page uses that group.
pub fn update_site_manifest(
    site: &SiteStore<'_>,
    site_root_rel: &str,
    deploy_base_url: Option<&str>,
    deploy_base_path: &str,
    generator_kind: &str,
    template_rel_path: &str,
    asset_group: &str,
    pages: &[StaticPageRecord],
    assets: &[StaticAssetRecord],
    whole_template: bool,
) -> Result<StaticSiteManifest, PipelineError> {
    let deploy_base_url = normalize_deploy_base_url(deploy_base_url);
    let deploy_base_path = normalize_deploy_base_path(Some(deploy_base_path), "/")?;
    let previous = site.get(SITE_MANIFEST_FILE)?;
    let mut manifest = if let Some(raw) = &previous {
        serde_json::from_slice::<StaticSiteManifest>(raw).unwrap_or_else(|_| {
            StaticSiteManifest::new(
                site_root_rel.to_string(),
                deploy_base_url.clone(),
                deploy_base_path.clone(),
            )
        })
    } else {
        StaticSiteManifest::new(
            site_root_rel.to_string(),
            deploy_base_url.clone(),
            deploy_base_path.clone(),
        )
    };

    manifest.site_root = site_root_rel.to_string();
    manifest.deploy_base_url = deploy_base_url;
    manifest.deploy_base_path = deploy_base_path;
    // Kept until the end: a manifest whose content did not change keeps its
    // time and is not written again.
    let previous_updated_at = manifest.updated_at_unix;

    if !manifest
        .generators
        .iter()
        .any(|value| value == generator_kind)
    {
        manifest.generators.push(generator_kind.to_string());
        manifest.generators.sort();
    }

    let template_group = StaticTemplateGroup {
        template: template_rel_path.to_string(),
        asset_group: asset_group.to_string(),
    };
    let previous_group = manifest
        .templates
        .iter()
        .find(|item| item.template == template_rel_path && item.asset_group != asset_group)
        .map(|item| item.asset_group.clone());
    if let Some(existing) = manifest
        .templates
        .iter_mut()
        .find(|item| item.template == template_group.template)
    {
        *existing = template_group;
    } else {
        manifest.templates.push(template_group);
        manifest
            .templates
            .sort_by(|a, b| a.template.cmp(&b.template));
    }

    if whole_template {
        let incoming_paths = pages
            .iter()
            .map(|page| page.path.as_str())
            .collect::<BTreeSet<_>>();
        let gone = manifest
            .pages
            .iter()
            .filter(|page| page.template == template_rel_path && !incoming_paths.contains(page.path.as_str()))
            .map(|page| page.path.clone())
            .collect::<Vec<_>>();
        for path in &gone {
            site.delete(path)?;
        }
        manifest
            .pages
            .retain(|page| page.template != template_rel_path || incoming_paths.contains(page.path.as_str()));
    }

    for page in pages {
        if let Some(existing) = manifest
            .pages
            .iter_mut()
            .find(|item| item.path == page.path)
        {
            *existing = page.clone();
        } else {
            manifest.pages.push(page.clone());
        }
    }
    manifest.pages.sort_by(|a, b| a.path.cmp(&b.path));

    if whole_template {
        let incoming_asset_paths = assets
            .iter()
            .map(|asset| asset.path.as_str())
            .collect::<BTreeSet<_>>();
        let retired_group = previous_group.filter(|group| !manifest.pages.iter().any(|page| &page.asset_group == group));
        let stale = |asset: &StaticAssetRecord| {
            (asset.asset_group == asset_group || Some(&asset.asset_group) == retired_group.as_ref())
                && !incoming_asset_paths.contains(asset.path.as_str())
        };
        let stale_asset_paths = manifest
            .assets
            .iter()
            .filter(|asset| stale(asset))
            .map(|asset| asset.path.clone())
            .collect::<Vec<_>>();
        for stale_path in &stale_asset_paths {
            site.delete(stale_path)?;
        }
        manifest.assets.retain(|asset| !stale(asset));
    }

    for asset in assets {
        if let Some(existing) = manifest
            .assets
            .iter_mut()
            .find(|item| item.path == asset.path)
        {
            *existing = asset.clone();
        } else {
            manifest.assets.push(asset.clone());
        }
    }
    manifest.assets.sort_by(|a, b| a.path.cmp(&b.path));

    let serialize = |manifest: &StaticSiteManifest| {
        serde_json::to_vec_pretty(manifest).map_err(|err| {
            PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_MANIFEST_SERIALIZE",
                format!("failed serializing site manifest: {err}"),
            )
        })
    };
    manifest.updated_at_unix = previous_updated_at;
    if previous.as_deref() == Some(serialize(&manifest)?.as_slice()) {
        return Ok(manifest);
    }
    manifest.updated_at_unix = now_unix();
    site.put(SITE_MANIFEST_FILE, &serialize(&manifest)?)?;

    Ok(manifest)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
enum AssetOrigin {
    Library(String),
    Platform(String),
    Branding(String),
    Project(String),
}

impl AssetOrigin {
    fn from_url(url: &str, owner: Option<&str>, project: Option<&str>) -> Option<Self> {
        if let Some(path) = url.strip_prefix("/assets/libraries/") {
            return Some(Self::Library(path.to_string()));
        }
        if let Some(path) = url.strip_prefix("/assets/platform/") {
            return Some(Self::Platform(path.to_string()));
        }
        if let Some(path) = url.strip_prefix("/assets/branding/") {
            return Some(Self::Branding(path.to_string()));
        }
        if let (Some(owner), Some(project)) = (owner, project) {
            let prefix = format!("/static/{owner}/{project}/");
            if let Some(path) = url.strip_prefix(&prefix) {
                return Some(Self::Project(path.to_string()));
            }
        }
        None
    }

    fn local_rel_path(&self) -> String {
        match self {
            Self::Library(path) => format!("_assets/libraries/{path}"),
            Self::Platform(path) => format!("_assets/platform/{path}"),
            Self::Branding(path) => format!("_assets/branding/{path}"),
            Self::Project(path) => format!("_assets/project/{path}"),
        }
    }

    fn source_url(&self, owner: Option<&str>, project: Option<&str>) -> String {
        match self {
            Self::Library(path) => format!("/assets/libraries/{path}"),
            Self::Platform(path) => format!("/assets/platform/{path}"),
            Self::Branding(path) => format!("/assets/branding/{path}"),
            Self::Project(path) => {
                let owner = owner.unwrap_or("owner");
                let project = project.unwrap_or("project");
                format!("/static/{owner}/{project}/{path}")
            }
        }
    }

    fn kind(&self) -> String {
        asset_kind_for_path(match self {
            Self::Library(path)
            | Self::Platform(path)
            | Self::Branding(path)
            | Self::Project(path) => path,
        })
    }
}

fn collect_static_asset_refs(
    input: &str,
    owner: Option<&str>,
    project: Option<&str>,
) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    let mut prefixes = vec![
        "/assets/libraries/".to_string(),
        "/assets/platform/".to_string(),
        "/assets/branding/".to_string(),
    ];
    if let (Some(owner), Some(project)) = (owner, project) {
        prefixes.push(format!("/static/{owner}/{project}/"));
    }
    for prefix in prefixes {
        let mut cursor = 0usize;
        while let Some(offset) = input[cursor..].find(&prefix) {
            let start = cursor + offset;
            let tail = &input[start..];
            let end = tail
                .find(|ch: char| {
                    ch.is_ascii_whitespace()
                        // `&` ends it because a URL inside an attribute that
                        // carries JSON is escaped: the quote around it arrives
                        // as `&quot;`, which holds none of the other stops and
                        // was read as part of the path.
                        || matches!(ch, '"' | '\'' | '<' | '>' | ')' | '(' | '\\' | ',' | '&')
                })
                .unwrap_or(tail.len());
            let candidate = &tail[..end];
            if candidate.len() > prefix.len() {
                refs.insert(candidate.to_string());
            }
            cursor = start + prefix.len();
        }
    }
    refs
}

fn materialize_asset(
    site: &SiteStore<'_>,
    origin: &AssetOrigin,
    asset_sources: &StaticAssetSources<'_>,
    asset_group: &str,
    written: &mut BTreeSet<String>,
    asset_records: &mut Vec<StaticAssetRecord>,
) -> Result<(), PipelineError> {
    let local_rel = origin.local_rel_path();
    if !written.insert(local_rel.clone()) {
        return Ok(());
    }

    let raw_bytes = match origin {
        AssetOrigin::Library(path) => materialize_runtime_family(path)?,
        AssetOrigin::Platform(path) => platform_public_asset(&format!("platform/{path}"))
            .map(|bytes| bytes.to_vec())
            .ok_or_else(|| {
                PipelineError::new(
                    "FW_NODE_WEB_SITE_GENERATE_ASSET_MISSING",
                    format!("embedded platform asset 'platform/{path}' was not found"),
                )
            })?,
        AssetOrigin::Branding(path) => platform_public_asset(&format!("branding/{path}"))
            .map(|bytes| bytes.to_vec())
            .ok_or_else(|| {
                PipelineError::new(
                    "FW_NODE_WEB_SITE_GENERATE_ASSET_MISSING",
                    format!("embedded branding asset 'branding/{path}' was not found"),
                )
            })?,
        AssetOrigin::Project(path) => {
            let root = asset_sources.project_asset_root_abs.ok_or_else(|| {
                PipelineError::new(
                    "FW_NODE_WEB_SITE_GENERATE_PROJECT_ASSETS",
                    "project asset root is required to localize /static/{owner}/{project}/ references",
                )
            })?;
            // Through the repository reader: `..` and links refused, capped.
            crate::pipeline::nodes::shared::project_store::read_repo_file(
                root,
                path,
                "FW_NODE_WEB_SITE_GENERATE_PROJECT_ASSET_MISSING",
            )?
        }
    };

    let final_bytes = if local_rel.ends_with(".css") {
        localize_css_asset(
            String::from_utf8(raw_bytes).map_err(|err| {
                PipelineError::new(
                    "FW_NODE_WEB_SITE_GENERATE_ASSET_UTF8",
                    format!("failed decoding CSS asset '{}': {err}", local_rel),
                )
            })?,
            site,
            &local_rel,
            origin,
            asset_sources,
            asset_group,
            written,
            asset_records,
        )?
        .into_bytes()
    } else {
        raw_bytes
    };

    site.put(&local_rel, &final_bytes)?;

    asset_records.push(StaticAssetRecord {
        path: local_rel,
        source_url: origin.source_url(asset_sources.owner, asset_sources.project),
        kind: origin.kind(),
        content_hash: content_hash(&final_bytes),
        asset_group: asset_group.to_string(),
    });

    if let AssetOrigin::Library(path) = origin {
        materialize_library_runtime_family_siblings(
            site,
            path,
            asset_sources,
            asset_group,
            written,
            asset_records,
        )?;
    }

    Ok(())
}

fn materialize_library_runtime_family_siblings(
    site: &SiteStore<'_>,
    embedded_rel: &str,
    asset_sources: &StaticAssetSources<'_>,
    asset_group: &str,
    written: &mut BTreeSet<String>,
    asset_records: &mut Vec<StaticAssetRecord>,
) -> Result<(), PipelineError> {
    let runtime_dir = Path::new(embedded_rel)
        .parent()
        .ok_or_else(|| {
            PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_ASSET_PATH",
                format!("asset path '{embedded_rel}' has no parent runtime directory"),
            )
        })?
        .to_string_lossy()
        .replace('\\', "/");
    let runtime_prefix = format!("{runtime_dir}/");
    for asset in PLATFORM_LIBRARY_ASSETS {
        if asset.path == embedded_rel || !asset.path.starts_with(&runtime_prefix) {
            continue;
        }
        let sibling = AssetOrigin::Library(asset.path.to_string());
        let sibling_local_rel = sibling.local_rel_path();
        if !written.insert(sibling_local_rel.clone()) {
            continue;
        }
        let final_bytes = if sibling_local_rel.ends_with(".css") {
            localize_css_asset(
                String::from_utf8(asset.bytes.to_vec()).map_err(|err| {
                    PipelineError::new(
                        "FW_NODE_WEB_SITE_GENERATE_ASSET_UTF8",
                        format!("failed decoding CSS asset '{}': {err}", sibling_local_rel),
                    )
                })?,
                site,
                &sibling_local_rel,
                &sibling,
                asset_sources,
                asset_group,
                written,
                asset_records,
            )?
            .into_bytes()
        } else {
            asset.bytes.to_vec()
        };
        site.put(&sibling_local_rel, &final_bytes)?;
        asset_records.push(StaticAssetRecord {
            path: sibling_local_rel,
            source_url: sibling.source_url(asset_sources.owner, asset_sources.project),
            kind: sibling.kind(),
            content_hash: content_hash(&final_bytes),
            asset_group: asset_group.to_string(),
        });
    }
    Ok(())
}

fn localize_css_asset(
    css: String,
    site: &SiteStore<'_>,
    css_local_rel: &str,
    origin: &AssetOrigin,
    asset_sources: &StaticAssetSources<'_>,
    asset_group: &str,
    written: &mut BTreeSet<String>,
    asset_records: &mut Vec<StaticAssetRecord>,
) -> Result<String, PipelineError> {
    let url_refs = collect_css_url_refs(&css);
    let import_refs = collect_css_import_refs(&css);
    if url_refs.is_empty() && import_refs.is_empty() {
        return Ok(css);
    }

    let mut rewritten = css;
    for css_ref in import_refs {
        let Some(target_origin) = resolve_css_asset_reference(origin, &css_ref, asset_sources)
        else {
            continue;
        };
        let target_local_rel = target_origin.local_rel_path();
        materialize_asset(
            site,
            &target_origin,
            asset_sources,
            asset_group,
            written,
            asset_records,
        )?;
        let replacement = relative_href(css_local_rel, &target_local_rel);
        rewritten = rewritten.replace(&css_ref, &replacement);
    }
    for css_ref in url_refs {
        let Some(target_origin) = resolve_css_asset_reference(origin, &css_ref, asset_sources)
        else {
            continue;
        };
        let target_local_rel = target_origin.local_rel_path();
        materialize_asset(
            site,
            &target_origin,
            asset_sources,
            asset_group,
            written,
            asset_records,
        )?;
        let replacement = relative_href(css_local_rel, &target_local_rel);
        rewritten = rewritten.replace(&css_ref, &replacement);
    }
    Ok(rewritten)
}

fn resolve_css_asset_reference(
    base_origin: &AssetOrigin,
    css_ref: &str,
    asset_sources: &StaticAssetSources<'_>,
) -> Option<AssetOrigin> {
    let trimmed = css_ref.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty()
        || trimmed.starts_with("data:")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("//")
        || trimmed.starts_with('#')
    {
        return None;
    }
    if trimmed.starts_with("/assets/") {
        return AssetOrigin::from_url(trimmed, asset_sources.owner, asset_sources.project);
    }
    let joined = match base_origin {
        AssetOrigin::Library(path) => join_relative_asset_path(path, trimmed)
            .ok()
            .map(AssetOrigin::Library),
        AssetOrigin::Platform(path) => join_relative_asset_path(path, trimmed)
            .ok()
            .map(AssetOrigin::Platform),
        AssetOrigin::Branding(path) => join_relative_asset_path(path, trimmed)
            .ok()
            .map(AssetOrigin::Branding),
        AssetOrigin::Project(path) => join_relative_asset_path(path, trimmed)
            .ok()
            .map(AssetOrigin::Project),
    };
    joined
}

fn join_relative_asset_path(base_file_path: &str, relative: &str) -> Result<String, PipelineError> {
    let base_dir = Path::new(base_file_path)
        .parent()
        .unwrap_or_else(|| Path::new(""));
    let joined = base_dir.join(relative);
    normalize_relative_asset_path(&joined)
}

fn normalize_relative_asset_path(path: &Path) -> Result<String, PipelineError> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(part) => {
                let value = part.to_string_lossy().trim().to_string();
                if !value.is_empty() {
                    parts.push(value);
                }
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(PipelineError::new(
                        "FW_NODE_WEB_SITE_GENERATE_ASSET_PATH",
                        "relative asset path escapes the static asset root",
                    ));
                }
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return Err(PipelineError::new(
            "FW_NODE_WEB_SITE_GENERATE_ASSET_PATH",
            "relative asset path must not be empty",
        ));
    }
    Ok(parts.join("/"))
}

fn collect_css_url_refs(input: &str) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    let mut cursor = 0usize;
    while let Some(offset) = input[cursor..].find("url(") {
        let start = cursor + offset + 4;
        let tail = &input[start..];
        let Some(end_rel) = tail.find(')') else {
            break;
        };
        let candidate = tail[..end_rel].trim().trim_matches('"').trim_matches('\'');
        if !candidate.is_empty() {
            refs.insert(candidate.to_string());
        }
        cursor = start + end_rel + 1;
    }
    refs
}

fn collect_css_import_refs(input: &str) -> BTreeSet<String> {
    let mut refs = BTreeSet::new();
    let mut cursor = 0usize;
    while let Some(offset) = input[cursor..].find("@import") {
        let start = cursor + offset + "@import".len();
        let tail = input[start..].trim_start();
        let consumed = input[start..].len() - tail.len();
        if let Some(rest) = tail.strip_prefix("url(") {
            let Some(end_rel) = rest.find(')') else {
                break;
            };
            let candidate = rest[..end_rel].trim().trim_matches('"').trim_matches('\'');
            if !candidate.is_empty() {
                refs.insert(candidate.to_string());
            }
            cursor = start + consumed + 4 + end_rel + 1;
            continue;
        }
        if let Some(quote) = tail.chars().next().filter(|ch| *ch == '"' || *ch == '\'') {
            let quote_len = quote.len_utf8();
            let rest = &tail[quote_len..];
            let Some(end_rel) = rest.find(quote) else {
                break;
            };
            let candidate = rest[..end_rel].trim();
            if !candidate.is_empty() {
                refs.insert(candidate.to_string());
            }
            cursor = start + consumed + quote_len + end_rel + quote_len;
            continue;
        }
        cursor = start + consumed + 1;
    }
    refs
}

fn materialize_runtime_family(embedded_rel: &str) -> Result<Vec<u8>, PipelineError> {
    let runtime_dir = Path::new(embedded_rel)
        .parent()
        .ok_or_else(|| {
            PipelineError::new(
                "FW_NODE_WEB_SITE_GENERATE_ASSET_PATH",
                format!("asset path '{embedded_rel}' has no parent runtime directory"),
            )
        })?
        .to_string_lossy()
        .replace('\\', "/");
    let runtime_prefix = format!("{runtime_dir}/");

    let mut target_bytes = None;
    for asset in PLATFORM_LIBRARY_ASSETS {
        if asset.path == embedded_rel {
            target_bytes = Some(asset.bytes.to_vec());
            break;
        }
        if asset.path.starts_with(&runtime_prefix) {
            // family scan intentionally keeps working for sibling asset discovery
        }
    }

    target_bytes.ok_or_else(|| {
        PipelineError::new(
            "FW_NODE_WEB_SITE_GENERATE_ASSET_MISSING",
            format!("embedded library asset '{embedded_rel}' was not found"),
        )
    })
}

fn asset_kind_for_path(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".css") {
        "css".to_string()
    } else if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "js".to_string()
    } else if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
        || lower.ends_with(".svg")
        || lower.ends_with(".ico")
        || lower.ends_with(".avif")
    {
        "image".to_string()
    } else if lower.ends_with(".woff")
        || lower.ends_with(".woff2")
        || lower.ends_with(".ttf")
        || lower.ends_with(".otf")
    {
        "font".to_string()
    } else {
        "other".to_string()
    }
}

pub fn content_hash(bytes: &[u8]) -> String {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn relative_href(from_page_output_path: &str, to_rel_path: &str) -> String {
    let from_parts = path_segments(from_page_output_path);
    let to_parts = path_segments(to_rel_path);
    let from_dirs = &from_parts[..from_parts.len().saturating_sub(1)];

    let mut common = 0usize;
    while common < from_dirs.len()
        && common < to_parts.len()
        && from_dirs[common] == to_parts[common]
    {
        common += 1;
    }

    let mut parts = Vec::new();
    parts.extend(std::iter::repeat_n(
        "..".to_string(),
        from_dirs.len().saturating_sub(common),
    ));
    parts.extend(to_parts.into_iter().skip(common));
    if parts.is_empty() {
        ".".to_string()
    } else if parts[0] == ".." || parts[0].starts_with("./") || parts[0].starts_with('/') {
        parts.join("/")
    } else {
        format!("./{}", parts.join("/"))
    }
}

fn path_segments(raw: &str) -> Vec<String> {
    raw.replace('\\', "/")
        .split('/')
        .filter_map(|part| {
            let trimmed = part.trim();
            if trimmed.is_empty() || trimmed == "." {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        LocalizedStaticHtml, StaticAssetRecord, StaticAssetSources, StaticPageRecord,
        absolute_deploy_url, asset_group_id, join_base, localize_static_html_assets,
        normalize_deploy_base_path, normalize_page_output_path, normalize_site_root_rel_path,
        collect_static_asset_refs, page_rel_path_from_site_root, route_path_for_output_path,
        site_manifest_rel_path, update_site_manifest, SiteStore, StaticSiteManifest,
        SITE_MANIFEST_FILE,
    };
    use crate::zebfs::{LocalZebFs, ZebFs};

    #[test]
    fn a_site_answers_at_its_place_under_the_served_folder() {
        use super::base_path_under;
        assert_eq!(base_path_under(Some("site"), "site"), "/");
        assert_eq!(base_path_under(Some("site/"), "site/docs"), "/docs/");
        assert_eq!(base_path_under(Some("site"), "site/docs/0.11"), "/docs/0.11/");
        assert_eq!(base_path_under(Some(""), "docs"), "/docs/");
        assert_eq!(join_base("/", "/docs/"), "/docs/");
        assert_eq!(join_base("/learn/", "/"), "/learn/");
        assert_eq!(join_base("/learn/", "/docs/"), "/learn/docs/");
        // Not served, or served from a folder that only shares a prefix: the root.
        assert_eq!(base_path_under(None, "site/docs"), "/");
        assert_eq!(base_path_under(Some("site"), "site-old/docs"), "/");
    }
    use tempfile::tempdir;

    fn local_store(root: &std::path::Path) -> ZebFs {
        ZebFs::Local(LocalZebFs::new(root.to_path_buf()))
    }

    /// A component is handed its props as JSON inside an attribute, so the
    /// quotes around an address arrive as `&quot;`. That holds none of the
    /// characters that used to end a reference, so the entity was read as part
    /// of the path and the file was reported missing under a name with
    /// `&quot;` on the end.
    #[test]
    fn an_address_inside_an_escaped_attribute_ends_at_the_entity() {
        let html = concat!(
            r#"<div data-config="{&quot;src&quot;:&quot;/static/owner-a/project-a/stories/intro.poto&quot;,"#,
            r#"&quot;controls&quot;:true}"></div>"#,
        );
        let refs = collect_static_asset_refs(html, Some("owner-a"), Some("project-a"));
        assert_eq!(
            refs.into_iter().collect::<Vec<_>>(),
            vec!["/static/owner-a/project-a/stories/intro.poto".to_string()],
        );
    }

    #[test]
    fn normalizes_site_root_and_page_paths() {
        assert_eq!(
            normalize_site_root_rel_path("static/site-a").unwrap(),
            "static/site-a"
        );
        assert_eq!(
            page_rel_path_from_site_root("static/site-a", "a/demo-author/index.html").unwrap(),
            "static/site-a/a/demo-author/index.html"
        );
        assert!(normalize_page_output_path("../escape.html").is_err());
        assert_eq!(
            site_manifest_rel_path("static/site-a"),
            "static/site-a/.zebflow-static-site.json"
        );
    }

    #[test]
    fn asset_group_hash_is_stable_for_same_template() {
        let a = asset_group_id("pages/note.tsx", "<Page>Hello</Page>");
        let b = asset_group_id("pages/note.tsx", "<Page>Hello</Page>");
        let c = asset_group_id("pages/note.tsx", "<Page>World</Page>");
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn normalizes_deploy_paths_and_routes() {
        assert_eq!(
            normalize_deploy_base_path(Some("/docs"), "/fallback").unwrap(),
            "/docs"
        );
        assert_eq!(
            route_path_for_output_path("/docs", "index.html").unwrap(),
            "/docs/"
        );
        assert_eq!(
            route_path_for_output_path("/docs", "basic/query/index.html").unwrap(),
            "/docs/basic/query/"
        );
        assert_eq!(
            route_path_for_output_path("/docs", "notes/first-note/text.html").unwrap(),
            "/docs/notes/first-note/text.html"
        );
        assert_eq!(
            absolute_deploy_url(Some("https://db.docs.example/"), "/docs/basic/query/"),
            Some("https://db.docs.example/docs/basic/query/".to_string())
        );
    }

    #[test]
    fn localizes_static_assets_into_site_assets() {
        let temp = tempdir().expect("tempdir");
        let project_assets = temp.path().join("project-assets");
        std::fs::create_dir_all(project_assets.join("icons")).expect("project assets dir");
        std::fs::write(project_assets.join("icons").join("favicon.ico"), b"ico").expect("favicon");
        std::fs::create_dir_all(project_assets.join("images")).expect("images dir");
        std::fs::write(project_assets.join("images").join("cover.png"), b"cover").expect("cover");
        std::fs::write(
            project_assets.join("images").join("cover@2x.png"),
            b"cover2x",
        )
        .expect("cover2x");
        std::fs::create_dir_all(project_assets.join("styles")).expect("styles dir");
        std::fs::create_dir_all(project_assets.join("theme")).expect("theme dir");
        std::fs::create_dir_all(project_assets.join("fonts")).expect("fonts dir");
        std::fs::write(
            project_assets.join("styles").join("base.css"),
            "@import \"../theme/theme.css\";\n.hero{background:url('../icons/favicon.ico');}\n",
        )
        .expect("base css");
        std::fs::write(
            project_assets.join("theme").join("theme.css"),
            "@font-face{src:url('../fonts/demo.woff2');}\n",
        )
        .expect("theme css");
        std::fs::write(project_assets.join("fonts").join("demo.woff2"), b"font").expect("font");
        let html = concat!(
            "<link rel=\"icon\" href=\"/static/superadmin/default/icons/favicon.ico\">",
            "<link rel=\"stylesheet\" href=\"/static/superadmin/default/styles/base.css\">",
            "<script type=\"module\">",
            "import { h } from '/assets/libraries/zeb/react/0.1/runtime/zeb_react.mjs';",
            "const mod = await import('/assets/libraries/zeb/codemirror/0.1/runtime/entry.mjs');",
            "</script>",
            "<link rel=\"stylesheet\" href=\"/assets/platform/devicons.css\">",
            "<img srcset=\"/static/superadmin/default/images/cover.png 1x, /static/superadmin/default/images/cover@2x.png 2x\">"
        );

        let LocalizedStaticHtml {
            html: rewritten,
            assets,
        } = localize_static_html_assets(
            &SiteStore { store: &local_store(temp.path()), root_rel: String::new() },
            "basic/query/index.html",
            html,
            StaticAssetSources {
                owner: Some("superadmin"),
                project: Some("default"),
                project_asset_root_abs: Some(project_assets.as_path()),
            },
            "tpl-test",
        )
        .expect("localize assets");

        assert!(rewritten.contains("../../_assets/libraries/zeb/react/0.1/runtime/zeb_react.mjs"));
        assert!(rewritten.contains("../../_assets/libraries/zeb/codemirror/0.1/runtime/entry.mjs"));
        assert!(rewritten.contains("../../_assets/project/icons/favicon.ico"));
        assert!(rewritten.contains("../../_assets/project/styles/base.css"));
        assert!(rewritten.contains("../../_assets/project/images/cover.png 1x"));
        assert!(rewritten.contains("../../_assets/project/images/cover@2x.png 2x"));
        assert!(
            temp.path()
                .join("_assets/libraries/zeb/react/0.1/runtime/zeb_react.mjs")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/libraries/zeb/react/0.1/runtime/zeb_react.js")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/libraries/zeb/codemirror/0.1/runtime/entry.mjs")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/libraries/zeb/codemirror/0.1/runtime/codemirror.bundle.mjs")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/platform/devicons.css")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/project/icons/favicon.ico")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/project/styles/base.css")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/project/theme/theme.css")
                .is_file()
        );
        assert!(
            temp.path()
                .join("_assets/project/fonts/demo.woff2")
                .is_file()
        );
        let localized_css =
            std::fs::read_to_string(temp.path().join("_assets/project/styles/base.css"))
                .expect("localized base css");
        assert!(localized_css.contains("../theme/theme.css"));
        assert!(localized_css.contains("../icons/favicon.ico"));
        let localized_theme_css =
            std::fs::read_to_string(temp.path().join("_assets/project/theme/theme.css"))
                .expect("localized theme css");
        assert!(localized_theme_css.contains("../fonts/demo.woff2"));
        assert!(
            assets
                .iter()
                .any(|asset| asset.path == "_assets/project/icons/favicon.ico")
        );
        assert!(
            assets
                .iter()
                .any(|asset| asset.path == "_assets/project/fonts/demo.woff2")
        );
        assert!(assets.iter().all(|asset| asset.asset_group == "tpl-test"));
    }

    /// A run that changes nothing leaves the manifest as it was, time and all.
    #[test]
    fn an_unchanged_manifest_is_not_written_again() {
        let temp = tempdir().expect("tempdir");
        let store = local_store(temp.path());
        let site = SiteStore { store: &store, root_rel: String::new() };
        let page = StaticPageRecord {
            path: "index.html".to_string(),
            route: "/".to_string(),
            template: "pages/a.tsx".to_string(),
            asset_group: "tpl-a".to_string(),
            generator: "web.site.generate".to_string(),
        };
        let update = || update_site_manifest(&site, "", None, "/", "web.site.generate", "pages/a.tsx", "tpl-a", std::slice::from_ref(&page), &[], false);
        update().expect("first manifest");
        // As if the first run were long ago.
        let path = temp.path().join(SITE_MANIFEST_FILE);
        let mut stored: StaticSiteManifest = serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("json");
        stored.updated_at_unix = 1;
        let before = serde_json::to_vec_pretty(&stored).expect("bytes");
        std::fs::write(&path, &before).expect("write");

        assert_eq!(update().expect("same run").updated_at_unix, 1);
        assert_eq!(std::fs::read(&path).expect("read"), before, "nothing changed, nothing written");
    }

    #[test]
    fn manifest_prunes_full_group_assets_and_pages() {
        let temp = tempdir().expect("tempdir");
        let store = local_store(temp.path());
        let site = SiteStore { store: &store, root_rel: String::new() };
        let stale_asset_abs = temp.path().join("_assets/project/old.png");
        std::fs::create_dir_all(stale_asset_abs.parent().expect("asset parent"))
            .expect("create stale parent");
        std::fs::write(&stale_asset_abs, b"old").expect("write stale asset");

        let _ = update_site_manifest(
            &site,
            "docs",
            Some("https://db.docs.example"),
            "/docs",
            "web.site.generate",
            "pages/docs/docs.template.tsx",
            "tpl-docs",
            &[StaticPageRecord {
                path: "old/index.html".to_string(),
                route: "/docs/old/".to_string(),
                template: "pages/docs/docs.template.tsx".to_string(),
                asset_group: "tpl-docs".to_string(),
                generator: "web.site.generate".to_string(),
            }],
            &[StaticAssetRecord {
                path: "_assets/project/old.png".to_string(),
                source_url: "/static/superadmin/default/old.png".to_string(),
                kind: "image".to_string(),
                content_hash: "old".to_string(),
                asset_group: "tpl-docs".to_string(),
            }],
            false,
        )
        .expect("initial manifest");

        let manifest = update_site_manifest(
            &site,
            "docs",
            Some("https://db.docs.example"),
            "/docs",
            "web.site.generate",
            "pages/docs/docs.template.tsx",
            "tpl-docs",
            &[StaticPageRecord {
                path: "index.html".to_string(),
                route: "/docs/".to_string(),
                template: "pages/docs/docs.template.tsx".to_string(),
                asset_group: "tpl-docs".to_string(),
                generator: "web.site.generate".to_string(),
            }],
            &[StaticAssetRecord {
                path: "_assets/project/new.png".to_string(),
                source_url: "/static/superadmin/default/new.png".to_string(),
                kind: "image".to_string(),
                content_hash: "new".to_string(),
                asset_group: "tpl-docs".to_string(),
            }],
            true,
        )
        .expect("pruned manifest");

        assert!(!stale_asset_abs.exists());
        assert_eq!(manifest.pages.len(), 1);
        assert_eq!(manifest.pages[0].path, "index.html");
        assert_eq!(manifest.assets.len(), 1);
        assert_eq!(manifest.assets[0].path, "_assets/project/new.png");
    }
}
