//! `web.site.generate` through real pipelines, read back where a visitor
//! reads it: the folder's `serve` origin (`kinds/zebfs-acl`, `public_execute`)
//! and the project's file host (`addressing.md` §2b, inert).
//!
//! Page mode (`--template … --path …`): a page is written, served, shares one
//! `_assets/` with its siblings, is `unchanged` on a second identical run, and
//! `--on-conflict skip|error` leave a changed page as it was. Docs mode
//! (`--from`): Markdown under `docs/<folder>/` becomes pages in `_meta.yaml`
//! and front-matter order, a search index, and — once the folder has a serve
//! origin — a sitemap and canonical links; the template is scaffolded when
//! missing. The manifest and every dot path answer 404 on both hosts
//! (`/.well-known/` is covered by `published_mcp::a_dot_path_is_never_served_except_well_known`).
//!
//! Every resource goes through its API: templates and Markdown through the
//! repository API, pipelines through the DSL endpoint, exposure through the
//! Files access API. Nothing is written into the data root directly.

use std::fs;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt;

use zebflow::pipeline::nodes::basic::web::site;
use zebflow::platform::{PlatformConfig, build_router};

const OWNER: &str = "superadmin";
const PROJECT: &str = "default";
/// The project's automatic dev host, used as a folder's `serve` origin.
const SITE_HOST: &str = "default.superadmin.localhost";
const SITE_ORIGIN: &str = "http://default.superadmin.localhost";
/// The project's automatic file host.
const FILE_HOST: &str = "default.superadmin.fs.localhost";

struct TestDir(std::path::PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(name: &str) -> TestDir {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    TestDir(std::env::temp_dir().join(format!("zebflow-platform-{name}-{now}")))
}

async fn app_at(root: &TestDir) -> axum::Router {
    let mut config = PlatformConfig::default();
    config.data_root = root.0.clone();
    config.default_password = "test-pass".to_string();
    build_router(config).await.expect("platform router")
}

async fn login(app: &axum::Router) -> String {
    let form = serde_urlencoded::to_string([("identifier", "superadmin"), ("password", "test-pass")]).expect("form");
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/login")
                .method("POST")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form))
                .expect("request"),
        )
        .await
        .expect("login");
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    response.headers().get(header::SET_COOKIE).expect("cookie").to_str().expect("text").split(';').next().unwrap().to_string()
}

async fn text_of(response: axum::response::Response) -> (StatusCode, HeaderMap, String) {
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.expect("body");
    (status, headers, String::from_utf8_lossy(&bytes).to_string())
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

async fn send(app: &axum::Router, cookie: &str, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let request = Request::builder()
        .uri(uri)
        .method(method)
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("request");
    let (status, _, text) = text_of(app.clone().oneshot(request).await.expect("response")).await;
    (status, parse(&text))
}

fn api(path: &str) -> String {
    format!("/api/projects/{OWNER}/{PROJECT}{path}")
}

/// Writes one repository file through the repository API.
async fn put_repo_file(app: &axum::Router, cookie: &str, path: &str, content: &str) {
    let request = Request::builder()
        .uri(api(&format!("/repo/file?path={path}")))
        .method("PUT")
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(content.to_string()))
        .expect("request");
    let (status, _, text) = text_of(app.clone().oneshot(request).await.expect("response")).await;
    assert_eq!(status, StatusCode::OK, "PUT {path}: {text}");
}

async fn repo_file_status(app: &axum::Router, cookie: &str, path: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .uri(api(&format!("/repo/file?path={path}")))
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("request");
    let (status, _, text) = text_of(app.clone().oneshot(request).await.expect("response")).await;
    (status, text)
}

/// A stored object's bytes as the Studio reads them (signed in).
async fn store_object(app: &axum::Router, cookie: &str, key: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .uri(api(&format!("/files/object?ref={key}")))
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .expect("request");
    let (status, _, text) = text_of(app.clone().oneshot(request).await.expect("response")).await;
    (status, text)
}

/// A visitor's GET on `host`: no cookie.
async fn visit(app: &axum::Router, host: &str, uri: &str) -> (StatusCode, HeaderMap, String) {
    let request = Request::builder().uri(uri).header(header::HOST, host).body(Body::empty()).expect("request");
    text_of(app.clone().oneshot(request).await.expect("response")).await
}

async fn dsl(app: &axum::Router, cookie: &str, line: &str) -> Value {
    send(app, cookie, "POST", &api("/pipelines/dsl"), json!({ "dsl": line })).await.1
}

async fn publish(app: &axum::Router, cookie: &str, name: &str, body: &str) {
    for line in [format!("register pipelines/tests/{name} -- {body}"), format!("activate pipeline pipelines/tests/{name}.zf.json")] {
        let answer = dsl(app, cookie, &line).await;
        assert_eq!(answer["ok"], json!(true), "{line}: {answer}");
    }
}

async fn execute(app: &axum::Router, cookie: &str, name: &str, input: Value) -> (StatusCode, Value) {
    send(
        app,
        cookie,
        "POST",
        &api("/pipelines/execute"),
        json!({ "file_rel_path": format!("pipelines/tests/{name}.zf.json"), "trigger": "manual", "input": input }),
    )
    .await
}

/// Runs and answers `output.site`, panicking on a failed run.
async fn generate(app: &axum::Router, cookie: &str, name: &str, input: Value) -> Value {
    let (status, body) = execute(app, cookie, name, input).await;
    assert_eq!(status, StatusCode::OK, "{name}: {body}");
    body["output"]["site"].clone()
}

