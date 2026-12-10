//! Shared RWE model used by compile/render interfaces.

use std::collections::BTreeMap;
use std::fmt::{Display, Formatter};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::language::CompiledProgram;

/// Raw template source consumed by RWE engines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TemplateSource {
    /// Logical template id.
    pub id: String,
    /// Optional source file path.
    pub source_path: Option<PathBuf>,
    /// Template markup payload.
    pub markup: String,
}

/// Compile/render options for RWE engines.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ReactiveWebOptions {
    /// Enables HTML minification hints.
    pub minify_html: bool,
    /// Enables stricter compile-time checks.
    pub strict_mode: bool,
    /// Style processing mode.
    pub style_engine: StyleEngineMode,
    /// Runtime bundle flavor.
    pub runtime_mode: RuntimeMode,
    /// Reactive attribute scanning mode.
    pub reactive_mode: ReactiveMode,
    /// External resource allow-list.
    pub allow_list: ResourceAllowList,
    /// Explicitly allowed script URLs to keep in rendered HTML.
    pub load_scripts: Vec<String>,
    /// Component registry used during compile expansion.
    pub components: ComponentOptions,
    /// Language runtime options passed to script engine.
    pub language: LanguageOptions,
    /// Template import resolution options for this compile call.
    #[serde(default)]
    pub templates: TemplateOptions,
    /// Optional compile processor pipeline (for example `["tailwind", "markdown"]`).
    ///
    /// Behavior:
    ///
    /// - empty list: default behavior — `style_engine` drives Tailwind-like processing
    /// - non-empty list: only listed processors are executed, in listed order
    #[serde(default)]
    pub processors: Vec<String>,
}

impl Default for ReactiveWebOptions {
    fn default() -> Self {
        Self {
            minify_html: false,
            strict_mode: false,
            style_engine: StyleEngineMode::TailwindLike,
            runtime_mode: RuntimeMode::Prod,
            reactive_mode: ReactiveMode::Bindings,
            allow_list: ResourceAllowList::default(),
            load_scripts: Vec::new(),
            components: ComponentOptions::default(),
            language: LanguageOptions::default(),
            templates: TemplateOptions::default(),
            processors: Vec::new(),
        }
    }
}

impl ReactiveWebOptions {
    /// The options a project page compiles with: `template_root` (the
    /// project's source folder) for `@/` imports and `library_roots` for
    /// `zeb/*`. A page render, a site generation, the preview and the
    /// editor's check all start here, so the check never passes or refuses
    /// what the render would not.
    pub fn for_project_page(template_root: Option<PathBuf>, library_roots: BTreeMap<String, PathBuf>) -> Self {
        Self {
            templates: TemplateOptions { template_root, library_roots, runtime_libraries: Default::default(), browser_modules: Vec::new(), style_entries: Vec::new() },
            ..Self::default()
        }
    }

    /// These options with the project's own runtime libraries
    /// (`services::project_library::runtime_libraries`).
    pub fn with_runtime_libraries(mut self, runtime_libraries: BTreeMap<String, String>) -> Self {
        self.templates.runtime_libraries = runtime_libraries;
        self
    }

    /// These options with the project's browser module folders
    /// (`rwe.browser_modules` in `zebflow.yaml`).
    pub fn with_browser_modules(mut self, browser_modules: Vec<crate::rwe::core::browser_modules::ModuleFolder>) -> Self {
        self.templates.browser_modules = browser_modules;
        self
    }
}

/// Compile-scoped template resolution settings.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TemplateOptions {
    /// Filesystem root used for `@/` and boundary-checked relative imports.
    #[serde(default)]
    pub template_root: Option<PathBuf>,
    /// Source libraries by specifier prefix — `"zeb/ui"` → the directory of its
    /// `.tsx` files. Resolved and inlined at compile time like `@/` imports.
    #[serde(default)]
    pub library_roots: std::collections::BTreeMap<String, PathBuf>,
    /// Runtime libraries uploaded to the project: import specifier
    /// (`site-a-lib/world`) → the address its entry module loads from.
    #[serde(default)]
    pub runtime_libraries: std::collections::BTreeMap<String, String>,
    /// Browser module folders (`rwe.browser_modules`); empty for most projects.
    #[serde(default)]
    pub browser_modules: Vec<crate::rwe::core::browser_modules::ModuleFolder>,
    /// Optional explicit stylesheet entry paths, relative to `template_root`.
    ///
    /// When empty, RWE probes deterministic defaults:
    ///
    /// - `styles/main.css`
    #[serde(default)]
    pub style_entries: Vec<String>,
}

/// Component registry settings for compile-time expansion.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ComponentOptions {
    /// Map from component name to raw markup snippet.
    #[serde(default)]
    pub registry: BTreeMap<String, String>,
    /// When `true`, missing component names fail compilation.
    #[serde(default)]
    pub strict: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeMode {
    /// Development runtime bundle with debug helpers.
    Dev,
    /// Production runtime bundle.
    #[default]
    Prod,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum StyleEngineMode {
    /// Disable style preprocessing.
    Off,
    /// Lightweight tailwind-like token expansion.
    #[default]
    TailwindLike,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ReactiveMode {
    /// Disable reactive attribute scanning.
    Off,
    /// Enable reactive binding attribute scanning.
    #[default]
    Bindings,
}

/// Resource allow-list for HTML compile filtering.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResourceAllowList {
    /// Allowed stylesheet URL rules.
    #[serde(default)]
    pub css: Vec<String>,
    /// Allowed script URL rules.
    #[serde(default)]
    pub scripts: Vec<String>,
    /// Shared URL rules used by css/script checks.
    #[serde(default)]
    pub urls: Vec<String>,
}

/// Language-related options for template control scripts.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LanguageOptions {
    /// Optional runtime patch forwarded to language engine as metadata.
    #[serde(default)]
    pub run_patch: Option<Value>,
}

