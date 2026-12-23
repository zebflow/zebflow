use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::language::LanguageEngine;
use crate::rwe::interface::ReactiveWebEngine;
use crate::rwe::model::{
    CompiledScript, CompiledScriptScope, CompiledTemplate, ReactiveBinding, ReactiveMode,
    ReactiveWebDiagnostic, ReactiveWebError, ReactiveWebOptions, RenderContext, RenderOutput,
    RuntimeBundle, RuntimeMode, TemplateSource,
};
use crate::rwe::processors;

#[derive(Default)]
pub struct RweReactiveWebEngine;

impl ReactiveWebEngine for RweReactiveWebEngine {
    fn id(&self) -> &'static str {
        "rwe"
    }

    fn compile_template(
        &self,
        template: &TemplateSource,
        _language: &dyn LanguageEngine,
        options: &ReactiveWebOptions,
    ) -> Result<CompiledTemplate, ReactiveWebError> {
        let compile_options = crate::rwe::core::CompileOptions {
            template_root: options
                .templates
                .template_root
                .as_ref()
                .map(|p| p.display().to_string()),
            library_roots: options
                .templates
                .library_roots
                .iter()
                .map(|(k, v)| (k.clone(), v.display().to_string()))
                .collect(),
            runtime_libraries: options.templates.runtime_libraries.clone(),
            browser_modules: options.templates.browser_modules.clone(),
            file_path: template
                .source_path
                .as_ref()
                .map(|p| p.display().to_string()),
            runtime_mode: match options.runtime_mode {
                RuntimeMode::Dev | RuntimeMode::Prod => crate::rwe::core::RuntimeMode::Inline,
            },
            security: crate::rwe::core::SecurityPolicy {
                import_allowlist: {
                    let mut allow = vec!["@/".to_string()];
                    allow.extend(options.allow_list.urls.clone());
                    allow
                },
                network_allowlist: fetch_hosts(&options.allow_list.urls),
                blocked_globals: vec![
                    "eval".to_string(),
                    "Function".to_string(),
                    "globalThis.Function".to_string(),
                ],
                allow_dynamic_import: !options.strict_mode,
                allow_raw_html: false,
            },
            deno_timeout_ms: 3_000,
        };

        let compiled =
            crate::rwe::core::compile(&template.markup, compile_options).map_err(|err| {
                ReactiveWebError::new(
                    "RWE_COMPILE",
                    format!("rwe compile failed for '{}': {}", template.id, err.message),
                )
            })?;

        // Best-effort warmup so post-save first request does not pay cold Deno path.
        let warmup_enabled = std::env::var("ZEBFLOW_RWE_PREWARM")
            .map(|v| v != "0")
            .unwrap_or(true);
        if warmup_enabled {
            let warm_compiled = compiled.clone();
            std::thread::spawn(move || {
                let _ = crate::rwe::core::prewarm(&warm_compiled);
            });
        }

        let payload = serde_json::to_value(&compiled).map_err(|err| {
            ReactiveWebError::new(
                "RWE_PAYLOAD",
                format!("failed serializing rwe payload: {err}"),
            )
        })?;

        let diagnostics = compiled
            .diagnostics
            .iter()
            .map(|d| ReactiveWebDiagnostic {
                code: d.code.clone(),
                message: d.message.clone(),
            })
            .collect::<Vec<_>>();

        Ok(CompiledTemplate {
            engine_id: self.id().to_string(),
            template_id: template.id.clone(),
            html_ir: "<!-- rwe html plan -->".to_string(),
            control_script_source: None,
            compiled_logic: None,
            runtime_bundle: RuntimeBundle {
                name: "rwe-runtime".to_string(),
                source: String::new(),
            },
            reactive_bindings: if options.reactive_mode == ReactiveMode::Bindings {
                vec![ReactiveBinding {
                    kind: "rwe".to_string(),
                    key: "event-plan".to_string(),
                }]
            } else {
                Vec::new()
            },
            diagnostics,
            needs_runtime_tailwind_rebuild: false,
            tailwind_variant_exact_tokens: Vec::new(),
            tailwind_variant_patterns: Vec::new(),
            options: options.clone(),
            engine_payload: Some(payload),
            dependency_paths: compiled.dependency_paths.clone(),
        })
    }

    fn render(
        &self,
        compiled: &CompiledTemplate,
        state: Value,
        _language: &dyn LanguageEngine,
        ctx: &RenderContext,
    ) -> Result<RenderOutput, ReactiveWebError> {
        let started = std::time::Instant::now();
        let payload = compiled.engine_payload.as_ref().ok_or_else(|| {
            ReactiveWebError::new(
                "RWE_PAYLOAD_MISSING",
                "compiled template missing rwe engine payload",
            )
        })?;

        let rwe_compiled: crate::rwe::core::CompiledTemplate =
            serde_json::from_value(payload.clone()).map_err(|err| {
                ReactiveWebError::new(
                    "RWE_PAYLOAD_PARSE",
                    format!("failed parsing rwe payload: {err}"),
                )
            })?;

        // Direct renderers (Studio, previews and standalone consumers) do not
        // pass through the pipeline boundary that normally injects the route.
        // Carry it into the shared SSR/hydration payload unless explicitly set.
        let mut state = state;
        if let Some(object) = state.as_object_mut() {
            object
                .entry("route")
                .or_insert_with(|| Value::String(ctx.route.clone()));
        }
        let tag = crate::rwe::core::analytics::PageTag {
            google: ctx.analytics.google.clone(),
            hosts: ctx.analytics.hosts.clone(),
            defaults: ctx.analytics.params.clone(),
        };
        let tag = Some(&tag).filter(|tag| tag.table().is_some());
        let rendered = crate::rwe::core::render_page(&rwe_compiled, &state, &ctx.enabled_libraries, tag)
            .map_err(|err| {
                ReactiveWebError::new("RWE_RENDER", format!("rwe render failed: {}", err.message))
            })?;

        let rendered_at = started.elapsed();
        // Tailwind stays on Zebflow processor pipeline.
        let mut processor_diags: Vec<ReactiveWebDiagnostic> = Vec::new();
        let processed_html = processors::apply_compile_processors(
            &rendered.html,
            &rwe_compiled.server_module_source,
            &compiled.options,
            &mut processor_diags,
        );
        let (clean_html, extracted_css) = extract_generated_tailwind_style(&processed_html);

        let mut scripts = Vec::new();
        // A page whose config says `hydrate: "off"` has no client program, so
        // it loads no worker or module either.
        let hydrates = !rendered.js.is_empty();
        // The page's workers first: stored before the page that names them.
        for worker in rwe_compiled.worker_scripts.iter().filter(|_| hydrates) {
            let path_key = stable_hash_hex(&worker.path);
            scripts.push(CompiledScript {
                id: format!("rwe.worker.{}", &path_key[..path_key.len().min(16)]),
                scope: CompiledScriptScope::Page,
                content_type: "text/javascript".to_string(),
                content: worker.content.clone(),
                content_hash: worker.hash.clone(),
                suggested_file_name: format!("worker-{}.mjs", worker.hash),
            });
        }
        // The browser module scripts its entries load, stored beside it the same way.
        for module in rwe_compiled.module_scripts.iter().filter(|_| hydrates) {
            scripts.push(CompiledScript {
                id: format!("rwe.module.{}", &module.hash[..module.hash.len().min(16)]),
                scope: CompiledScriptScope::Page,
                content_type: "text/javascript".to_string(),
                content: module.content.clone(),
                content_hash: module.hash.clone(),
                suggested_file_name: format!("module-{}.mjs", module.hash),
            });
        }
        if !rendered.js.is_empty() {
            let hash = stable_hash_hex(&rendered.js);
            let script_id = format!("rwe.page.{}", compiled.template_id);
            scripts.push(CompiledScript {
                id: script_id,
                scope: CompiledScriptScope::Page,
                content_type: "text/javascript".to_string(),
                content: rendered.js,
                content_hash: hash.clone(),
                suggested_file_name: format!("rwe-{hash}.mjs"),
            });
        }

        Ok(RenderOutput {
            html: clean_html,
            compiled_scripts: scripts,
            hydration_payload: json!({
                "engine": "rwe",
                "css": extracted_css,
                "meta": rendered.meta,
                "processor_diagnostics": processor_diags,
                // Milliseconds, for the `Server-Timing` header a page answers with.
                "timing": {
                    "ssr": rendered_at.as_secs_f64() * 1000.0,
                    "styles": (started.elapsed() - rendered_at).as_secs_f64() * 1000.0,
                },
            }),
            trace: vec!["rwe.render".to_string()],
        })
    }
}

