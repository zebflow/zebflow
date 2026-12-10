use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use serde_json::json;
use zebflow::language::NoopLanguageEngine;
use zebflow::rwe::{
    ComponentOptions, ReactiveWebEngine, ReactiveWebOptions, RenderContext, RweReactiveWebEngine,
    TemplateOptions, TemplateSource,
};

fn render_context(route: &str) -> RenderContext {
    RenderContext {
        route: route.to_string(),
        request_id: format!("req-{}", route.trim_matches('/').replace('/', "-")),
        metadata: json!({}),
        enabled_libraries: Vec::new(),
        analytics: Default::default(),
    }
}

fn demo_component_options() -> ReactiveWebOptions {
    let mut registry = BTreeMap::new();
    registry.insert(
        "BlogHeader".to_string(),
        include_str!("../../src/rwe/demo/templates/components/blog-header.tsx").to_string(),
    );
    registry.insert(
        "BlogHero".to_string(),
        include_str!("../../src/rwe/demo/templates/components/blog-hero.tsx").to_string(),
    );
    registry.insert(
        "TreeA".to_string(),
        include_str!("../../src/rwe/demo/templates/components/tree-a.tsx").to_string(),
    );
    registry.insert(
        "TreeB".to_string(),
        include_str!("../../src/rwe/demo/templates/components/tree-b.tsx").to_string(),
    );
    registry.insert(
        "TreeC".to_string(),
        include_str!("../../src/rwe/demo/templates/components/tree-c.tsx").to_string(),
    );
    registry.insert(
        "TreeD".to_string(),
        include_str!("../../src/rwe/demo/templates/components/tree-d.tsx").to_string(),
    );
    registry.insert(
        "TreeF".to_string(),
        include_str!("../../src/rwe/demo/templates/components/tree-f.tsx").to_string(),
    );

    ReactiveWebOptions {
        components: ComponentOptions {
            registry,
            strict: true,
        },
        processors: vec!["tailwind".to_string(), "markdown".to_string()],
        ..Default::default()
    }
}

/// A fixture root whose removal is tied to the returned `TempDir`'s
/// lifetime; the caller must keep it bound (not `_`) for as long as the
/// path is used.
fn temp_fixture_root(name: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join(name);
    fs::create_dir_all(&root).expect("create temp fixture root");
    (tmp, root)
}

#[test]
fn template_compile_and_render_supports_get_page_contract() {
    let engine = RweReactiveWebEngine;
    let language = NoopLanguageEngine;
    let template = TemplateSource {
        id: "page.dynamic-head".to_string(),
        source_path: None,
        markup: r#"
export const page = {
  html: { lang: "en" },
  body: { className: "bg-black text-white" },
  navigation: "history",
};

export function getPage(input) {
  return {
    head: {
      title: `${input.artist} — ${input.song}`,
      description: `Notes for ${input.song}`,
    },
    body: { className: "bg-slate-950 text-slate-100" },
  };
}

export default function Page(input) {
  return (
    <Page>
      <main>
        <h1>{input.song}</h1>
        <p>{input.artist}</p>
      </main>
    </Page>
  );
}
"#
        .to_string(),
    };

    let compiled = engine
        .compile_template(&template, &language, &ReactiveWebOptions::default())
        .expect("compile getPage template");
    assert_eq!(compiled.engine_id, "rwe");
    assert!(compiled.engine_payload.is_some());

    let rendered = engine
        .render(
            &compiled,
            json!({ "artist": "Demo Artist", "song": "Demo Song" }),
            &language,
            &render_context("/notes/demo-song"),
        )
        .expect("render getPage template");

    assert!(rendered.html.contains("Demo Song"));
    assert!(rendered.html.contains("Demo Artist"));
}