/// Runtime JavaScript bundle descriptor injected by renderer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeBundle {
    /// Bundle logical name.
    pub name: String,
    /// Bundle source text.
    pub source: String,
}

/// Compile/render-time script artifact emitted by RWE.
///
/// Platform can persist and serve these as external immutable assets keyed by
/// `content_hash`, instead of keeping all scripts in memory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledScript {
    /// Stable script id inside one render output (`runtime`, `page`, ...).
    pub id: String,
    /// Script scope (`shared` or `page`).
    pub scope: CompiledScriptScope,
    /// Content type for HTTP responses.
    pub content_type: String,
    /// Raw JavaScript source.
    pub content: String,
    /// Deterministic content hash used for cache keys and immutable URLs.
    pub content_hash: String,
    /// Suggested file name suffix for platform-managed storage.
    pub suggested_file_name: String,
}

/// Scope hint used by platform-level cache/storage policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompiledScriptScope {
    /// Shared script candidate reusable across many pages.
    Shared,
    /// Page/request-specific script candidate.
    Page,
}

/// Collected reactive binding entry from template markup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactiveBinding {
    /// Binding kind (event/bind namespace).
    pub kind: String,
    /// Bound key/path/action string.
    pub key: String,
}

/// Diagnostic entry emitted during template compilation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactiveWebDiagnostic {
    /// Stable diagnostic code.
    pub code: String,
    /// Human-readable diagnostic message.
    pub message: String,
}

/// Compiled template artifact.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledTemplate {
    /// RWE engine id that produced this artifact.
    pub engine_id: String,
    /// Source template id.
    pub template_id: String,
    /// Compiled HTML intermediate representation.
    pub html_ir: String,
    /// Optional extracted control-script source.
    #[serde(default)]
    pub control_script_source: Option<String>,
    /// Optional compiled logic artifact from language engine.
    pub compiled_logic: Option<CompiledProgram>,
    /// Runtime JS bundle to inject at render time.
    pub runtime_bundle: RuntimeBundle,
    /// Reactive bindings discovered during compile stage.
    #[serde(default)]
    pub reactive_bindings: Vec<ReactiveBinding>,
    /// Compile diagnostics.
    #[serde(default)]
    pub diagnostics: Vec<ReactiveWebDiagnostic>,
    /// `true` when template markup still contains dynamic class placeholders
    /// that require Tailwind-like CSS regeneration at render time.
    ///
    /// This keeps render-time style rebuild in `auto` mode and avoids paying
    /// that cost for fully static class templates.
    #[serde(default)]
    pub needs_runtime_tailwind_rebuild: bool,
    /// Aggregated exact dynamic-tailwind hint tokens declared via `tw-variants`.
    ///
    /// These tokens are compiled into static CSS once and reused per request.
    #[serde(default)]
    pub tailwind_variant_exact_tokens: Vec<String>,
    /// Aggregated wildcard pattern hints declared via `tw-variants`
    /// (for example `bg-[*]`, `text-[*]`).
    ///
    /// Wildcard patterns imply a lightweight runtime transform hook.
    #[serde(default)]
    pub tailwind_variant_patterns: Vec<String>,
    /// Effective compile/render options.
    pub options: ReactiveWebOptions,
    /// Engine-specific serialized payload (for example compile/render plans).
    ///
    /// This is optional to keep backward compatibility with engines that only
    /// use shared fields.
    #[serde(default)]
    pub engine_payload: Option<Value>,
    /// Absolute filesystem paths of all component files inlined during compilation.
    /// Used for dependency-aware cache eviction: when any of these files change,
    /// cache entries that depend on them are evicted so the next request recompiles.
    #[serde(default)]
    pub dependency_paths: std::collections::HashSet<String>,
}

/// Request-level render context.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderContext {
    /// Route path currently rendered.
    pub route: String,
    /// Request/run id.
    pub request_id: String,
    /// Additional metadata for SSR/runtime bootstrap.
    pub metadata: Value,
    /// Libraries enabled for this project (from zebflow.yaml spec.rwe.libraries keys).
    /// Empty = no restriction — all zeb/* imports inject (backward compat).
    #[serde(default)]
    pub enabled_libraries: Vec<String>,
    /// The project's analytics tags (`rwe.analytics` in zebflow.yaml).
    /// Empty for every page that is not a project's own.
    #[serde(default)]
    pub analytics: PageAnalytics,
}

/// Analytics a project page carries in its head.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct PageAnalytics {
    /// The default Google Analytics 4 measurement id (`G-…`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google: Option<String>,
    /// A public domain's own tag, `""` for none there; the browser picks by
    /// `location.hostname`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub hosts: std::collections::BTreeMap<String, String>,
    /// `gtag('config')` parameters every page gets unless it sets them in
    /// `head.analytics` (a docs site's `content_group`).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub params: serde_json::Map<String, Value>,
}

/// Render result returned by RWE engines.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderOutput {
    /// Final HTML output.
    pub html: String,
    /// JS artifacts produced during render.
    ///
    /// Notes:
    ///
    /// - RWE does not persist or route these assets.
    /// - Platform can map `content_hash` -> storage path/URL and inject
    ///   external `<script src=...>` references.
    #[serde(default)]
    pub compiled_scripts: Vec<CompiledScript>,
    /// Hydration/bootstrap payload for client runtime.
    pub hydration_payload: Value,
    /// Render trace entries.
    pub trace: Vec<String>,
}

/// RWE layer error model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactiveWebError {
    /// Stable error code.
    pub code: &'static str,
    /// Human-readable error message.
    pub message: String,
}

impl ReactiveWebError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl Display for ReactiveWebError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ReactiveWebError {}