/// Serves `folder` as a site on the dev host (`public_execute`).
async fn serve_folder(app: &axum::Router, cookie: &str, folder: &str) {
    let (status, body) = send(
        app,
        cookie,
        "PUT",
        &api("/files/access"),
        json!({ "path": folder, "access": "public_execute", "scope": "prefix", "serve": [SITE_ORIGIN] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

const ALBUM_TEMPLATE: &str = r#"export const page = { head: { title: "Demo album" } };

export default function AlbumPage(input) {
  return (
    <Page>
      <main>
        <img src="/assets/branding/logo.svg" alt="logo" />
        <h1>{input.manual.title}</h1>
        <p>{input.manual.note}</p>
      </main>
    </Page>
  );
}
"#;

async fn album_site(app: &axum::Router, cookie: &str) {
    put_repo_file(app, cookie, "pages/album.tsx", ALBUM_TEMPLATE).await;
    publish(app, cookie, "site-page", r#"| trigger.manual | web.site.generate --template pages/album.tsx --path "{{ input.manual.path }}""#).await;
}

/// A page is written under `site/`, answers `site` and keeps the payload,
/// opens on its folder's serve origin with its shared `_assets/`, is inert
/// on the file host, and an identical second run rewrites nothing.
#[tokio::test]
async fn a_generated_page_is_served_where_its_folder_is_served() {
    let root = temp_dir("site-generate-page");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    album_site(&app, &cookie).await;

    let home_input = json!({ "path": "index.html", "title": "Demo Records", "note": "Welcome to site-a." });
    let (status, body) = execute(&app, &cookie, "site-page", home_input.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut keys: Vec<&String> = body["output"].as_object().expect("output").keys().collect();
    keys.sort();
    // The run's value keeps the manual trigger's envelope as `manual`.
    assert_eq!(keys, vec!["manual", "site"], "one key added, the rest kept: {body}");
    let home = &body["output"]["site"];
    assert_eq!(home["mode"], json!("page"), "{home}");
    assert_eq!(home["status"], json!("written"), "{home}");
    assert_eq!(home["path"], json!("site/index.html"), "{home}");
    assert_eq!(home["route"], json!("/"), "{home}");
    assert_eq!(home["folder"], json!("site"), "{home}");
    assert_eq!(home["template"], json!("pages/album.tsx"), "{home}");
    assert_eq!(home["manifest_path"], json!("site/.zebflow-static-site.json"), "{home}");
    assert_eq!(home["file"]["__zf_type"], json!("file_ref"), "{home}");
    assert_eq!(home["file"]["ref"], json!("site/index.html"), "{home}");
    assert!(home["store"].is_string(), "the store is named: {home}");
    assert_eq!(home["origin"], json!(null), "no serve rule yet, so no origin: {home}");

    let album = generate(&app, &cookie, "site-page", json!({ "path": "albums/demo-album.html", "title": "Demo Album One", "note": "Ten demo tracks." })).await;
    assert_eq!(album["status"], json!("written"), "{album}");
    assert_eq!(album["route"], json!("/albums/demo-album.html"), "{album}");
    assert_eq!(album["asset_group"], home["asset_group"], "one template, one asset group");

    // Private until served: the site host does not answer the folder yet.
    assert_eq!(visit(&app, SITE_HOST, "/albums/demo-album.html").await.0, StatusCode::NOT_FOUND);

    serve_folder(&app, &cookie, "site").await;
    let (status, _, html) = visit(&app, SITE_HOST, "/").await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(html.contains("Demo Records") && html.contains("Welcome to site-a."), "{html}");
    assert!(!html.contains("RWE component error"), "{html}");
    assert!(html.contains("\"./_assets/branding/logo.svg\""), "a root page links its assets relatively: {html}");

    for uri in ["/albums/demo-album.html", "/albums/demo-album"] {
        let (status, _, page) = visit(&app, SITE_HOST, uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(page.contains("Demo Album One"), "{uri}: {page}");
        assert!(page.contains("../_assets/branding/logo.svg"), "a nested page reaches the same _assets/: {page}");
    }
    let (status, headers, svg) = visit(&app, SITE_HOST, "/_assets/branding/logo.svg").await;
    assert_eq!(status, StatusCode::OK);
    assert!(svg.contains("<svg"), "{svg}");
    assert!(headers.get(header::CONTENT_TYPE).is_some_and(|v| v.to_str().unwrap_or("").starts_with("image/svg")));

    // The manifest lists the shared asset once, for both pages.
    let (status, manifest) = store_object(&app, &cookie, "site/.zebflow-static-site.json").await;
    assert_eq!(status, StatusCode::OK, "the Studio's signed-in object read answers a dot file: {manifest}");
    let manifest = parse(&manifest);
    let pages: Vec<&str> = manifest["pages"].as_array().expect("pages").iter().filter_map(|p| p["path"].as_str()).collect();
    assert_eq!(pages, vec!["albums/demo-album.html", "index.html"], "{manifest}");
    let logos = manifest["assets"].as_array().expect("assets").iter().filter(|a| a["path"] == json!("_assets/branding/logo.svg")).count();
    assert_eq!(logos, 1, "{manifest}");

    // The manifest and any dot path are never served, encoded or not.
    for uri in ["/.zebflow-static-site.json", "/%2Ezebflow-static-site.json", "/%2ezebflow-static-site.json", "/_assets/.zebflow-static-site.json"] {
        assert_eq!(visit(&app, SITE_HOST, uri).await.0, StatusCode::NOT_FOUND, "{uri}");
    }

    // The file host answers the same object inert: sandboxed, downloaded.
    let (status, headers, _) = visit(&app, FILE_HOST, "/site/index.html").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(header::CONTENT_SECURITY_POLICY).and_then(|v| v.to_str().ok()), Some("sandbox"));
    assert!(headers.get(header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).is_some_and(|v| v.starts_with("attachment")));
    assert_eq!(visit(&app, FILE_HOST, "/site/.zebflow-static-site.json").await.0, StatusCode::NOT_FOUND);

    // A second identical run writes nothing.
    let again = generate(&app, &cookie, "site-page", home_input).await;
    assert_eq!(again["status"], json!("unchanged"), "{again}");
    assert_eq!(again["origin"], json!(SITE_ORIGIN), "the origin comes from the serve rule: {again}");
}

/// A changed page: `skip` leaves it and says so, `error` fails the run with
/// the conflict code and leaves it, identical content is never a conflict,
/// and the default overwrites.
#[tokio::test]
async fn on_conflict_skip_and_error_leave_a_changed_page_as_it_was() {
    let root = temp_dir("site-generate-conflict");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    album_site(&app, &cookie).await;
    for (name, policy) in [("site-page-skip", "skip"), ("site-page-error", "error")] {
        publish(
            &app,
            &cookie,
            name,
            &format!(r#"| trigger.manual | web.site.generate --template pages/album.tsx --path "{{{{ input.manual.path }}}}" --on-conflict {policy}"#),
        )
        .await;
    }
    let first = json!({ "path": "index.html", "title": "Version one", "note": "demo" });
    let second = json!({ "path": "index.html", "title": "Version two", "note": "demo" });
    assert_eq!(generate(&app, &cookie, "site-page", first.clone()).await["status"], json!("written"));

    let skipped = generate(&app, &cookie, "site-page-skip", second.clone()).await;
    assert_eq!(skipped["status"], json!("skipped"), "{skipped}");
    let (_, html) = store_object(&app, &cookie, "site/index.html").await;
    assert!(html.contains("Version one") && !html.contains("Version two"), "skip left the page: {html}");

    let (status, refused) = execute(&app, &cookie, "site-page-error", second.clone()).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    // The execute API answers the node's own code, not a wrapper.
    assert_eq!(refused["error"]["code"], json!(site::CODE_CONFLICT), "{refused}");
    let (_, html) = store_object(&app, &cookie, "site/index.html").await;
    assert!(html.contains("Version one"), "error left the page: {html}");

    let same = generate(&app, &cookie, "site-page-error", first).await;
    assert_eq!(same["status"], json!("unchanged"), "identical content is no conflict: {same}");

    let overwritten = generate(&app, &cookie, "site-page", second).await;
    assert_eq!(overwritten["status"], json!("written"), "{overwritten}");
    let (_, html) = store_object(&app, &cookie, "site/index.html").await;
    assert!(html.contains("Version two"), "{html}");

    // Skip and error are decided before anything is written: a template that
    // links an asset the site lacks leaves no asset and no manifest entry.
    put_repo_file(&app, &cookie, "pages/album-v2.tsx", &ALBUM_TEMPLATE.replace("logo.svg", "logo.png")).await;
    for (name, policy) in [("site-v2-skip", "skip"), ("site-v2-error", "error")] {
        publish(
            &app,
            &cookie,
            name,
            &format!(r#"| trigger.manual | web.site.generate --template pages/album-v2.tsx --path "{{{{ input.manual.path }}}}" --on-conflict {policy}"#),
        )
        .await;
    }
    let third = json!({ "path": "index.html", "title": "Version three", "note": "demo" });
    assert_eq!(generate(&app, &cookie, "site-v2-skip", third.clone()).await["status"], json!("skipped"));
    let (status, refused) = execute(&app, &cookie, "site-v2-error", third).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(store_object(&app, &cookie, "site/_assets/branding/logo.png").await.0, StatusCode::NOT_FOUND, "no asset written");
    let (_, manifest) = store_object(&app, &cookie, "site/.zebflow-static-site.json").await;
    let templates: Vec<String> = parse(&manifest)["templates"].as_array().expect("templates").iter().filter_map(|t| t["template"].as_str().map(str::to_string)).collect();
    assert_eq!(templates, vec!["pages/album.tsx"], "no manifest entry for a page not written: {manifest}");
}

/// A page generated from a webhook embeds its input for hydration, so the
/// request that triggered it — the caller's address, browser, referrer,
/// cookie and Authorization header — must not be part of that input: the
/// page renders from the payload without the trigger's `headers`, `cookies`
/// and `auth` (`web.site.generate`'s description; `addressing.md` §0).
#[tokio::test]
async fn a_page_generated_from_a_request_does_not_publish_the_request() {
    let root = temp_dir("site-generate-request");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    put_repo_file(
        &app,
        &cookie,
        "pages/note.tsx",
        "export default function Note(input) {\n  return (<Page><main><h1>{input.webhook.body.title}</h1></main></Page>);\n}\n",
    )
    .await;
    publish(
        &app,
        &cookie,
        "site-from-request",
        r#"| trigger.webhook --route /notes/publish --method POST | web.site.generate --template pages/note.tsx --path notes/latest.html | web.response.send --body "{{ { path: input.site.path, status: input.site.status } }}""#,
    )
    .await;
    let bearer = "Bearer demo-request-token-not-for-pages";
    let request = Request::builder()
        .uri(format!("/wh/{OWNER}/{PROJECT}/notes/publish"))
        .method("POST")
        .header(header::COOKIE, &cookie)
        .header(header::AUTHORIZATION, bearer)
        .header("x-forwarded-for", "203.0.113.10")
        .header(header::USER_AGENT, "demo-agent/1.0")
        .header(header::REFERER, "https://example.com/private-referrer")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "title": "A demo note" }).to_string()))
        .expect("request");
    let (status, _, answer) = text_of(app.clone().oneshot(request).await.expect("response")).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(parse(&answer)["path"], json!("site/notes/latest.html"), "{answer}");

    let (status, html) = store_object(&app, &cookie, "site/notes/latest.html").await;
    assert_eq!(status, StatusCode::OK);
    assert!(html.contains("A demo note"), "{html}");
    let session = cookie.split_once('=').map(|(_, value)| value).unwrap_or(&cookie);
    assert!(!html.contains(session), "the generated page carries the requester's session cookie");
    assert!(!html.contains("demo-request-token-not-for-pages"), "the generated page carries the request's Authorization header");
    for (what, value) in [("address", "203.0.113.10"), ("browser", "demo-agent/1.0"), ("referrer", "private-referrer")] {
        assert!(!html.contains(value), "the generated page carries the caller's {what}");
    }
    // The body the author rendered is the page's; it is still there to hydrate.
    assert!(html.contains("\"title\":\"A demo note\""), "{html}");
}

/// A small handbook: a root page, two folders whose `_meta.yaml` order
/// contradicts their alphabetical order, and two pages whose front-matter
/// order does the same.
async fn handbook(app: &axum::Router, cookie: &str) {
    for (path, content) in [
        ("docs/handbook/_meta.yaml", "title: Demo Handbook\n"),
        ("docs/handbook/index.md", "# Welcome\n\nThe demo handbook home.\n"),
        ("docs/handbook/setup/_meta.yaml", "title: Setup\norder: 1\n"),
        ("docs/handbook/setup/install.md", "---\ntitle: Install\norder: 1\n---\n# Install\n\nInstall the demo app.\n"),
        ("docs/handbook/setup/configure.md", "---\ntitle: Configure\norder: 2\n---\n# Configure\n\nConfigure site-a.\n"),
        ("docs/handbook/advanced/_meta.yaml", "title: Advanced\norder: 2\n"),
        ("docs/handbook/advanced/tuning.md", "---\ntitle: Tuning\n---\n# Tuning\n\nTune the demo cache.\n"),
    ] {
        put_repo_file(app, cookie, path, content).await;
    }
    publish(app, cookie, "docs-build", "| trigger.manual | web.site.generate --from handbook --folder handbook-site").await;
}

/// The addresses in the index's first metadata block, in page order — the
/// reading order the whole build follows.
fn search_hrefs(metadata: &str) -> Vec<String> {
    let block = parse(metadata);
    let entries = block.as_object().expect("a metadata block");
    let mut indexes: Vec<usize> = entries.keys().filter_map(|key| key.parse().ok()).collect();
    indexes.sort_unstable();
    indexes.iter().filter_map(|i| entries[&i.to_string()]["href"].as_str().map(str::to_string)).collect()
}

/// The sidebar is the server-rendered `<nav>` between "Contents" and `<main`.
fn sidebar(html: &str) -> &str {
    let start = html.find("Contents").expect("the scaffold's sidebar heading");
    let end = html[start..].find("<main").map(|i| start + i).unwrap_or(html.len());
    &html[start..end]
}

/// Markdown to a served docs site: pages, the scaffolded template, the
/// sidebar and the search index in `_meta.yaml` / front-matter order, and the
/// sitemap and canonical links once the folder has a serve origin.
#[tokio::test]
async fn a_docs_folder_becomes_a_served_site_in_meta_order() {
    let root = temp_dir("site-generate-docs");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    handbook(&app, &cookie).await;
    assert_eq!(repo_file_status(&app, &cookie, site::DEFAULT_DOCS_TEMPLATE).await.0, StatusCode::NOT_FOUND, "no template before the first build");

    let first = generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(first["mode"], json!("docs"), "{first}");
    assert_eq!(first["status"], json!("ok"), "{first}");
    assert_eq!(first["name"], json!("Demo Handbook"), "the root _meta.yaml names the site: {first}");
    assert_eq!(first["template"], json!(site::DEFAULT_DOCS_TEMPLATE), "{first}");
    assert_eq!(first["from"], json!("handbook"), "{first}");
    assert_eq!(first["folder"], json!("handbook-site"), "{first}");
    assert_eq!(first["page_count"], json!(4), "{first}");
    assert_eq!(first["search_manifest_path"], json!("handbook-site/search/manifest.json"), "{first}");
    // The machine-readable surface is written from the first build; before the
    // folder is served its addresses are the routes themselves.
    assert_eq!(first["sitemap_path"], json!("handbook-site/sitemap.xml"), "{first}");
    assert_eq!(first["robots_path"], json!("handbook-site/robots.txt"), "{first}");
    assert_eq!(first["llms_path"], json!("handbook-site/llms.txt"), "{first}");

    let (status, template) = repo_file_status(&app, &cookie, site::DEFAULT_DOCS_TEMPLATE).await;
    assert_eq!(status, StatusCode::OK, "the scaffold was written");
    assert!(template.contains("DocsTemplate"), "{template}");

    serve_folder(&app, &cookie, "handbook-site").await;
    let second = generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(second["origin"], json!(SITE_ORIGIN), "{second}");
    assert_eq!(second["sitemap_path"], json!("handbook-site/sitemap.xml"), "{second}");
    let third = generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(third["generated_files"], json!(0), "an unchanged build rewrites nothing: {third}");

    let (status, _, home) = visit(&app, SITE_HOST, "/").await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert!(home.contains("<title>Welcome | Demo Handbook</title>"), "{home}");
    assert!(!home.contains("RWE component error"), "{home}");

    let (status, _, install) = visit(&app, SITE_HOST, "/setup/install/").await;
    assert_eq!(status, StatusCode::OK, "{install}");
    assert!(install.contains("<title>Install | Demo Handbook</title>"), "{install}");
    // zeb/markdown renders on the server, so the body is in the HTML.
    assert!(install.contains("Install the demo app."), "{install}");
    assert!(install.contains("http://default.superadmin.localhost/setup/install/"), "canonical link: {install}");

    // `_meta.yaml` orders the folders, front matter the pages — not titles.
    let nav = sidebar(&install);
    let at = |needle: &str| nav.find(needle).unwrap_or_else(|| panic!("{needle} in the sidebar: {nav}"));
    assert!(at("Setup") < at("Advanced"), "folder order from _meta.yaml: {nav}");
    assert!(at("Install") < at("Configure"), "page order from front matter: {nav}");

    let (status, _, metadata) = visit(&app, SITE_HOST, "/search/m-0.json").await;
    assert_eq!(status, StatusCode::OK, "{metadata}");
    assert_eq!(search_hrefs(&metadata), vec!["/", "/setup/install/", "/setup/configure/", "/advanced/tuning/"], "reading order: {metadata}");
    // A word from a page's body is findable, in the chunk its first letter
    // names — which the manifest lists, and the page only ever fetches from.
    let (status, _, manifest) = visit(&app, SITE_HOST, "/search/manifest.json").await;
    assert_eq!(status, StatusCode::OK, "{manifest}");
    assert!(parse(&manifest)["term_chunks"].as_array().expect("chunks").iter().any(|id| id == "c"), "{manifest}");
    let (status, _, chunk) = visit(&app, SITE_HOST, "/search/t-c.json").await;
    assert_eq!(status, StatusCode::OK, "{chunk}");
    assert!(parse(&chunk).get("cache").is_some(), "a body word is in the index: {chunk}");

    // Every page also answers as Markdown, and the answer-engine files exist.
    let (status, _, twin) = visit(&app, SITE_HOST, "/setup/install/index.md").await;
    assert_eq!(status, StatusCode::OK, "{twin}");
    assert!(twin.contains("Install the demo app."), "{twin}");
    let (status, _, robots) = visit(&app, SITE_HOST, "/robots.txt").await;
    assert_eq!(status, StatusCode::OK, "{robots}");
    assert!(robots.contains(&format!("Sitemap: {SITE_ORIGIN}/sitemap.xml")), "{robots}");
    let (status, _, llms) = visit(&app, SITE_HOST, "/llms.txt").await;
    assert_eq!(status, StatusCode::OK, "{llms}");
    assert!(llms.contains("[Install]"), "{llms}");

    let (status, _, sitemap) = visit(&app, SITE_HOST, "/sitemap.xml").await;
    assert_eq!(status, StatusCode::OK, "{sitemap}");
    for route in ["/", "/setup/install/", "/setup/configure/", "/advanced/tuning/"] {
        assert!(sitemap.contains(&format!("<loc>{SITE_ORIGIN}{route}</loc>")), "{route} in {sitemap}");
    }
    assert_eq!(visit(&app, SITE_HOST, "/.zebflow-static-site.json").await.0, StatusCode::NOT_FOUND);
}

/// A removed or renamed Markdown page leaves the search index, the sitemap
/// and the manifest on the next build.
#[tokio::test]
async fn a_removed_or_renamed_page_leaves_the_index_sitemap_and_manifest() {
    let root = temp_dir("site-generate-docs-removed");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    handbook(&app, &cookie).await;
    serve_folder(&app, &cookie, "handbook-site").await;
    generate(&app, &cookie, "docs-build", json!({})).await;

    let (status, body) = send(&app, &cookie, "DELETE", &api("/repo/file?path=docs/handbook/advanced/tuning.md"), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &app,
        &cookie,
        "POST",
        &api("/repo/move"),
        json!({ "from_path": "docs/handbook/setup/configure.md", "to_path": "docs/handbook/setup/settings.md" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rebuilt = generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(rebuilt["page_count"], json!(3), "{rebuilt}");

    let (_, _, metadata) = visit(&app, SITE_HOST, "/search/m-0.json").await;
    assert_eq!(search_hrefs(&metadata), vec!["/", "/setup/install/", "/setup/settings/"], "{metadata}");
    let (_, _, sitemap) = visit(&app, SITE_HOST, "/sitemap.xml").await;
    assert!(!sitemap.contains("/advanced/tuning/") && !sitemap.contains("/setup/configure/"), "{sitemap}");
    let (status, _, renamed) = visit(&app, SITE_HOST, "/setup/settings/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(renamed.contains("Configure site-a."), "{renamed}");

    let (status, manifest) = store_object(&app, &cookie, "handbook-site/.zebflow-static-site.json").await;
    assert_eq!(status, StatusCode::OK, "{manifest}");
    let pages: Vec<String> = parse(&manifest)["pages"].as_array().expect("pages").iter().filter_map(|p| p["path"].as_str().map(str::to_string)).collect();
    assert_eq!(pages, vec!["index.html", "setup/install/index.html", "setup/settings/index.html"], "{manifest}");
}

/// A page no longer generated is removed: its HTML leaves the store with its
/// manifest record, so the site stops serving it. Also after a template edit,
/// which changes the asset group the build records.
#[tokio::test]
async fn a_removed_page_stops_being_served() {
    let root = temp_dir("site-generate-docs-stale");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    handbook(&app, &cookie).await;
    serve_folder(&app, &cookie, "handbook-site").await;
    generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(visit(&app, SITE_HOST, "/advanced/tuning/").await.0, StatusCode::OK);
    let (status, body) = send(&app, &cookie, "DELETE", &api("/repo/file?path=docs/handbook/advanced/tuning.md"), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(visit(&app, SITE_HOST, "/advanced/tuning/").await.0, StatusCode::NOT_FOUND);
    assert_eq!(store_object(&app, &cookie, "handbook-site/advanced/tuning/index.html").await.0, StatusCode::NOT_FOUND);

    // Edit the template, then remove another page: still pruned.
    let (_, template) = repo_file_status(&app, &cookie, site::DEFAULT_DOCS_TEMPLATE).await;
    let edited = parse(&template)["file"]["content"].as_str().expect("template content").replace("Contents", "On this site");
    put_repo_file(&app, &cookie, site::DEFAULT_DOCS_TEMPLATE, &edited).await;
    let (status, body) = send(&app, &cookie, "DELETE", &api("/repo/file?path=docs/handbook/setup/configure.md"), json!(null)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let rebuilt = generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(rebuilt["page_count"], json!(2), "{rebuilt}");
    assert_eq!(visit(&app, SITE_HOST, "/setup/configure/").await.0, StatusCode::NOT_FOUND);
    let (status, _, install) = visit(&app, SITE_HOST, "/setup/install/").await;
    assert_eq!(status, StatusCode::OK);
    assert!(install.contains("On this site"), "the edited template rebuilt the kept pages: {install}");
    let (_, manifest) = store_object(&app, &cookie, "handbook-site/.zebflow-static-site.json").await;
    let manifest = parse(&manifest);
    let pages: Vec<&str> = manifest["pages"].as_array().expect("pages").iter().filter_map(|p| p["path"].as_str()).collect();
    assert_eq!(pages, vec!["index.html", "setup/install/index.html"], "{manifest}");
    let groups: std::collections::BTreeSet<&str> =
        manifest["assets"].as_array().expect("assets").iter().filter_map(|a| a["asset_group"].as_str()).collect();
    assert_eq!(groups.len(), 1, "no asset is left under the template's earlier group: {manifest}");
}

/// A versioned docs site under a served folder: `site` is served, the docs
/// are written to `site/docs`, so every page answers under `/docs/`. Each
/// version keeps its own copy under `/docs/<version>/`, never indexed and
/// never rebuilt by a later one; the latest is written again at `/docs/`,
/// the one copy with a sitemap. Page links are written as addresses.
#[tokio::test]
async fn a_versioned_docs_site_answers_under_its_folder_and_keeps_every_version() {
    let root = temp_dir("site-generate-docs-versions");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    handbook(&app, &cookie).await;
    put_repo_file(&app, &cookie, "docs/handbook/index.md", "# Welcome\n\nStart with [installing](setup/install.md#install).\n").await;
    serve_folder(&app, &cookie, "site").await;
    publish(&app, &cookie, "docs-0-11", "| trigger.manual | web.site.generate --from handbook --folder site/docs --version 0.11 --latest").await;
    publish(&app, &cookie, "docs-0-12", "| trigger.manual | web.site.generate --from handbook --folder site/docs --version 0.12 --latest").await;

    let first = generate(&app, &cookie, "docs-0-11", json!({})).await;
    assert_eq!(first["version"], json!("0.11"), "{first}");
    assert_eq!(first["latest"], json!(true), "{first}");
    assert_eq!(first["folder"], json!("site/docs"), "the answer describes the latest copy: {first}");
    assert_eq!(first["versions_path"], json!("site/docs/versions.json"), "{first}");
    assert_eq!(first["sitemap_path"], json!("site/docs/sitemap.xml"), "{first}");
    assert_eq!(first["routes"][1], json!("/docs/setup/install/"), "{first}");

    // The latest, at the unversioned address: indexed, canonical to itself,
    // and its page link written as the address it answers at.
    let (status, _, home) = visit(&app, SITE_HOST, "/docs/").await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert!(!home.contains("RWE component error"), "{home}");
    assert!(home.contains("href=\"/docs/setup/install/#install\""), "a .md link is written as its page's address: {home}");
    assert!(!home.contains("install.md"), "{home}");
    let (status, _, latest) = visit(&app, SITE_HOST, "/docs/setup/install/").await;
    assert_eq!(status, StatusCode::OK, "{latest}");
    assert!(latest.contains(&format!("{SITE_ORIGIN}/docs/setup/install/")), "{latest}");
    assert!(!latest.contains("<meta name=\"robots\""), "the latest is indexed: {latest}");

    // The pinned copy: its own address, never indexed, canonical to the latest's.
    let (status, _, pinned) = visit(&app, SITE_HOST, "/docs/0.11/setup/install/").await;
    assert_eq!(status, StatusCode::OK, "{pinned}");
    assert!(pinned.contains("<meta name=\"robots\" content=\"noindex, nofollow\">"), "{pinned}");
    assert!(pinned.contains(&format!("rel=\"canonical\" href=\"{SITE_ORIGIN}/docs/setup/install/\"")), "{pinned}");
    assert!(pinned.contains("data-docs-version=\"0.11\""), "the version picker names this version: {pinned}");
    assert!(!pinned.contains("RWE component error"), "{pinned}");
    let (_, _, pinned_home) = visit(&app, SITE_HOST, "/docs/0.11/").await;
    assert!(pinned_home.contains("href=\"/docs/0.11/setup/install/#install\""), "a pinned page links within its version: {pinned_home}");
    let (status, _, metadata) = visit(&app, SITE_HOST, "/docs/0.11/search/m-0.json").await;
    assert_eq!(status, StatusCode::OK, "{metadata}");
    assert!(search_hrefs(&metadata).iter().all(|href| href.starts_with("/docs/0.11/")), "{metadata}");
    assert_eq!(visit(&app, SITE_HOST, "/docs/0.11/sitemap.xml").await.0, StatusCode::NOT_FOUND, "a pinned copy has no sitemap");
    let (_, _, sitemap) = visit(&app, SITE_HOST, "/docs/sitemap.xml").await;
    assert!(sitemap.contains(&format!("<loc>{SITE_ORIGIN}/docs/setup/install/</loc>")), "{sitemap}");
    assert!(!sitemap.contains("/docs/0.11/"), "{sitemap}");

    // 0.12 ships: 0.11 stays exactly as it was built, the root moves on, and
    // the list names both, the latest first.
    put_repo_file(&app, &cookie, "docs/handbook/setup/install.md", "---\ntitle: Install\norder: 1\n---\n# Install\n\nInstall the newer demo app.\n").await;
    generate(&app, &cookie, "docs-0-12", json!({})).await;
    let (_, _, kept) = visit(&app, SITE_HOST, "/docs/0.11/setup/install/").await;
    assert!(kept.contains("Install the demo app.") && !kept.contains("newer"), "0.11 is frozen: {kept}");
    let (_, _, moved) = visit(&app, SITE_HOST, "/docs/setup/install/").await;
    assert!(moved.contains("Install the newer demo app."), "{moved}");
    assert_eq!(visit(&app, SITE_HOST, "/docs/0.12/setup/install/").await.0, StatusCode::OK);
    let (status, _, versions) = visit(&app, SITE_HOST, "/docs/versions.json").await;
    assert_eq!(status, StatusCode::OK, "{versions}");
    assert_eq!(
        parse(&versions),
        json!({ "versions": [
            { "version": "0.12", "path": "/docs/0.12/", "latest": true },
            { "version": "0.11", "path": "/docs/0.11/", "latest": false },
        ] }),
        "{versions}"
    );
}

/// `--latest` needs a version, a label is one path segment, and a version may
/// not hide a page of the same name.
#[tokio::test]
async fn a_version_is_checked_before_anything_is_written() {
    let root = temp_dir("site-generate-docs-version-refused");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    handbook(&app, &cookie).await;
    for (name, flags, code) in [
        ("latest-alone", "--latest", site::CODE_VERSION),
        ("bad-label", "--version ../x", site::CODE_VERSION),
        ("hides-a-page", "--version setup", site::CODE_VERSION),
    ] {
        publish(&app, &cookie, name, &format!("| trigger.manual | web.site.generate --from handbook --folder site/docs {flags}")).await;
        let (status, body) = execute(&app, &cookie, name, json!({})).await;
        assert_ne!(status, StatusCode::OK, "{name}: {body}");
        assert!(body.to_string().contains(code), "{name}: {body}");
    }
    assert_eq!(store_object(&app, &cookie, "site/docs/versions.json").await.0, StatusCode::NOT_FOUND, "nothing was written");
}

async fn visit_as(app: &axum::Router, method: &str, host: &str, uri: &str, extra: &[(&str, &str)]) -> (StatusCode, HeaderMap, String) {
    let mut request = Request::builder().method(method).uri(uri).header(header::HOST, host);
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    text_of(app.clone().oneshot(request.body(Body::empty()).expect("request")).await.expect("response")).await
}

/// A docs folder mounted at a path (`serve: ["http://host/learn/"]`) answers
/// under that path with links, search and sitemap written for it, while the
/// host's other paths stay the project's pages. `/learn` redirects to
/// `/learn/`; a miss under the mount is a 404, never a page; only GET and
/// HEAD; an ambiguous path and a service worker are refused; a mount that
/// would hide an active webhook, or sits on a platform path, is refused.
#[tokio::test]
async fn a_docs_folder_mounted_at_a_path_keeps_the_hosts_pages() {
    let root = temp_dir("site-generate-mount");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    handbook(&app, &cookie).await;
    publish(&app, &cookie, "hello-page", r#"| trigger.webhook --route /hello --method GET | web.response.send --body hi"#).await;
    publish(&app, &cookie, "form-page", r#"| trigger.webhook --route /form --method POST | web.response.send --body posted"#).await;

    let mount = format!("{SITE_ORIGIN}/learn/");
    let (status, body) = send(
        &app,
        &cookie,
        "PUT",
        &api("/files/access"),
        json!({ "path": "handbook-site", "access": "public_execute", "scope": "prefix", "serve": [mount] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let built = generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(built["origin"], json!(SITE_ORIGIN), "the origin carries no path: {built}");

    let (status, _, home) = visit(&app, SITE_HOST, "/learn/").await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert!(home.contains("<title>Welcome | Demo Handbook</title>"), "{home}");
    let (status, _, install) = visit(&app, SITE_HOST, "/learn/setup/install/").await;
    assert_eq!(status, StatusCode::OK, "{install}");
    assert!(install.contains("http://default.superadmin.localhost/learn/setup/install/"), "canonical link under the mount: {install}");
    let (status, _, metadata) = visit(&app, SITE_HOST, "/learn/search/m-0.json").await;
    assert_eq!(status, StatusCode::OK, "{metadata}");
    assert_eq!(search_hrefs(&metadata), vec!["/learn/", "/learn/setup/install/", "/learn/setup/configure/", "/learn/advanced/tuning/"]);
    let (_, _, sitemap) = visit(&app, SITE_HOST, "/learn/sitemap.xml").await;
    assert!(sitemap.contains(&format!("<loc>{SITE_ORIGIN}/learn/setup/install/</loc>")), "{sitemap}");

    // The host's other paths are still its pages.
    let (status, _, hello) = visit(&app, SITE_HOST, "/hello").await;
    assert_eq!((status, hello.as_str()), (StatusCode::OK, "hi"));
    // A folder inside the mount asked for without its slash is sent to it:
    // its page loads ./_assets/... relative to itself.
    let (status, headers, _) = visit(&app, SITE_HOST, "/learn/setup/install").await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers.get(header::LOCATION).and_then(|v| v.to_str().ok()), Some("/learn/setup/install/"));
    let (status, headers, _) = visit(&app, SITE_HOST, "/learn?q=1").await;
    assert_eq!(status, StatusCode::PERMANENT_REDIRECT);
    assert_eq!(headers.get(header::LOCATION).and_then(|v| v.to_str().ok()), Some("/learn/?q=1"));
    let (status, _, learning) = visit(&app, SITE_HOST, "/learning").await;
    assert!(!learning.contains("Demo Handbook"), "a neighbouring path is not the mount: {status} {learning}");
    assert_eq!(visit(&app, SITE_HOST, "/learn/missing/").await.0, StatusCode::NOT_FOUND);
    assert_eq!(visit_as(&app, "POST", SITE_HOST, "/learn/", &[]).await.0, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(visit_as(&app, "POST", SITE_HOST, "/learn", &[]).await.0, StatusCode::METHOD_NOT_ALLOWED, "checked before the redirect");
    // The host's own pages keep every method outside the mount.
    let (status, _, posted) = visit_as(&app, "POST", SITE_HOST, "/form", &[]).await;
    assert_eq!((status, posted.as_str()), (StatusCode::OK, "posted"));
    assert_eq!(visit(&app, SITE_HOST, "/learn/setup/%2e%2e/setup/install/").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(visit(&app, SITE_HOST, "/learn/setup%2finstall/").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(visit(&app, SITE_HOST, "/learn%2f").await.0, StatusCode::BAD_REQUEST, "checked before the redirect");
    assert_eq!(visit(&app, SITE_HOST, "//learn/setup/install/").await.0, StatusCode::BAD_REQUEST, "a doubled slash before the mount");
    assert_eq!(visit(&app, SITE_HOST, "/./learn/").await.0, StatusCode::BAD_REQUEST);
    assert_eq!(visit_as(&app, "GET", SITE_HOST, "/learn/index.html", &[("service-worker", "script")]).await.0, StatusCode::NOT_FOUND);

    // A mount over an active webhook's path, or at a platform path, is refused.
    let (status, body) = send(
        &app,
        &cookie,
        "PUT",
        &api("/files/access"),
        json!({ "path": "other-site", "access": "public_execute", "scope": "prefix", "serve": [format!("{SITE_ORIGIN}/hello/")] }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("/hello"), "{body}");
    let (status, body) = send(
        &app,
        &cookie,
        "PUT",
        &api("/files/access"),
        json!({ "path": "other-site", "access": "public_execute", "scope": "prefix", "serve": [format!("{SITE_ORIGIN}/api/")] }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

const TRACKED_TEMPLATE: &str = r#"export const page = { head: { title: "Tracked", analytics: { content_group: "albums", level: 2 } } };

export default function Tracked(input) {
  const song = "abc";
  return (
    <main>
      <button data-track="song_play" data-track-song={song} data-track-song_id="s-1">Play</button>
      <section data-track="chapter_view" data-track-on="view" data-track-chapter="one">Chapter one</section>
    </main>
  );
}
"#;

const ANALYTICS: &str = "<script data-zf-analytics>(function(){var t=";

/// The table and parameters a page's analytics script carries, after
/// checking it is there once, right after the metas; `None` without one.
fn analytics_in(html: &str) -> Option<(String, String)> {
    if !html.contains("data-zf-analytics") {
        assert!(!html.contains("gtag"), "{html}");
        return None;
    }
    assert_eq!(html.matches(ANALYTICS).count(), 1, "{html}");
    assert!(html.contains(&format!("initial-scale=1\">{ANALYTICS}")), "right after the metas: {html}");
    assert!(!html.contains("gtag/js?id=G-"), "the browser chooses the id: {html}");
    let rest = &html[html.find(ANALYTICS).unwrap() + ANALYTICS.len()..];
    let (table, rest) = rest.split_once(",p=").expect("params");
    let (params, _) = rest.split_once(",id=").expect("chooser");
    Some((table.to_string(), params.to_string()))
}

async fn save_analytics(app: &axum::Router, cookie: &str, analytics: Value) -> (StatusCode, Value) {
    let body = json!({ "commit_message": "settings(rwe): analytics", "data": { "analytics": analytics } });
    send(app, cookie, "PUT", &api("/settings/rwe"), body).await
}

/// The project's table reaches every page it renders, the same on every
/// address (the browser chooses): a live page on any host, a `--path` page
/// and a `--from` docs site, with page parameters, a docs site's
/// `content_group` and the `data-track` attributes; never a Studio page; and
/// nothing at all once the table is emptied.
#[tokio::test]
async fn the_google_tag_reaches_every_project_page_and_no_studio_page() {
    let root = temp_dir("site-generate-analytics");
    let app = app_at(&root).await;
    let cookie = login(&app).await;
    for bad in [
        json!({ "google": "UA-12345-1" }),
        json!({ "hosts": { "lagu.example.com": "G-bad" } }),
        json!({ "hosts": { "https://lagu.example.com/": "G-TEST67890" } }),
        json!({ "hosts": { "localhost": "" } }),
    ] {
        let (status, body) = save_analytics(&app, &cookie, bad.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    let table = json!({ "google": "G-TEST12345", "hosts": { " LAGU.example.com ": "G-TEST67890", "*.example.org": "" } });
    let (status, body) = save_analytics(&app, &cookie, table).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, read) = send(&app, &cookie, "GET", &api("/settings/rwe"), json!({})).await;
    assert_eq!(read["data"]["analytics"], json!({ "google": "G-TEST12345", "hosts": { "*.example.org": "", "lagu.example.com": "G-TEST67890" } }), "{read}");
    let want = r#"{"d":"G-TEST12345","h":{"*.example.org":"","lagu.example.com":"G-TEST67890"}}"#;

    put_repo_file(&app, &cookie, "pages/tracked.tsx", TRACKED_TEMPLATE).await;
    publish(&app, &cookie, "ga-live", "| trigger.webhook --route /ga-live --method GET | web.response.send --template pages/tracked.tsx").await;
    for (host, uri) in [(SITE_HOST, "/ga-live".to_string()), ("localhost", format!("/wh/{OWNER}/{PROJECT}/ga-live"))] {
        let (status, _, live) = visit(&app, host, &uri).await;
        assert_eq!(status, StatusCode::OK, "{live}");
        let (table, params) = analytics_in(&live).expect("live page");
        assert_eq!(table, want, "{host}");
        assert_eq!(params, r#"{"content_group":"albums","level":2}"#, "{host}");
        for attr in ["data-track=\"song_play\"", "data-track-song=\"abc\"", "data-track-song_id=\"s-1\"", "data-track-on=\"view\"", "data-track-chapter=\"one\""] {
            assert!(live.contains(attr), "{attr}: {live}");
        }
    }

    // web.site.generate --path, served or not: the same table.
    publish(&app, &cookie, "ga-page", "| trigger.manual | web.site.generate --template pages/tracked.tsx --path index.html").await;
    generate(&app, &cookie, "ga-page", json!({})).await;
    let (_, html) = store_object(&app, &cookie, "site/index.html").await;
    let (table, params) = analytics_in(&html).expect("generated page");
    assert_eq!((table.as_str(), params.as_str()), (want, r#"{"content_group":"albums","level":2}"#), "{html}");
    assert!(html.contains("data-track-on=\"view\"") && html.contains("data-track-song=\"abc\""), "{html}");

    // web.site.generate --from: the same table; the book's folder is the content group.
    handbook(&app, &cookie).await;
    let docs = generate(&app, &cookie, "docs-build", json!({})).await;
    assert_eq!(docs["status"], json!("ok"), "{docs}");
    let (status, html) = store_object(&app, &cookie, "handbook-site/index.html").await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert_eq!(analytics_in(&html), Some((want.to_string(), r#"{"content_group":"handbook"}"#.to_string())), "docs page");
    // A template that sets its own content group wins.
    let (_, template) = repo_file_status(&app, &cookie, site::DEFAULT_DOCS_TEMPLATE).await;
    let template = parse(&template)["file"]["content"].as_str().expect("the template text").to_string();
    let marker = "description: page.description || \"\",";
    assert!(template.contains(marker), "the scaffold's head: {template}");
    let own = template.replacen(marker, &format!("{marker} analytics: {{ content_group: \"manual\" }},"), 1);
    put_repo_file(&app, &cookie, site::DEFAULT_DOCS_TEMPLATE, &own).await;
    generate(&app, &cookie, "docs-build", json!({})).await;
    let (_, html) = store_object(&app, &cookie, "handbook-site/setup/install/index.html").await;
    assert_eq!(analytics_in(&html).map(|(_, params)| params).as_deref(), Some(r#"{"content_group":"manual"}"#), "{html}");

    // A Studio page is Zebflow's own, never the project's.
    let request = Request::builder()
        .uri(format!("/projects/{OWNER}/{PROJECT}/settings/addressing"))
        .header(header::COOKIE, &cookie)
        .body(Body::empty())
        .expect("request");
    let (status, _, studio) = text_of(app.clone().oneshot(request).await.expect("response")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!studio.contains("data-zf-analytics") && !studio.contains("googletagmanager"), "Studio carries no analytics");

    // Only "off" entries name no tag: no script at all, live or built.
    let (status, body) = save_analytics(&app, &cookie, json!({ "google": null, "hosts": { "example.org": "" } })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, _, off) = visit(&app, SITE_HOST, "/ga-live").await;
    assert!(off.contains("data-track=\"song_play\""), "{off}");
    assert_eq!(analytics_in(&off), None);
    generate(&app, &cookie, "ga-page", json!({})).await;
    let (_, html) = store_object(&app, &cookie, "site/index.html").await;
    assert_eq!(analytics_in(&html), None, "{html}");
}
