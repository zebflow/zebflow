use super::*;
use deno_core::{FastString, JsRuntime, RuntimeOptions};

fn table(google: Option<&str>, hosts: &[(&str, &str)]) -> PageTag {
    PageTag {
        google: google.map(str::to_string),
        hosts: hosts.iter().map(|(d, id)| (d.to_string(), id.to_string())).collect(),
        defaults: Map::new(),
    }
}

/// Runs `script` in a fresh V8; an exception fails the test with its text.
fn run_js(script: String) {
    let mut js = JsRuntime::new(RuntimeOptions::default());
    if let Err(err) = js.execute_script("<analytics-test>", FastString::from(script)) {
        panic!("{err}");
    }
}

#[test]
fn only_a_measurement_id_is_a_google_tag() {
    for ok in ["G-TEST12345", "G-EXAMPLE01", "G-ABCD", "G-ABCDEFGHIJ0123456789"] {
        assert!(is_google_tag_id(ok), "{ok}");
    }
    for bad in ["", "G-", "G-ABC", "G-ABCDEFGHIJ01234567890", "g-TEST12345", "G-test12345", "UA-12345-1", "GTM-ABCD12", "G-TEST 1234", "G-TEST'1234", " G-TEST12345"] {
        assert!(!is_google_tag_id(bad), "{bad}");
    }
}

#[test]
fn domains_are_public_lower_case_names() {
    for ok in ["example.org", "lagu.example.com", "*.example.org", "a-b.example.org"] {
        assert!(is_analytics_domain(ok), "{ok}");
    }
    for bad in ["", "localhost", "Example.org", "*.org", "*example.org", "a.*.example.org", "-a.example.org", "example.org:443", "https://example.org", "203.0.113.10", "example..org", "exa mple.org"] {
        assert!(!is_analytics_domain(bad), "{bad}");
    }
    let hosts = |d: &str, id: &str| BTreeMap::from([(d.to_string(), id.to_string())]);
    assert!(check_table(Some("G-TEST12345"), &hosts("lagu.example.com", "G-TEST67890")).is_ok());
    assert!(check_table(None, &hosts("*.example.org", "")).is_ok());
    assert!(check_table(Some("UA-1"), &BTreeMap::new()).unwrap_err().contains("UA-1"));
    assert!(check_table(None, &hosts("Example.org", "G-TEST67890")).unwrap_err().contains("not a domain"));
    assert!(check_table(None, &hosts("example.org", "G-bad")).unwrap_err().contains("G-bad"));
}

/// The script carries the whole table once, escaped, with the page's
/// parameters; it holds no `gtag.js` address with an id in it, since the
/// browser picks the id. No tag anywhere, no script.
#[test]
fn the_script_embeds_the_table_once() {
    let tag = table(Some("G-TEST12345"), &[("lagu.example.com", "G-TEST67890"), ("*.example.org", ""), ("bad name", "G-TEST67890")]);
    let params = config_params(&Map::new(), Some(&json!({ "content_group": "</script>&" })));
    let head = google_tag_head(&tag, &params);
    assert!(head.starts_with("<script data-zf-analytics>(function(){var t={\"d\":\"G-TEST12345\",\"h\":{\"*.example.org\":\"\",\"lagu.example.com\":\"G-TEST67890\"}},p="), "{head}");
    assert!(head.contains("p={\"content_group\":\"\\u003c/script\\u003e\\u0026\"}"), "{head}");
    assert_eq!(head.matches("<script").count(), 1, "{head}");
    assert_eq!(head.matches("</script>").count(), 1, "{head}");
    assert!(!head.contains("gtag/js?id=G-"), "the id is chosen in the browser: {head}");
    assert!(head.contains("new IntersectionObserver(") && head.contains("document.addEventListener('click'"), "{head}");

    assert_eq!(google_tag_head(&table(None, &[]), &Map::new()), "");
    assert_eq!(google_tag_head(&table(None, &[("example.org", "")]), &Map::new()), "", "only off entries name no tag");
    assert_eq!(google_tag_head(&table(Some("UA-1"), &[]), &Map::new()), "");
    assert!(!google_tag_head(&table(None, &[("lagu.example.com", "G-TEST67890")]), &Map::new()).is_empty(), "a domain alone is enough");
}

