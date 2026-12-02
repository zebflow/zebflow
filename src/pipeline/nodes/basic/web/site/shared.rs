//! A generated page's styles and client program, moved out of the page into
//! files every page of the site shares.
//!
//! The render inlines them (`page::build_static_html`) so a page opens on its
//! own; written once per site they would repeat in every page: 60 KB of
//! program and the same CSS, a thousand times over. Each block becomes a file
//! under `_assets/site/` named by its content's hash, so pages that render the
//! same template share one program file and pages with the same styles one
//! CSS file, and a file already written is never written again.
//!
//! What moves: the engine's `<style data-rwe-…>` blocks, the project theme
//! (`<style data-project-theme>`), and the page program
//! (`<script type="module" data-zf-static-rwe>`). What stays: the page's own
//! state (`<script type="application/json" id="__rwe_payload">`), which is
//! different on every page.
//!
//! The program's imports were written relative to the page (`../../_assets/…`);
//! moved to `_assets/site/`, each is rewritten relative to the file, which makes
//! the program the same bytes whatever folder its page sits in.

use sha2::{Digest, Sha256};

/// Where shared files go, under the site folder.
pub const SHARED_DIR: &str = "_assets/site";

/// One shared file: its path under the site folder and its bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct SharedFile {
    pub rel: String,
    pub bytes: Vec<u8>,
    pub kind: &'static str,
}

fn short_hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))[..20].to_string()
}

/// `../` once per folder the page sits in: `a/b/c.html` → `../../`.
fn up_from(page_path: &str) -> String {
    "../".repeat(page_path.matches('/').count())
}

