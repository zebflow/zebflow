pub mod analytics;
pub mod browser_modules;
pub mod compiler;
pub mod config;
pub mod deno_worker;
pub mod error;
pub mod js_masker;
pub mod model;
pub mod page_state;
pub mod render;
pub mod security;
pub mod source_check;
pub mod worker;
pub mod zeb_lib;
pub mod zeb_react;

pub use config::{CompileOptions, RuntimeMode, SecurityPolicy};
pub use error::EngineError;
pub use model::{CompiledTemplate, RenderOutput};

pub fn compile(source: &str, options: CompileOptions) -> Result<CompiledTemplate, EngineError> {
    compiler::compile(source, options)
}

/// A file path as it can sit inside a JavaScript string (an import
/// specifier) on every platform. On Windows `canonicalize` answers
/// `\\?\D:\work\…` with backslashes: every backslash in a string literal is an
/// escape, and some are invalid (`\U`, `\x` without hex digits), so a page could
/// not parse at all. Forward slashes and no `\\?\` prefix: Windows opens
/// `C:/a/b.tsx` as it opens `C:\a\b.tsx`. Elsewhere the path is left as it is.
pub(crate) fn js_path(path: &std::path::Path) -> String {
    js_path_text(&path.to_string_lossy(), cfg!(windows))
}

/// Whether an import specifier names a file by absolute path, the form an
/// `@/` import takes once resolved (`js_path`). On Unix that is a leading `/`;
/// on Windows also a drive (`C:/…`). Elsewhere this is exactly the old test,
/// so nothing changes there.
pub(crate) fn is_file_specifier(specifier: &str) -> bool {
    specifier.starts_with('/') || (cfg!(windows) && has_drive_prefix(specifier))
}

fn has_drive_prefix(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\')
}

fn js_path_text(text: &str, windows: bool) -> String {
    if !windows {
        return text.to_string();
    }
    let plain = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.to_string()
    };
    plain.replace('\\', "/")
}

#[cfg(test)]
mod js_path_tests {
    use super::js_path_text;

    #[test]
    fn a_windows_path_becomes_a_specifier_with_no_escapes() {
        assert_eq!(js_path_text(r"\\?\D:\work\Ui\button.tsx", true), "D:/work/Ui/button.tsx");
        assert_eq!(js_path_text(r"C:\site-a\pages\home.tsx", true), "C:/site-a/pages/home.tsx");
        assert_eq!(js_path_text(r"\\?\UNC\server\share\ui\x.tsx", true), "//server/share/ui/x.tsx");
    }

    #[test]
    fn a_drive_prefix_is_a_letter_a_colon_and_a_slash() {
        use super::has_drive_prefix;
        assert!(has_drive_prefix("C:/site-a/x.tsx") && has_drive_prefix(r"d:\site-a\x.tsx"));
        assert!(!has_drive_prefix("zeb/react") && !has_drive_prefix("npm:react") && !has_drive_prefix("C:"));
        assert!(!has_drive_prefix("https://example.com/x.js"));
    }

    #[test]
    fn elsewhere_a_path_is_left_as_it_is() {
        assert_eq!(js_path_text("/var/lib/site-a/ui/button.tsx", false), "/var/lib/site-a/ui/button.tsx");
        assert_eq!(js_path_text(r"/odd\name.tsx", false), r"/odd\name.tsx");
    }
}

pub fn render(
    compiled: &CompiledTemplate,
    vars: &serde_json::Value,
    enabled_libraries: &[String],
) -> Result<RenderOutput, EngineError> {
    render::render(compiled, vars, enabled_libraries)
}

/// [`render`] for a project page: `google_tag` is the project's GA4 table,
/// embedded in the head for the browser to pick from.
pub fn render_page(
    compiled: &CompiledTemplate,
    vars: &serde_json::Value,
    enabled_libraries: &[String],
    google_tag: Option<&analytics::PageTag>,
) -> Result<RenderOutput, EngineError> {
    render::render_with(compiled, vars, enabled_libraries, google_tag)
}

pub fn prewarm(compiled: &CompiledTemplate) -> Result<(), EngineError> {
    render::prewarm(compiled)
}