/// The browser's choice, run in V8: the default anywhere public, a domain's
/// own tag, the nearest wildcard, `""` off, and nothing on test names.
#[test]
fn the_browser_picks_the_tag_by_hostname() {
    let t = r#"{"d":"G-TEST12345","h":{"lagu.example.com":"G-TEST67890","*.example.org":"G-EXAMPLE01","off.example.org":"","*.a.example.org":""}}"#;
    let cases = [
        ("music.example.net", "G-TEST12345"),
        ("LAGU.example.com", "G-TEST67890"),
        ("www.example.org", "G-EXAMPLE01"),
        ("deep.www.example.org", "G-EXAMPLE01"),
        ("example.org", "G-TEST12345"),
        ("off.example.org", ""),
        ("x.a.example.org", ""),
        ("localhost", ""),
        ("site-a.demo.localhost", ""),
        ("127.0.0.1", ""),
        ("[::1]", ""),
        ("site-x.example.internal", ""),
        ("", ""),
    ];
    let checks: String = cases
        .iter()
        .map(|(host, want)| format!("if(pick(t,'{host}')!=='{want}')throw new Error('{host}: '+pick(t,'{host}'));"))
        .collect();
    run_js(format!("var pick=({});var t={t};{checks}", PICK_JS.trim()));
    run_js(format!("var pick=({});if(pick({{\"h\":{{}}}},'example.org')!=='')throw new Error('no default');", PICK_JS.trim()));
}

/// The whole script in V8, with a fake page: a public host loads `gtag.js`
/// for the chosen id and configures it with the page's parameters; a test
/// host and an off domain load nothing and install no listener.
#[test]
fn the_script_loads_gtag_only_when_a_tag_is_chosen() {
    let tag = table(Some("G-TEST12345"), &[("lagu.example.com", "G-TEST67890"), ("example.org", "")]);
    let params = config_params(&Map::new(), Some(&json!({ "content_group": "albums" })));
    let inline = google_tag_head(&tag, &params);
    let body = inline.trim_start_matches("<script data-zf-analytics>").trim_end_matches("</script>");
    let page = |host: &str| {
        format!(
            "var added=[],listeners=[];globalThis.window=globalThis;globalThis.location={{hostname:'{host}'}};\
             globalThis.document={{readyState:'complete',body:null,head:{{appendChild:function(e){{added.push(e)}}}},\
             createElement:function(){{return {{}}}},addEventListener:function(n){{listeners.push(n)}},querySelectorAll:function(){{return []}}}};"
        )
    };
    run_js(format!(
        "{}{body}\
         if(added.length!==1||added[0].src!=='https://www.googletagmanager.com/gtag/js?id=G-TEST67890'||!added[0].async)throw new Error('loader: '+JSON.stringify(added));\
         var c=dataLayer[1];if(c[0]!=='config'||c[1]!=='G-TEST67890'||c[2].content_group!=='albums')throw new Error('config: '+JSON.stringify(c));\
         if(listeners.indexOf('click')<0)throw new Error('no click listener');",
        page("lagu.example.com")
    ));
    run_js(format!(
        "{}{body}if(added[0].src!=='https://www.googletagmanager.com/gtag/js?id=G-TEST12345')throw new Error('default');",
        page("music.example.net")
    ));
    for host in ["demo.site-a.localhost", "localhost", "example.org"] {
        run_js(format!(
            "{}{body}if(added.length||listeners.length||typeof window.gtag!=='undefined'||typeof window.dataLayer!=='undefined')throw new Error('{host} loaded something');",
            page(host)
        ));
    }
}

/// `head.analytics`: valid names with scalar values, strings cut to 100,
/// at most 25; the page wins over the defaults.
#[test]
fn page_parameters_are_filtered() {
    let defaults = json!({ "content_group": "handbook", "section": "docs" });
    let page = json!({
        "content_group": "guides", "level": 2, "beta": true, "Bad": "x", "1x": "y", "list": [1],
        "obj": {}, "nothing": null, "long": "a".repeat(150)
    });
    let params = config_params(defaults.as_object().unwrap(), Some(&page));
    assert_eq!(params["content_group"], "guides", "the page wins");
    assert_eq!(params["section"], "docs", "a default the page left alone");
    assert_eq!(params["level"], 2);
    assert_eq!(params["beta"], true);
    assert_eq!(params["long"].as_str().unwrap().len(), 100);
    for gone in ["Bad", "1x", "list", "obj", "nothing"] {
        assert!(!params.contains_key(gone), "{gone}");
    }
    let many: Map<_, _> = (0..40).map(|i| (format!("p{i:02}"), json!(i))).collect();
    assert_eq!(config_params(&many, None).len(), 25);
}