fn stable_hash_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    hex::encode(digest)
}

fn extract_generated_tailwind_style(html: &str) -> (String, String) {
    const OPEN: &str = "<style data-rwe-tw>";
    const CLOSE: &str = "</style>";

    if let Some(start) = html.find(OPEN) {
        let content_start = start + OPEN.len();
        if let Some(end_rel) = html[content_start..].find(CLOSE) {
            let end = content_start + end_rel;
            let css = html[content_start..end].to_string();
            let mut out = String::with_capacity(html.len());
            out.push_str(&html[..start]);
            out.push_str(&html[end + CLOSE.len()..]);
            return (out, css);
        }
    }

    (html.to_string(), String::new())
}

/// The host names a page's `fetch()` may reach, from the project's allow list.
/// The list holds URL patterns (`https://api.example.com`,
/// `https://api.example.com/*`, `https://*.example.com`); the fetch check
/// compares host names, so each entry becomes its host (`api.example.com`,
/// `example.com` for a `*.` entry, whose subdomains the check also lets
/// through). Entries without a host (`/assets/platform/*`) add nothing. With
/// no host at all, fetches may reach the package registries only.
fn fetch_hosts(urls: &[String]) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for url in urls {
        let Some((_, rest)) = url.trim().split_once("://") else { continue };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
        let host = match host.rsplit_once(':') {
            Some((h, port)) if port.chars().all(|c| c.is_ascii_digit()) => h,
            _ => host,
        };
        let host = host.trim_start_matches("*.").trim_end_matches('.').to_ascii_lowercase();
        if !host.is_empty() && !host.contains('*') && !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    if hosts.is_empty() {
        hosts = vec!["registry.npmjs.org".to_string(), "jsr.io".to_string()];
    }
    hosts
}

#[cfg(test)]
mod fetch_hosts_tests {
    use super::fetch_hosts;

    fn v(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn allow_list_urls_become_the_hosts_the_fetch_check_compares() {
        assert_eq!(
            fetch_hosts(&v(&["https://api.open-meteo.com", "https://api.open-meteo.com/*", "https://*.example.com/x", "http://localhost:4806/a"])),
            v(&["api.open-meteo.com", "example.com", "localhost"])
        );
    }

    #[test]
    fn a_list_with_no_host_falls_back_to_the_registries() {
        assert_eq!(fetch_hosts(&[]), v(&["registry.npmjs.org", "jsr.io"]));
        assert_eq!(fetch_hosts(&v(&["/assets/platform/*"])), v(&["registry.npmjs.org", "jsr.io"]));
    }
}