/// Prepare a template root directory for use with the RWE runtime.
///
/// This function must be called once after the template files have been
/// written to `root`. It:
///
/// 1. Writes the `rwe.ts` shim into the root so legacy component files can
///    `import { useState, useRouter, Link } from "rwe"`.
/// 2. Walks every `.tsx / .ts / .jsx / .js` file under `root` and
///    rewrites:
///    - `from "rwe"` / `from 'rwe'`   → absolute path of the shim
///    - `from "@/..."` / `from '@/...'` → absolute resolved file path
///
/// Both rewrites are idempotent: if a file already contains the
/// resolved absolute path the content comparison skips the write.
pub fn prepare_template_root(root: &std::path::Path) -> Result<(), EngineError> {
    use std::fs;
    use std::path::PathBuf;

    const RWE_SHIM: &str = include_str!("../runtime/rwe.ts");

    // --- 1. Write the shim -------------------------------------------------
    let shim_path = root.join("rwe.ts");
    write_atomic(&shim_path, RWE_SHIM.as_bytes()).map_err(|e| {
        EngineError::new("RWE_PREPARE_SHIM", format!("failed writing rwe shim: {e}"))
    })?;

    // --- 2. Collect all script files ----------------------------------------
    fn collect(dir: &std::path::Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                collect(&path, out)?;
            } else if let Some(ext) = path.extension().and_then(|v| v.to_str()) {
                if matches!(ext, "tsx" | "ts" | "jsx" | "js") {
                    out.push(path);
                }
            }
        }
        Ok(())
    }

    let mut files = Vec::new();
    collect(root, &mut files).map_err(|e| {
        EngineError::new(
            "RWE_PREPARE_COLLECT",
            format!("failed collecting template files: {e}"),
        )
    })?;

    // --- 3. Rewrite imports in each file ------------------------------------
    for file in files {
        if file == shim_path {
            continue; // skip the shim itself
        }
        let source = fs::read_to_string(&file).map_err(|e| {
            EngineError::new(
                "RWE_PREPARE_READ",
                format!("failed reading '{}': {e}", file.display()),
            )
        })?;
        let rewritten = rewrite_source(&source, root)?;
        if rewritten != source {
            write_atomic(&file, rewritten.as_bytes()).map_err(|e| {
                EngineError::new(
                    "RWE_PREPARE_WRITE",
                    format!("failed writing '{}': {e}", file.display()),
                )
            })?;
        }
    }

    Ok(())
}

/// Replace a file in one step: write beside it, then rename over it. A
/// reader in another process — a second dev server, a parallel test — sees
/// the old file or the new one, never a truncated one mid-write. Every
/// process materializing the same template root writes the same bytes, so
/// which one wins does not matter; that none of them is seen half-done does.
pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    // Unique per write, not per process: threads of one test binary share a
    // pid and would otherwise rename each other's temp file away.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path
        .file_name()
        .and_then(|v| v.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{name}.{}.{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

fn rewrite_source(source: &str, root: &std::path::Path) -> Result<String, EngineError> {
    let mut out = source.to_string();
    out = rewrite_imports_variant(&out, root, '"')?;
    out = rewrite_imports_variant(&out, root, '\'')?;
    Ok(out)
}

fn rewrite_imports_variant(
    source: &str,
    root: &std::path::Path,
    quote: char,
) -> Result<String, EngineError> {
    use std::fs;

    let marker = format!("from {quote}");
    let mut out = source.to_string();
    let mut cursor = 0usize;

    while let Some(rel_idx) = out[cursor..].find(marker.as_str()) {
        let idx = cursor + rel_idx;
        let spec_start = idx + marker.len();
        let Some(end_rel) = out[spec_start..].find(quote) else {
            break;
        };
        let spec_end = spec_start + end_rel;
        let rel = &out[spec_start..spec_end];

        // Refused here rather than in the compiler's allowlist, because that
        // check never sees a component file. Left alone, `zeb` reaches the
        // module loader, which resolves it against the temp root and reports a
        // missing path — an error naming a directory the writer never chose.
        if rel == "zeb" {
            return Err(EngineError::new(
                "RWE_IMPORT_NOT_ALLOWED",
                "import from 'zeb' is not allowed; hooks and helpers come from \"zeb/react\" \
                 — write `from \"zeb/react\"` instead"
                    .to_string(),
            ));
        }

        if rel == "rwe" {
            let shim = root.join("rwe.ts");
            let resolved = fs::canonicalize(&shim).unwrap_or(shim);
            let resolved_str = js_path(&resolved);
            out.replace_range(spec_start..spec_end, &resolved_str);
            cursor = spec_start + resolved_str.len();
            continue;
        }

        if !rel.starts_with("@/") {
            cursor = spec_end + 1;
            continue;
        }

        let resolved = resolve_alias(root, rel.trim_start_matches("@/"))?;
        out.replace_range(spec_start..spec_end, &resolved);
        cursor = spec_start + resolved.len();
    }

    Ok(out)
}

fn resolve_alias(root: &std::path::Path, rel: &str) -> Result<String, EngineError> {
    use std::fs;
    use std::path::PathBuf;

    let base = root.join(rel);
    if base.exists() {
        let abs = fs::canonicalize(&base).unwrap_or(base);
        return Ok(js_path(&abs));
    }
    for ext in [".tsx", ".ts", ".jsx", ".js"] {
        let candidate = PathBuf::from(format!("{}{ext}", base.display()));
        if candidate.exists() {
            let abs = fs::canonicalize(&candidate).unwrap_or(candidate);
            return Ok(js_path(&abs));
        }
    }
    for index in ["index.tsx", "index.ts", "index.jsx", "index.js"] {
        let candidate = base.join(index);
        if candidate.exists() {
            let abs = fs::canonicalize(&candidate).unwrap_or(candidate);
            return Ok(js_path(&abs));
        }
    }
    Ok(js_path(&base))
}