/// A path relative to the page's folder, resolved inside the site; `None`
/// when it leaves the site.
fn resolve_in_site(page_path: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = page_path.split('/').collect();
    parts.pop();
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// A site path written relative to `_assets/site/`.
fn relative_to_shared_dir(site_path: &str) -> String {
    match site_path.strip_prefix("_assets/") {
        Some(rest) if rest.starts_with("site/") => format!("./{}", &rest["site/".len()..]),
        Some(rest) => format!("../{rest}"),
        None => format!("../../{site_path}"),
    }
}

/// Rewrite every relative import specifier (`from "…"`, `import "…"`,
/// `import("…")`) from page-relative to `_assets/site/`-relative.
fn rebase_imports(page_path: &str, program: &str) -> String {
    let bytes = program.as_bytes();
    let mut out = String::with_capacity(program.len());
    let mut i = 0;
    while i < bytes.len() {
        let q = bytes[i];
        if (q == b'"' || q == b'\'') && (program[i + 1..].starts_with('.') || program[i + 1..].starts_with("_assets/")) {
            let before = program[..i].trim_end();
            let is_import = before.ends_with("from") || before.ends_with("import") || before.ends_with("import(");
            if let Some(len) = program[i + 1..].find(q as char)
                && is_import
            {
                let spec = &program[i + 1..i + 1 + len];
                // A top-level page writes its site paths bare (`_assets/…`).
                if (spec.starts_with("./") || spec.starts_with("../") || spec.starts_with("_assets/"))
                    && let Some(site_path) = resolve_in_site(page_path, spec)
                {
                    out.push(q as char);
                    out.push_str(&relative_to_shared_dir(&site_path));
                    out.push(q as char);
                    i += len + 2;
                    continue;
                }
            }
        }
        let ch = program[i..].chars().next().expect("in bounds");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Undo the escaping the inline block needed (`<\/script>`, `<\/style>`).
fn unescape(body: &str, tag: &str) -> String {
    body.replace(&format!("<\\/{tag}>"), &format!("</{tag}>"))
}

/// Move the shareable blocks out of `html`. Answers the page and the files
/// it now links, each to be written once under the site folder.
pub fn share_page_assets(page_path: &str, html: &str) -> (String, Vec<SharedFile>) {
    let up = up_from(page_path);
    let mut files: Vec<SharedFile> = Vec::new();
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    loop {
        let style = rest.find("<style");
        let script = rest.find("<script type=\"module\" data-zf-static-rwe>");
        let Some(start) = [style, script].into_iter().flatten().min() else { break };
        let is_style = Some(start) == style;
        let tag = if is_style { "style" } else { "script" };
        let open_end = match rest[start..].find('>') {
            Some(e) => start + e + 1,
            None => break,
        };
        let opening = &rest[start..open_end];
        let shareable = !is_style || opening.contains("data-rwe-") || opening.contains("data-project-theme");
        let close = format!("</{tag}>");
        let Some(body_len) = rest[open_end..].find(&close) else { break };
        let body = &rest[open_end..open_end + body_len];
        let after = open_end + body_len + close.len();
        out.push_str(&rest[..start]);
        if shareable && !body.trim().is_empty() {
            let (content, ext, kind) = if is_style {
                (unescape(body, "style"), "css", "shared_css")
            } else {
                (rebase_imports(page_path, &unescape(body, "script")), "mjs", "shared_script")
            };
            let rel = format!("{SHARED_DIR}/{}.{ext}", short_hash(content.as_bytes()));
            if is_style {
                out.push_str(&format!("<link rel=\"stylesheet\" href=\"{up}{rel}\">"));
            } else {
                out.push_str(&format!("<script type=\"module\" src=\"{up}{rel}\"></script>"));
            }
            if !files.iter().any(|f| f.rel == rel) {
                files.push(SharedFile { rel, bytes: content.into_bytes(), kind });
            }
        } else {
            out.push_str(&rest[start..after]);
        }
        rest = &rest[after..];
    }
    out.push_str(rest);
    (out, files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(prefix: &str) -> String {
        format!(
            "<html><head><style data-rwe-tw>.a{{color:red}}</style><style data-rwe-style=\"0\">body{{margin:0}}</style>\
             <style>.mine{{}}</style></head><body><div id=\"__rwe_root\">x</div>\
             <script type=\"application/json\" id=\"__rwe_payload\">{{\"n\":1}}</script>\
             <script type=\"module\" data-zf-static-rwe>import {{ h }} from \"{prefix}_assets/libraries/zeb/react/0.1/runtime/zeb_react.mjs\"; \
             const later = import(\"{prefix}_assets/project/x.mjs\"); const s = \"<\\/script>\"; const t = \"../not-an-import\";</script></body></html>"
        )
    }

    #[test]
    fn styles_and_program_become_shared_files_and_the_state_stays() {
        let (html, files) = share_page_assets("notes/site-a/first-note.html", &page("../../"));
        assert_eq!(files.len(), 3, "{files:?}");
        assert!(html.contains("<link rel=\"stylesheet\" href=\"../../_assets/site/"), "{html}");
        assert!(html.contains("<script type=\"module\" src=\"../../_assets/site/"), "{html}");
        assert!(html.contains("id=\"__rwe_payload\">{\"n\":1}</script>"), "page state stays inline: {html}");
        assert!(html.contains("<style>.mine{}</style>"), "an author's own style block stays: {html}");
        assert!(!html.contains("data-zf-static-rwe"), "{html}");
        let program = files.iter().find(|f| f.kind == "shared_script").unwrap();
        let text = String::from_utf8(program.bytes.clone()).unwrap();
        assert!(text.contains("from \"../libraries/zeb/react/0.1/runtime/zeb_react.mjs\""), "{text}");
        assert!(text.contains("import(\"../project/x.mjs\")"), "{text}");
        assert!(text.contains("\"</script>\""), "the inline escaping is undone in the file");
        assert!(text.contains("\"../not-an-import\""), "a plain string is not an import and is left alone");
    }

    #[test]
    fn the_same_template_at_any_depth_shares_one_program_file() {
        let (_, deep) = share_page_assets("notes/site-a/first-note.html", &page("../../"));
        let (_, top) = share_page_assets("index.html", &page(""));
        let prog = |fs: &Vec<SharedFile>| fs.iter().find(|f| f.kind == "shared_script").unwrap().clone();
        assert_eq!(prog(&deep), prog(&top), "one program file, whatever folder the page sits in");
        let (html, _) = share_page_assets("index.html", &page(""));
        assert!(html.contains("src=\"_assets/site/"), "a top-level page links without ../: {html}");
    }

    #[test]
    fn a_page_without_a_program_shares_only_its_styles() {
        let html = "<html><head><style data-rwe-tw>.a{}</style></head><body><div>x</div></body></html>";
        let (out, files) = share_page_assets("a.html", html);
        assert_eq!(files.len(), 1);
        assert!(!out.contains("<script"), "{out}");
    }
}