/// `data-track` and `data-track-*` reach the server HTML as written (the
/// shell's listener reads them), with or without hydration; the GA4 tag is
/// written once when the render context carries a measurement id.
#[test]
fn data_track_attributes_survive_the_render_and_the_tag_is_written_once() {
    let engine = RweReactiveWebEngine;
    let language = NoopLanguageEngine;
    for config in ["{}", "{ hydrate: \"off\" }"] {
        let template = TemplateSource {
            id: "page.tracked".to_string(),
            source_path: None,
            markup: format!(
                "export const page = {config};\n\
                 export default function Tracked(input) {{\n\
                   return <main><button data-track=\"song_play\" data-track-song={{input.song}} data-track-song_id=\"s-1\">Play</button></main>;\n\
                 }}\n"
            ),
        };
        let compiled = engine
            .compile_template(&template, &language, &ReactiveWebOptions::default())
            .expect("compile tracked page");
        let mut ctx = render_context("/tracked");
        ctx.analytics.google = Some("G-TEST12345".to_string());
        let rendered = engine
            .render(&compiled, json!({ "song": "abc" }), &language, &ctx)
            .expect("render tracked page");
        for attr in ["data-track=\"song_play\"", "data-track-song=\"abc\"", "data-track-song_id=\"s-1\""] {
            assert!(rendered.html.contains(attr), "{config} {attr}: {}", rendered.html);
        }
        assert_eq!(rendered.html.matches(r#"<script data-zf-analytics>(function(){var t={"d":"G-TEST12345","h":{}}"#).count(), 1, "{config}");

        let plain = engine
            .render(&compiled, json!({ "song": "abc" }), &language, &render_context("/tracked"))
            .expect("render without analytics");
        assert!(!plain.html.contains("gtag") && !plain.html.contains("data-zf-analytics"), "{config}: no id, no script");
    }
}

#[test]
fn template_render_supports_blog_home_demo() {
    let engine = RweReactiveWebEngine;
    let language = NoopLanguageEngine;
    let template = TemplateSource {
        id: "demo.blog-home".to_string(),
        source_path: None,
        markup: include_str!("../../src/rwe/demo/templates/pages/blog-home.tsx").to_string(),
    };

    let compiled = engine
        .compile_template(&template, &language, &ReactiveWebOptions::default())
        .expect("compile blog home");

    let rendered = engine
        .render(
            &compiled,
            json!({
                "seo": {
                    "title": "Zebflow Blog",
                    "description": "Automation engineering posts",
                    "canonical": "https://example.com/blog"
                },
                "blog": {
                    "title": "Zebflow Engineering",
                    "tagline": "Build observable systems fast"
                },
                "posts": [
                    { "id": 1, "title": "Post A", "excerpt": "A excerpt", "url": "/blog/post-a" },
                    { "id": 2, "title": "Post B", "excerpt": "B excerpt", "url": "/blog/post-b" },
                    { "id": 3, "title": "Post C", "excerpt": "C excerpt", "url": "/blog/post-c" }
                ]
            }),
            &language,
            &render_context("/blog"),
        )
        .expect("render blog home");

    assert!(rendered.html.contains("Zebflow Engineering"));
    assert!(rendered.html.contains("Build observable systems fast"));
    assert!(rendered.html.contains("/blog/post-a"));
}

#[test]
fn template_render_supports_component_registry_composed_blog() {
    let engine = RweReactiveWebEngine;
    let language = NoopLanguageEngine;
    let template = TemplateSource {
        id: "demo.blog-home-composed".to_string(),
        source_path: None,
        markup: include_str!("../../src/rwe/demo/templates/pages/blog-home-composed.tsx")
            .to_string(),
    };

    let compiled = engine
        .compile_template(&template, &language, &demo_component_options())
        .expect("compile composed blog");

    let rendered = engine
        .render(
            &compiled,
            json!({
                "seo": { "title": "Composed Blog" },
                "blog": { "title": "Zebflow", "tagline": "Composable web" },
                "hero": { "title": "Hero", "subtitle": "Sub" },
                "posts": [{ "title": "A" }]
            }),
            &language,
            &render_context("/blog/composed"),
        )
        .expect("render composed blog");

    assert!(rendered.html.contains("Zebflow"));
    assert!(rendered.html.contains("Composable web"));
    assert!(rendered.html.contains("Hero"));
}

#[test]
fn template_render_supports_state_sharing_demo() {
    let engine = RweReactiveWebEngine;
    let language = NoopLanguageEngine;
    let template = TemplateSource {
        id: "demo.state-sharing".to_string(),
        source_path: None,
        markup: include_str!("../../src/rwe/demo/templates/pages/state-sharing-composed.tsx")
            .to_string(),
    };

    let compiled = engine
        .compile_template(&template, &language, &demo_component_options())
        .expect("compile state-sharing demo");

    let rendered = engine
        .render(
            &compiled,
            json!({ "shared": { "seed": 33 } }),
            &language,
            &render_context("/state-sharing"),
        )
        .expect("render state-sharing demo");

    assert!(!rendered.html.trim().is_empty());
    assert!(!rendered.compiled_scripts.is_empty());
}

#[test]
fn template_render_supports_list_hydration_demo() {
    let engine = RweReactiveWebEngine;
    let language = NoopLanguageEngine;
    let template = TemplateSource {
        id: "demo.list-hydration".to_string(),
        source_path: None,
        markup: include_str!("../../src/rwe/demo/templates/pages/list-hydration.tsx").to_string(),
    };

    let compiled = engine
        .compile_template(&template, &language, &ReactiveWebOptions::default())
        .expect("compile list hydration demo");

    let rendered = engine
        .render(
            &compiled,
            json!({
                "items": [
                    { "id": 11, "title": "Alpha" },
                    { "id": 12, "title": "Beta" }
                ]
            }),
            &language,
            &render_context("/list-hydration"),
        )
        .expect("render list hydration demo");

    assert!(rendered.html.contains("Keyed List + Hydration Islands"));
    assert!(rendered.html.contains("Alpha (#11)"));
    assert!(rendered.html.contains("Beta (#12)"));
}

#[test]
fn template_compile_resolves_imports_from_template_root() {
    let engine = RweReactiveWebEngine;
    let language = NoopLanguageEngine;
    let (_tmp, root) = temp_fixture_root("rwe-import-root");
    let shared_dir = root.join("shared/ui");
    let pages_dir = root.join("pages");
    fs::create_dir_all(&shared_dir).expect("create shared dir");
    fs::create_dir_all(&pages_dir).expect("create pages dir");

    let component_path = shared_dir.join("button.tsx");
    fs::write(
        &component_path,
        r#"
export default function Button(props) {
  return <button className="rounded bg-zinc-900 text-white px-3 py-2">{props.label}</button>;
}
"#,
    )
    .expect("write button component");

    let page_path = pages_dir.join("example.tsx");
    let markup = r#"
import Button from "@/shared/ui/button";

export const page = {
  head: { title: "Import Works" },
  html: { lang: "en" },
  navigation: "history",
};

export default function Page(input) {
  return (
    <Page>
      <main>
        <h1>Imported Button</h1>
        <Button label={input.label} />
      </main>
    </Page>
  );
}
"#;
    fs::write(&page_path, markup).expect("write page");

    let compiled = engine
        .compile_template(
            &TemplateSource {
                id: "import.root.example".to_string(),
                source_path: Some(page_path.clone()),
                markup: markup.to_string(),
            },
            &language,
            &ReactiveWebOptions {
                templates: TemplateOptions {
                                runtime_libraries: Default::default(), browser_modules: Vec::new(),
            library_roots: Default::default(),
                    template_root: Some(root),
                    style_entries: Vec::new(),
                },
                processors: vec!["tailwind".to_string()],
                ..Default::default()
            },
        )
        .expect("compile import-root example");

    let rendered = engine
        .render(
            &compiled,
            json!({ "label": "Import Works" }),
            &language,
            &render_context("/imports"),
        )
        .expect("render import-root example");

    assert!(rendered.html.contains("Imported Button"));
    assert!(rendered.html.contains("Import Works"));
}
