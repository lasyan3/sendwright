//! Real requests to a small local server that sends back what it receives.
use sendwright::{
    http::Client,
    model::{Collection, Kind},
    pipeline::{self, Options, Outcome},
    prefs::{Preferences, ResponseLayout, TabLayout},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    time::{Duration, Instant},
};

/// `/echo` returns method, URL, headers and body; `/status/N` returns N; `/redirect` redirects to `/echo`.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut first = line.split_whitespace().map(str::to_owned);
                let (method, url) = (first.next().unwrap(), first.next().unwrap());
                let mut headers = serde_json::Map::new();
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let Some((k, v)) = line.trim_end().split_once(':') else { break };
                    headers.insert(k.to_lowercase(), json!(v.trim()));
                }
                let length = headers.get("content-length").and_then(|l| l.as_str()?.parse().ok()).unwrap_or(0);
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let (status, extra) = match url.as_str() {
                    "/redirect" => (302, "Location: /echo\r\n"),
                    u if u.starts_with("/status/") => (u[8..].parse().unwrap(), ""),
                    _ => (200, "Set-Cookie: session=abc; Path=/\r\n"),
                };
                let out = json!({ "method": method, "url": url, "headers": headers, "body": String::from_utf8_lossy(&body) }).to_string();
                write!(stream, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nConnection: close\r\n{extra}Content-Length: {}\r\n\r\n{out}", out.len()).unwrap();
            });
        }
    });
    address
}

fn find(c: &Collection, name: &str) -> usize {
    c.nodes.iter().position(|n| n.name == name && matches!(n.kind, Kind::Request(_))).unwrap_or_else(|| panic!("{name}"))
}

fn echo(o: &Outcome) -> Value {
    assert_eq!(o.error, None);
    serde_json::from_slice(&o.response.as_ref().unwrap().body).unwrap()
}

fn collection(yaml: &str) -> Collection {
    let head = "type: collection.insomnia.rest/5.0\nname: T\n";
    Collection::parse(&format!("{head}{}", yaml.replace("HOST", &server()))).unwrap()
}

fn fixture(name: &str) -> Collection {
    let path = format!("{}/tests/fixtures/{name}.yaml", env!("CARGO_MANIFEST_DIR"));
    Collection::parse(&std::fs::read_to_string(path).unwrap().replace("http://127.0.0.1:4010", &server())).unwrap()
}

/// Single request with a pre-request script and an after-response script.
fn scripted(pre: &str, after: &str) -> (Collection, Outcome) {
    let doc = json!({ "type": "collection.insomnia.rest/5.0", "name": "T",
        "environments": { "name": "Base", "data": { "host": server(), "a": 1 } },
        "collection": [{ "name": "r", "method": "POST", "url": "{{ _.host }}/echo", "meta": { "id": "req_1" },
            "body": { "mimeType": "application/json", "text": "{\"v\":\"{{ _.v }}\"}" },
            "scripts": { "preRequest": pre, "afterResponse": after } }] });
    let mut c = Collection::parse(&doc.to_string()).unwrap();
    let before = c.clone();
    let mut o = pipeline::run(&c, 0, 0, &Client::default());
    o.apply(&mut c, &before);
    (c, o)
}

#[test]
fn every_script_of_a_collection_is_listed() {
    let c = collection(
        "scripts: { preRequest: c() }
collection:
  - name: A
    meta: { id: fld_1 }
    scripts: { afterResponse: a() }
    children:
      - { name: r, method: GET, url: x, scripts: { preRequest: r1(), afterResponse: r2() } }
  - { name: blank, method: GET, url: x, scripts: { preRequest: '  ' } }
  - { name: socket, url: x, scripts: { preRequest: never() } }
",
    );
    let listed: Vec<_> = c.all_scripts().into_iter().map(|s| (s.place, s.after, s.source)).collect();
    let expected = [
        ("Collection", false, "c()"),
        ("Folder A", true, "a()"),
        ("Request A / r", false, "r1()"),
        ("Request A / r", true, "r2()"),
    ];
    assert_eq!(listed, expected.map(|(place, after, source)| (place.to_owned(), after, source)));
    assert!(collection("collection: []").all_scripts().is_empty());
}

#[test]
fn environment_cascade_matches_insomnia() {
    let c = fixture("environment-cascade-collection");
    let send = |name, env| {
        let e = echo(&pipeline::run(&c, find(&c, name), env, &Client::default()));
        serde_json::from_str::<Value>(e["body"].as_str().unwrap()).unwrap()
    };
    assert_eq!(send("cascade request no folder", 0)["cascadeVar"], "fromBase");
    assert_eq!(send("cascade request no folder", 1)["cascadeVar"], "fromSubA");
    assert_eq!(send("cascade request", 1), json!({ "cascadeVar": "fromFolder", "subOnlyVar": "subOnly_A" }));
    assert_eq!(send("inner request", 1), json!({ "cascadeVar": "fromFolder", "folderOverride": "fromInnerFolder" }));
}

#[test]
fn folder_scripts_run_from_root_to_request() {
    let c = fixture("pre-request-collection");
    let o = pipeline::run(&c, find(&c, "manipulate folder envs"), 0, &Client::default());
    let body: Value = serde_json::from_str(echo(&o)["body"].as_str().unwrap()).unwrap();
    for key in ["folder1ValByReq", "folder1ValByFolder1", "folder1ValByFolder2ByName"] {
        assert_eq!(body[key], 1, "{key}");
    }
    for key in ["folder2ValByReq", "valFound", "valFoundByFolder1", "valFoundByFolder2"] {
        assert_eq!(body[key], 2, "{key}");
    }
}

#[test]
fn request_parts_are_sent() {
    let c = collection(
        r#"
headers: [{ name: X-Level, value: collection }, { name: X-Root, value: "1" }]
environments: { name: Base, data: { id: "a b", token: t0k, nested: { list: [x, y] } } }
collection:
  - name: get
    method: GET
    url: "HOST/users/:id?z=1"
    pathParameters: [{ name: id, value: "{{ _.id }}" }]
    parameters: [{ name: q, value: "é&{{ _.nested.list[1] }}" }, { name: off, value: "1", disabled: true }]
    headers: [{ name: x-level, value: request }]
    authentication: { type: bearer, token: "{{ token }}" }
  - name: form
    method: PUT
    url: HOST/echo
    body: { mimeType: application/x-www-form-urlencoded, params: [{ name: a, value: "1 2" }] }
    authentication: { type: basic, username: u, password: p }
  - name: multipart
    method: POST
    url: HOST/echo
    body: { mimeType: multipart/form-data, params: [{ name: f, value: v }] }
  - name: getbody
    method: GET
    url: HOST/echo
    body: { mimeType: text/plain, text: hi }
  - name: redirect
    method: GET
    url: HOST/redirect
  - name: noredirect
    method: GET
    url: HOST/redirect
    settings: { followRedirects: "off" }
  - name: missing
    method: GET
    url: "HOST/{{ _.absent }}"
  - name: digest
    method: GET
    url: HOST/echo
    authentication: { type: digest }
"#,
    );
    let send = |name| pipeline::run(&c, find(&c, name), 0, &Client::default());
    let get = echo(&send("get"));
    assert_eq!(get["url"], "/users/a%20b?z=1&q=%C3%A9%26y");
    assert_eq!(get["headers"]["x-level"], "request");
    assert_eq!(get["headers"]["x-root"], "1");
    assert_eq!(get["headers"]["authorization"], "Bearer t0k");
    let form = echo(&send("form"));
    assert_eq!((&form["method"], &form["body"]), (&json!("PUT"), &json!("a=1%202")));
    assert_eq!(form["headers"]["content-type"], "application/x-www-form-urlencoded");
    assert_eq!(form["headers"]["authorization"], "Basic dTpw");
    let multipart = echo(&send("multipart"));
    assert!(multipart["body"].as_str().unwrap().contains("name=\"f\"\r\n\r\nv\r\n"));
    assert_eq!(echo(&send("getbody"))["body"], "hi");
    assert_eq!(echo(&send("redirect"))["url"], "/echo");
    assert_eq!(send("noredirect").response.unwrap().status, 302);
    assert!(send("missing").error.unwrap().contains("variable not found"));
    assert!(send("digest").error.unwrap().contains("digest"));
}

#[test]
fn scripts_change_the_request_and_persist_variables() {
    let (c, o) = scripted(
        r#"
        pm.environment.set('v', 'from script');
        pm.variables.set('local', 1);
        pm.request.headers.upsert({ key: 'X-Sig', value: require('crypto-js').MD5('a').toString() });
        pm.request.url.addQueryParams('k=v');
        await new Promise(r => setTimeout(r, 20));
        console.log('a =', pm.environment.get('a'), { b: 2 }, pm.environment.replaceIn('{{ a }}!'));
        "#,
        r#"
        const body = pm.response.json();
        pm.test('ok', () => { pm.response.to.have.status(200); pm.expect(body.url).to.equal('/echo?k=v'); });
        pm.test('fails', () => pm.expect(1).to.equal(2));
        pm.test('async', async () => { const r = await pm.sendRequest(pm.environment.get('host') + '/status/404'); pm.expect(r.code).to.eql(404); });
        pm.sendRequest({ url: pm.environment.get('host') + '/echo', method: 'POST', body: 'x' }, (err, r) => pm.environment.set('cb', r.json().body));
        pm.expect(pm.variables.get('local')).to.equal(1);
        pm.expect(require('lodash').VERSION).to.equal(_.VERSION);
        pm.expect(_.chunk([1, 2, 3], 2).length).to.equal(2);
        pm.expect(pm.cookies.get('session')).to.equal('abc');
        pm.environment.set('id', require('uuid').v4().length + require('moment')('2020-01-02').format('YYYY'));
        "#,
    );
    let e = echo(&o);
    assert_eq!(e["body"], "{\"v\":\"from script\"}");
    assert_eq!(e["headers"]["x-sig"], "0cc175b9c0f1b6a831c399e269772661");
    assert_eq!(o.logs[0].text, "a = 1 {\"b\":2} 1!");
    let tests: Vec<_> = o.tests.iter().map(|t| (t.name.as_str(), t.status.as_str())).collect();
    assert_eq!(tests, [("ok", "passed"), ("fails", "failed"), ("async", "passed")]);
    assert_eq!(c.envs[0].data["cb"], "x");
    assert_eq!(c.envs[0].data["id"], "362020");
    assert!(!c.envs[0].data.contains_key("local"));
}

#[test]
fn simultaneous_runs_keep_each_other_variables() {
    let mut c = collection("environments: { data: { kept: 1, edited: 1, gone: 1 } }");
    let before = c.clone();
    let run = |vars: Value| Outcome { envs: vec![(0, vars.as_object().unwrap().clone())], ..Default::default() };
    let mut first = run(json!({ "kept": 1, "edited": 1, "token": "a" }));
    let mut second = run(json!({ "kept": 1, "edited": 2, "gone": 1, "other": "b" }));
    let mut idle = run(json!({ "kept": 1, "edited": 1, "gone": 1 }));
    // User input while requests are being sent.
    c.envs[0].data["edited"] = json!(3);
    assert!(first.apply(&mut c, &before));
    assert!(second.apply(&mut c, &before));
    assert!(!idle.apply(&mut c, &before));
    assert_eq!(Value::from(c.envs[0].data.clone()), json!({ "kept": 1, "edited": 3, "token": "a", "other": "b" }));
}

#[test]
fn script_failures_are_reported() {
    let (_, o) = scripted("throw new Error('boom')", "");
    assert!(o.response.is_none() && o.error.unwrap().contains("boom"));
    let (_, o) = scripted("syntax error here", "");
    assert!(o.response.is_none() && o.error.is_some());
    let (_, o) = scripted("pm.environment.set('v', 1); await new Promise(() => {})", "");
    assert!(o.error.unwrap().contains("promise"));
    let (_, o) = scripted("pm.environment.set('v', 1)", "null.x");
    assert!(o.response.is_some() && o.error.unwrap().contains("after-response"));
    let (_, o) = scripted("pm.execution.skipRequest()", "");
    assert!(o.response.is_none() && o.error.unwrap().contains("skipRequest"));
    let (_, o) = scripted("const f = () => f() + 1; f()", "");
    assert!(o.error.unwrap().contains("call stack"));
    let (_, o) = scripted("require('fs')", "");
    assert!(o.error.unwrap().contains("not available"));
}

/// Needs Internet access: `cargo test -- --ignored`.
#[test]
#[ignore]
fn https_uses_the_system_certificates() {
    let send = |url: &str| {
        let doc = json!({ "type": "collection.insomnia.rest/5.0", "collection": [{ "name": "r", "method": "GET", "url": url }] });
        pipeline::run(&Collection::parse(&doc.to_string()).unwrap(), 0, 0, &Client::default())
    };
    assert_eq!(send("https://example.com").response.unwrap().status, 200);
    assert!(send("https://expired.badssl.com").error.unwrap().contains("sending failed"));
}

#[test]
fn saving_keeps_everything_that_was_not_edited() {
    use sendwright::{model::{Body, Pair}, save::{Document, updated}};
    let read = |s: &str| serde_yaml_ng::from_str::<Value>(s).unwrap();
    for name in ["environment-cascade-collection", "pre-request-collection", "after-response-collection"] {
        let source = std::fs::read_to_string(format!("{}/tests/fixtures/{name}.yaml", env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert_eq!(read(&updated(&source, &Collection::parse(&source).unwrap()).unwrap()), read(&source), "{name}");
    }

    // The file order differs from the display order (sortKey).
    let source = "type: collection.insomnia.rest/5.0
unknown: { keep: true }
collection:
  - { name: second, method: GET, url: a, meta: { id: req_2, sortKey: 2, modified: 1 } }
  - name: folder
    meta: { id: fld_1, sortKey: 1 }
    environment: { v: 1 }
    children:
      - { name: y, method: GET, url: y, meta: { id: req_y, sortKey: 9 } }
      - name: x
        method: POST
        url: x
        custom: 7
        meta: { id: req_x, sortKey: 3 }
        headers: [{ name: A, value: '1', description: note }, { name: B, value: '2' }]
        body: { mimeType: text/plain, text: old }
";
    let path = std::env::temp_dir().join(format!("sendwright-{}.yaml", std::process::id()));
    std::fs::write(&path, source).unwrap();
    let (mut document, mut c) = Document::open(&path).unwrap();
    let x = find(&c, "x");
    c.nodes[x].headers = vec![Pair { name: "A".into(), value: "yes".into(), disabled: true }];
    c.nodes[x].scripts.pre = "a\n\n  b: '#'\n".into();
    let Kind::Request(r) = &mut c.nodes[x].kind else { panic!() };
    r.body = Body::Text("line\r\n\ttab é \u{1F600}".into());
    c.envs[0].data.insert("token".into(), json!("012"));
    document.save(&mut c).unwrap();
    assert!(!document.changed_on_disk());

    let saved = read(&std::fs::read_to_string(&path).unwrap());
    let item = &saved["collection"][1]["children"][1];
    assert_eq!(item["headers"], json!([{ "name": "A", "value": "yes", "description": "note", "disabled": true }]));
    assert_eq!((&item["custom"], &saved["unknown"]["keep"]), (&json!(7), &json!(true)));
    assert_eq!(saved["collection"][0], read(source)["collection"][0]);
    let (_, again) = Document::open(&path).unwrap();
    assert_eq!(again.nodes[x].scripts, c.nodes[x].scripts);
    assert_eq!(again.nodes[x].kind, c.nodes[x].kind);
    assert_eq!(again.envs[0].data, c.envs[0].data);

    std::fs::write(&path, "autre").unwrap();
    assert!(document.changed_on_disk());
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn variables_show_their_value_and_origin() {
    use sendwright::vars::{Scope, tags};
    let text = "{{ _.a }}/é{x}{{b}}{% now %}{{ open\n}}";
    let found: Vec<_> = tags(text).into_iter().map(|r| &text[r]).collect();
    assert_eq!(found, ["{{ _.a }}", "{{b}}", "{% now %}"]);

    let c = collection("environments:
  name: Base
  data: { host: HOST, who: base, url: '{{ _.host }}/x', list: { a: 1 } }
  subEnvironments: [{ name: Dev, data: { who: dev } }]
collection:
  - name: Folder
    meta: { id: fld_1 }
    environment: { who: folder }
    children: [{ name: r, method: GET, url: a, meta: { id: req_1 } }]
");
    let show = |node, env, live, tag| {
        let v = Scope::new(&c, node, env, live).resolve(tag);
        (v.label, v.value, v.origin)
    };
    let who = |node, env| show(node, env, None, "{{ _.who }}");
    let ok = |value: &str, origin: &str| ("_.who".to_owned(), Ok(value.to_owned()), Some(origin.to_owned()));
    assert_eq!(who(None, 0), ok("base", "base environment"));
    assert_eq!(who(None, 1), ok("dev", "environment “Dev”"));
    assert_eq!(who(Some(find(&c, "r")), 1), ok("folder", "folder “Folder”"));
    // The current input replaces the shown environment.
    let live = json!({ "who": "typed" }).as_object().cloned();
    assert_eq!(show(None, 1, live.map(|vars| (1, vars)), "{{ _.who }}"), ok("typed", "environment “Dev”"));
    assert!(show(None, 0, None, "{{ _.url }}").1.unwrap().ends_with("/x"));
    assert_eq!(show(None, 0, None, "{{ _['list'].a }}").2.unwrap(), "base environment");
    let missing = show(None, 0, None, "{{ _.nope }}");
    assert!(missing.1.unwrap_err().contains("not found") && missing.2.is_none());
}

#[test]
fn data_of_the_former_name_is_still_used() {
    use sendwright::prefs::folder_in;
    let base = std::env::temp_dir().join(format!("sendwright-folder-{}", std::process::id()));
    assert_eq!(folder_in(&base), base.join("sendwright"));
    std::fs::create_dir_all(base.join("insomnia-lite")).unwrap();
    assert_eq!(folder_in(&base), base.join("insomnia-lite"));
    std::fs::create_dir_all(base.join("sendwright")).unwrap();
    assert_eq!(folder_in(&base), base.join("sendwright"));
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn preferences_survive_a_restart() {
    let folder = std::env::temp_dir().join(format!("sendwright-prefs-{}", std::process::id()));
    let path = folder.join("preferences.json");
    let mut prefs = Preferences::load(&path).unwrap();
    assert_eq!((prefs.tabs, prefs.response), (TabLayout::Vertical, ResponseLayout::Below));

    prefs.tabs = TabLayout::Horizontal;
    prefs.response = ResponseLayout::Beside;
    prefs.save(&path).unwrap();
    let saved = Preferences::load(&path).unwrap();
    assert_eq!((saved.tabs, saved.response), (TabLayout::Horizontal, ResponseLayout::Beside));

    // A field from another version is kept.
    std::fs::write(&path, r#"{ "futur": 1, "tabs": "horizontal" }"#).unwrap();
    let mut prefs = Preferences::load(&path).unwrap();
    prefs.tabs = TabLayout::Vertical;
    prefs.save(&path).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let expected = json!({ "futur": 1, "tabs": "vertical", "response": "below", "environment": "json",
        "history": true, "historyRuns": 20, "historyDays": 0, "masked": [], "scripts": true });
    assert_eq!(saved, expected);

    std::fs::write(&path, "{ invalid").unwrap();
    assert!(Preferences::load(&path).is_err());
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn opened_requests_survive_a_restart() {
    use sendwright::prefs::OpenedRequest;
    let path = std::env::temp_dir().join(format!("sendwright-opened-{}.json", std::process::id()));
    let opened = |request: &str, shown| OpenedRequest { collection: "a".into(), request: request.into(), shown };
    let all = [opened("req_2", false), opened("req_1", true)];
    let mut prefs = Preferences::default();
    assert!(prefs.opened().is_empty());
    prefs.set_opened(&all);
    prefs.save(&path).unwrap();
    assert_eq!(Preferences::load(&path).unwrap().opened(), all);

    // An unusable entry does not prevent reading the others.
    std::fs::write(&path, r#"{ "opened": [1, { "collection": "a" }, { "collection": "a", "request": "req_2" }] }"#).unwrap();
    assert_eq!(Preferences::load(&path).unwrap().opened(), all[..1]);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn url_query_is_imported_as_parameters() {
    use sendwright::{edit::split_query, vars::Scope};
    let split = |url: &str, decode| {
        split_query(url, decode).map(|(url, p)| (url, p.into_iter().map(|p| (p.name, p.value)).collect::<Vec<_>>()))
    };
    let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    assert_eq!(split("http://h/a", true), None);
    assert_eq!(
        split("{{ _.a ? 'x&y' }}/p?q=a%20b+c&&flag&t={{ _.x + '%20=' }}&bad=%FF#frag", true),
        Some(("{{ _.a ? 'x&y' }}/p#frag".into(), vec![pair("q", "a b c"), pair("flag", ""), pair("t", "{{ _.x + '%20=' }}"), pair("bad", "%FF")]))
    );
    assert_eq!(split("h?q=a%20b", false), Some(("h".into(), vec![pair("q", "a%20b")])));

    let c = collection("environments: { name: B, data: { h: example.com } }
collection:
  - { name: r, method: GET, url: '{{ _.h }}/a b/:id#f', pathParameters: [{ name: id, value: 1/2 }], parameters: [{ name: q, value: é }] }
  - { name: bad, method: GET, url: '{{ _.nope }}' }
");
    let preview = |i: usize| match &c.nodes[i].kind {
        Kind::Request(r) => Scope::new(&c, Some(i), 0, None).url(r),
        _ => panic!(),
    };
    assert_eq!(preview(0).unwrap(), "http://example.com/a%20b/1%2F2?q=%C3%A9");
    assert!(preview(1).unwrap_err().contains("not found"));
}

#[test]
fn body_type_changes_are_sent_and_saved() {
    use sendwright::{edit::{BodyType, body_type_erases, graphql_body, graphql_parts, set_body_type}, model::{Body, FormPart, Request}, save::updated};
    let source = "type: collection.insomnia.rest/5.0
collection:
  - name: r
    method: POST
    url: HOST/echo
    headers: [{ name: content-type, value: application/json }]
    body: { mimeType: application/json, text: '{}' }
  - name: f
    method: POST
    url: HOST/echo
    body: { mimeType: application/x-www-form-urlencoded, params: [{ name: a, value: '1', description: note }] }
".replace("HOST", &server());
    let mut c = Collection::parse(&source).unwrap();
    fn request(c: &mut Collection, i: usize) -> &mut Request {
        match &mut c.nodes[i].kind { Kind::Request(r) => r, _ => panic!() }
    }
    let saved = |c: &Collection| {
        let text = updated(&source, c).unwrap();
        assert_eq!(Collection::parse(&text).unwrap().nodes, c.nodes);
        serde_yaml_ng::from_str::<Value>(&text).unwrap()["collection"].clone()
    };
    let send = |c: &Collection, i| echo(&pipeline::run(c, i, 0, &Client::default()));
    assert_eq!(BodyType::of(request(&mut c, 0)), BodyType::Json);

    // From one text type to another the content is kept and the header follows.
    assert!(!body_type_erases(request(&mut c, 0), BodyType::Xml) && body_type_erases(request(&mut c, 0), BodyType::Form));
    set_body_type(&mut c.nodes[0], BodyType::Xml);
    let e = send(&c, 0);
    assert_eq!((&e["body"], &e["headers"]["content-type"]), (&json!("{}"), &json!("application/xml")));
    assert_eq!(saved(&c)[0]["body"], json!({ "mimeType": "application/xml", "text": "{}" }));

    set_body_type(&mut c.nodes[0], BodyType::GraphQl);
    let body = graphql_body(r#"{"query":"","operationName":"x"}"#, "{ me }", r#"{"n":1}"#).unwrap();
    assert_eq!(graphql_parts(&body).unwrap(), ("{ me }".into(), "{\n  \"n\": 1\n}".into()));
    assert!(graphql_body(&body, "", "[").is_err());
    request(&mut c, 0).body = Body::Text(body);
    let e = send(&c, 0);
    assert_eq!(e["headers"]["content-type"], "application/json");
    assert_eq!(e["body"], r#"{"query":"{ me }","operationName":"x","variables":{"n":1}}"#);

    set_body_type(&mut c.nodes[0], BodyType::File);
    assert_eq!(saved(&c)[0]["body"], json!({ "mimeType": "application/octet-stream", "fileName": "" }));
    assert!(pipeline::run(&c, 0, 0, &Client::default()).error.unwrap().contains("no file"));

    set_body_type(&mut c.nodes[0], BodyType::None);
    assert!(c.nodes[0].headers.is_empty() && saved(&c)[0].get("body").is_none());

    // A form keeps its fields, including those unknown to the application.
    set_body_type(&mut c.nodes[1], BodyType::Multipart);
    let path = std::env::temp_dir().join(format!("sendwright-part-{}.txt", std::process::id()));
    std::fs::write(&path, "content").unwrap();
    let Body::Multipart(parts) = &mut request(&mut c, 1).body else { panic!() };
    parts.push(FormPart { name: "doc".into(), file: Some(path.display().to_string()), ..Default::default() });
    let e = echo(&pipeline::prepare(c.clone(), 1, 0, Client::default(), Default::default()).send().0);
    assert!(e["body"].as_str().unwrap().contains("content"));
    assert!(e["headers"]["content-type"].as_str().unwrap().starts_with("multipart/form-data; boundary="));
    let params = &saved(&c)[1]["body"]["params"];
    assert_eq!((&params[0]["description"], &params[1]["type"]), (&json!("note"), &json!("file")));
    assert!(body_type_erases(request(&mut c, 1), BodyType::Form));
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn authentication_changes_are_sent_and_saved() {
    use sendwright::{edit::{inherited_auth, new_auth}, save::updated};
    let source = "type: collection.insomnia.rest/5.0
name: C
collection:
  - name: F
    meta: { id: fld_1 }
    authentication: { type: bearer, token: parent }
    children: [{ name: r, method: GET, url: HOST/echo, authentication: { type: basic, username: u, custom: 1 } }]
".replace("HOST", &server());
    let mut c = Collection::parse(&source).unwrap();
    let r = find(&c, "r");
    let send = |c: &Collection| echo(&pipeline::run(c, r, 0, &Client::default()))["headers"].clone();
    let saved = |c: &Collection| {
        let doc: Value = serde_yaml_ng::from_str(&updated(&source, c).unwrap()).unwrap();
        doc["collection"][0]["children"][0].clone()
    };
    c.nodes[r].auth["password"] = json!("p");
    assert_eq!(saved(&c)["authentication"], json!({ "type": "basic", "username": "u", "custom": 1, "password": "p" }));
    assert_eq!(send(&c)["authorization"], "Basic dTpw");

    c.nodes[r].auth = new_auth("");
    assert_eq!(inherited_auth(&c, r), Some(("F", "bearer")));
    assert_eq!(send(&c)["authorization"], "Bearer parent");
    assert!(saved(&c).get("authentication").is_none());

    c.nodes[r].auth = new_auth("none");
    assert!(send(&c).get("authorization").is_none());

    c.nodes[r].auth = new_auth("apikey");
    for (key, value) in [("key", "k"), ("value", "v"), ("addTo", "cookie")] {
        c.nodes[r].auth[key] = json!(value);
    }
    assert_eq!(send(&c)["cookie"], "k=v");
}

#[test]
fn tree_changes_are_saved() {
    use sendwright::{edit::new_auth, model::Node, save::Document};
    let source = "type: collection.insomnia.rest/5.0
name: C
collection:
  - { name: b, method: GET, url: b, custom: 7, settings: { encodeUrl: false }, meta: { id: req_b, sortKey: 2, modified: 1 } }
  - name: folder
    meta: { id: fld_1, sortKey: 1 }
    children:
      - { name: y, method: GET, url: y }
      - { name: x, method: POST, url: x }
  - { name: ws, url: 'ws://h', meta: { id: ws-req_1, sortKey: 3 } }
";
    let path = std::env::temp_dir().join(format!("sendwright-tree-{}.yaml", std::process::id()));
    std::fs::write(&path, source).unwrap();
    let (mut document, mut c) = Document::open(&path).unwrap();
    let names = |c: &Collection| {
        let mut out = vec![];
        let mut stack: Vec<_> = c.roots.iter().rev().map(|i| (*i, 0)).collect();
        while let Some((i, depth)) = stack.pop() {
            out.push(format!("{}{}", "-".repeat(depth), c.nodes[i].name));
            stack.extend(c.nodes[i].children.iter().rev().map(|i| (*i, depth + 1)));
        }
        out
    };
    let read = || serde_yaml_ng::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();

    let (b, folder, y) = (find(&c, "b"), 0, find(&c, "y"));
    assert_eq!(c.nodes[folder].name, "folder");
    let copy = c.duplicate(b);
    let copied_y = c.duplicate(y);
    c.nodes[copied_y].name = "y2".into();
    let inner = c.append(Node::new_folder("inner"), Some(folder));
    let new = c.append(Node::new_request("new"), Some(inner));
    c.nodes[folder].auth = new_auth("bearer");
    c.auth = new_auth("basic");
    let expected = ["folder", "-y", "-y2", "-x", "-inner", "--new", "b", "b (copy)", "ws"];
    assert_eq!(names(&c), expected);
    document.save(&mut c).unwrap();
    assert_eq!(names(&Document::open(&path).unwrap().1), expected);
    let saved = read();
    let original: Value = serde_yaml_ng::from_str(source).unwrap();
    assert_eq!(saved["collection"][0], original["collection"][0]);
    assert_eq!((&saved["collection"][1]["custom"], &saved["collection"][1]["settings"]["encodeUrl"]), (&json!(7), &json!(false)));
    assert_eq!(saved["collection"][1]["meta"]["id"], json!(c.nodes[copy].id));
    assert_eq!((&saved["authentication"]["type"], &saved["collection"][2]["authentication"]["type"]), (&json!("basic"), &json!("bearer")));

    // Indices stay valid after a save, a deletion and another change.
    c.remove(b);
    let removed = c.remove(inner);
    assert_eq!(removed, [inner, new]);
    c.nodes[copy].name = "renamed".into();
    let again = c.duplicate(copy);
    c.remove(copy);
    let Kind::Request(r) = &mut c.nodes[copied_y].kind else { panic!() };
    r.url = "changed".into();
    document.save(&mut c).unwrap();
    document.save(&mut c).unwrap();
    let (_, reopened) = Document::open(&path).unwrap();
    assert_eq!(names(&reopened), ["folder", "-y", "-y2", "-x", "renamed (copy)", "ws"]);
    assert!(matches!(&reopened.nodes[find(&reopened, "y2")].kind, Kind::Request(r) if r.url == "changed"));
    let saved = read();
    assert_eq!((&saved["collection"][1]["custom"], &saved["collection"][1]["meta"]["id"]), (&json!(7), &json!(c.nodes[again].id)));

    for root in c.roots.clone() {
        c.remove(root);
    }
    document.save(&mut c).unwrap();
    assert_eq!(read()["collection"], json!([]));
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn tree_is_sorted_for_display() {
    use sendwright::tree::Sort;
    let c = collection("collection:
  - { name: b, method: GET, url: a, meta: { id: req_b } }
  - { name: F, meta: { id: fld_1 }, children: [{ name: z, method: GET, url: a, meta: { id: req_z } }] }
  - { name: A, method: GET, url: a, meta: { id: req_a } }
");
    let mut prefs = Preferences::default();
    prefs.set_used("file", "req_z", 20);
    prefs.set_used("file", "req_a", 10);
    prefs.set_sort(Sort::Recent);
    let path = std::env::temp_dir().join(format!("sendwright-sort-{}.json", std::process::id()));
    prefs.save(&path).unwrap();
    let prefs = Preferences::load(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!((prefs.sort(), Preferences::default().sort()), (Sort::Recent, Sort::Manual));
    let names = |sort| c.sorted(None, sort, &prefs.used("file")).into_iter().map(|i| c.nodes[i].name.as_str()).collect::<String>();
    assert_eq!([Sort::Manual, Sort::NameAsc, Sort::NameDesc, Sort::Recent].map(names), ["bFA", "AbF", "FbA", "FAb"]);
}

#[test]
fn sort_of_a_collection_becomes_the_sort_of_the_workspace() {
    use sendwright::tree::Sort;
    let path = std::env::temp_dir().join(format!("sendwright-old-sort-{}.json", std::process::id()));
    let old = json!({ "workspace": ["a", "b"], "collections": { "a": {}, "b": { "sort": "name-desc" } } });
    std::fs::write(&path, old.to_string()).unwrap();
    let mut prefs = Preferences::load(&path).unwrap();
    assert_eq!(prefs.sort(), Sort::NameDesc);
    // A choice, even the default one, replaces the former settings.
    prefs.set_sort(Sort::Manual);
    prefs.save(&path).unwrap();
    assert_eq!(Preferences::load(&path).unwrap().sort(), Sort::Manual);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn draft_uses_its_collection_without_being_saved() {
    use sendwright::{model::{Kind, Node}, save::updated};
    let source = "type: collection.insomnia.rest/5.0
name: C
collection:
  - { name: a, method: GET, url: a, meta: { id: req_a } }
environments: { name: Base, data: { host: 'http://127.0.0.1:1' } }
";
    let mut c = Collection::parse(source).unwrap();
    let mut node = Node::new_request("Draft");
    let Kind::Request(r) = &mut node.kind else { unreachable!() };
    r.url = "{{ _.host }}/trial".into();
    let draft = c.add_detached(node.clone());
    assert_eq!(pipeline::run(&c, draft, 0, &Client::default()).url, "http://127.0.0.1:1/trial");
    assert!(!updated(source, &c).unwrap().contains("Draft"));
    c.append(node, None);
    assert_eq!(updated(source, &c).unwrap().matches("Draft").count(), 1);
}

#[test]
fn folder_can_be_removed_without_its_content() {
    use sendwright::{model::Node, save::Document};
    let source = "type: collection.insomnia.rest/5.0
collection:
  - { name: last, method: GET, url: a, meta: { id: req_l, sortKey: 5 } }
  - name: F
    meta: { id: fld_f, sortKey: 4 }
    children:
      - { name: two, method: GET, url: a, custom: 2, meta: { id: req_2, sortKey: 900 } }
      - { name: one, method: GET, url: a, custom: 1 }
      - name: G
        meta: { id: fld_g, sortKey: 950 }
        children: [{ name: deep, method: GET, url: a, custom: 3, meta: { id: req_d } }]
  - { name: first, method: GET, url: a, meta: { id: req_f, sortKey: 1 } }
";
    let path = std::env::temp_dir().join(format!("sendwright-dissolve-{}.yaml", std::process::id()));
    std::fs::write(&path, source).unwrap();
    let (mut document, mut c) = Document::open(&path).unwrap();
    let node = |c: &Collection, name: &str| c.nodes.iter().position(|n| n.name == name).unwrap();
    let names = |c: &Collection, parent| c.children(parent).iter().map(|i| c.nodes[*i].name.clone()).collect::<Vec<_>>();
    let (f, g) = (node(&c, "F"), node(&c, "G"));
    c.append(Node::new_request("new"), Some(f));
    c.dissolve(f);
    assert_eq!(names(&c, None), ["first", "one", "two", "G", "new", "last"]);
    assert_eq!(c.nodes[node(&c, "one")].parent, None);
    document.save(&mut c).unwrap();
    let (_, reopened) = Document::open(&path).unwrap();
    assert_eq!(names(&reopened, None), ["first", "one", "two", "G", "new", "last"]);
    assert_eq!(names(&reopened, Some(node(&reopened, "G"))), ["deep"]);

    // A second time after saving, with changed content.
    c.dissolve(g);
    let deep = node(&c, "deep");
    c.nodes[deep].name = "renamed".into();
    document.save(&mut c).unwrap();
    let (_, reopened) = Document::open(&path).unwrap();
    assert_eq!(names(&reopened, None), ["first", "one", "two", "renamed", "new", "last"]);
    let saved: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let custom = |name: &str| saved["collection"].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap()["custom"].clone();
    assert_eq!([custom("one"), custom("two"), custom("renamed")], [json!(1), json!(2), json!(3)]);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn requests_are_moved_and_saved() {
    use sendwright::{model::Node, save::Document, tree::Place};
    // The file order differs from the display order, and two keys leave no room between them.
    let source = "type: collection.insomnia.rest/5.0
collection:
  - { name: c, method: GET, url: a, custom: 3, meta: { id: req_c, sortKey: 3 } }
  - { name: a, method: GET, url: a, custom: 1, meta: { id: req_a, sortKey: 1 } }
  - { name: b, method: GET, url: a, custom: 2, meta: { id: req_b, sortKey: 1.0000000000000002 } }
  - name: F
    meta: { id: fld_f, sortKey: 4 }
    children:
      - { name: x, method: GET, url: a }
      - { name: y, method: GET, url: a }
      - { name: G, meta: { id: fld_g }, children: [] }
";
    let path = std::env::temp_dir().join(format!("sendwright-move-{}.yaml", std::process::id()));
    std::fs::write(&path, source).unwrap();
    let (mut document, mut c) = Document::open(&path).unwrap();
    let node = |c: &Collection, name: &str| c.nodes.iter().position(|n| n.name == name).unwrap();
    let names = |c: &Collection, parent| c.children(parent).iter().map(|i| c.nodes[*i].name.clone()).collect::<String>();
    let [a, b, x, y, f, g] = ["a", "b", "x", "y", "F", "G"].map(|name| node(&c, name));
    let third = node(&c, "c");
    let mut check = |c: &mut Collection, root: &str, folder: &str| {
        assert_eq!((names(c, None), names(c, Some(f))), (root.into(), folder.into()));
        document.save(c).unwrap();
        let (_, reopened) = Document::open(&path).unwrap();
        assert_eq!((names(&reopened, None), names(&reopened, Some(node(&reopened, "F")))), (root.into(), folder.into()));
    };

    // Already there, or inside itself.
    for (index, place) in [(a, Place::Before(b)), (b, Place::After(a)), (a, Place::After(a)), (f, Place::Inside(None)), (f, Place::Inside(Some(g)))] {
        assert!(!c.move_to(index, place));
    }
    assert!(c.move_to(third, Place::After(a)));
    check(&mut c, "acbF", "xyG");
    assert!(c.move_to(y, Place::Before(x)));
    check(&mut c, "acbF", "yxG");
    assert!(c.move_to(a, Place::Inside(Some(f))) && c.move_to(x, Place::Before(third)));
    // Changed and not saved yet: both survive the move.
    c.nodes[a].name = "A".into();
    let new = c.append(Node::new_request("n"), None);
    assert!(c.move_to(new, Place::After(y)));
    check(&mut c, "xcbF", "ynGA");
    assert!(c.move_to(a, Place::Inside(None)));
    check(&mut c, "xcbFA", "ynG");

    let saved: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let custom = |name: &str| saved["collection"].as_array().unwrap().iter().find(|i| i["name"] == name).unwrap()["custom"].clone();
    assert_eq!([custom("A"), custom("b"), custom("c")], [json!(1), json!(2), json!(3)]);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn requests_change_collection() {
    use sendwright::{save::Document, tree::Place};
    let folder = std::env::temp_dir().join(format!("sendwright-change-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let open = |name: &str, items: &str| {
        let path = folder.join(name);
        std::fs::write(&path, format!("type: collection.insomnia.rest/5.0\nname: {name}\ncollection:\n{items}")).unwrap();
        Document::open(&path).unwrap()
    };
    let (mut from, mut a) = open("a", "
  - { name: ws, url: 'ws://h', custom: 1, meta: { id: ws-req_1, sortKey: 1 } }
  - { name: r, method: GET, url: u, custom: 2, settings: { encodeUrl: false }, meta: { id: req_r, sortKey: 2, created: 5 } }
");
    let (mut to, mut b) = open("b", "
  - { name: F, meta: { id: fld_f }, children: [{ name: x, method: GET, url: x, meta: { id: req_x, sortKey: 1 } }] }
  - { name: same, method: GET, url: x, meta: { id: ws-req_1, sortKey: 9 } }
");
    let r = find(&a, "r");
    a.nodes[r].name = "renamed".into();
    let copy = a.duplicate(r);
    let place = Place::Before(find(&b, "x"));
    let mut ws = 0;
    for node in [r, copy, 0] {
        let item = from.item(&a.nodes[node]).unwrap();
        ws = b.import(&a.nodes[node], item, place);
        a.remove(node);
    }
    to.save(&mut b).unwrap();
    from.save(&mut a).unwrap();
    // A later save starts from the file already written.
    assert!(b.move_to(ws, Place::Inside(None)));
    to.save(&mut b).unwrap();

    let read = |name: &str| serde_yaml_ng::from_str::<Value>(&std::fs::read_to_string(folder.join(name)).unwrap()).unwrap();
    let (a, b) = (read("a"), read("b"));
    assert_eq!(a["collection"], json!([]));
    let moved = &b["collection"][0]["children"];
    let names: Vec<_> = moved.as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["renamed", "renamed (copy)", "x"]);
    for i in [0, 1] {
        assert_eq!((&moved[i]["custom"], &moved[i]["settings"]["encodeUrl"]), (&json!(2), &json!(false)));
    }
    assert_eq!(moved[0]["meta"]["id"], "req_r");
    let ws = b["collection"].as_array().unwrap().iter().find(|i| i["name"] == "ws").unwrap();
    assert_eq!((&ws["custom"], &ws["url"]), (&json!(1), &json!("ws://h")));
    assert_ne!(ws["meta"]["id"], "ws-req_1");
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn environments_are_managed_and_saved() {
    use sendwright::save::Document;
    let read = |path: &std::path::Path| serde_yaml_ng::from_str::<Value>(&std::fs::read_to_string(path).unwrap()).unwrap();
    let folder = std::env::temp_dir().join(format!("sendwright-envs-{}", std::process::id()));
    let (mut document, mut c) = Document::create(&folder, "Fresh").unwrap();
    assert_eq!((c.name.as_str(), c.envs.len(), c.nodes.len()), ("Fresh", 1, 0));
    // A collection without changes is not rewritten differently.
    let blank = read(&document.path);
    document.save(&mut c).unwrap();
    assert_eq!(read(&document.path), blank);
    std::fs::remove_dir_all(&folder).unwrap();

    let source = "type: collection.insomnia.rest/5.0
name: T
environments:
  name: Base
  data: { v: base }
  subEnvironments:
    - { name: A, color: red, meta: { id: env_a, modified: 1 }, data: { v: a } }
    - { name: B, color: blue, meta: { id: env_b, modified: 1 }, data: { v: b } }
";
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("t.yaml");
    std::fs::write(&path, source).unwrap();
    let (mut document, mut c) = Document::open(&path).unwrap();
    let copy = c.duplicate_env(1);
    c.envs[copy].data.insert("v".into(), json!("copied"));
    let new = c.add_env("New");
    c.envs[new].data.insert("n".into(), json!(1));
    c.name = "Renamed".into();
    document.save(&mut c).unwrap();
    // Later saves start from the file already rewritten.
    c.envs[3].name = "B2".into();
    c.envs.remove(1);
    document.save(&mut c).unwrap();
    let saved = read(&path);
    std::fs::remove_dir_all(&folder).unwrap();

    assert_eq!(saved["name"], "Renamed");
    let envs = saved["environments"]["subEnvironments"].as_array().unwrap();
    let summary: Vec<_> = envs.iter().map(|e| json!([e["name"], e["color"], e["data"]])).collect();
    assert_eq!(json!(summary), json!([["A (copy)", "red", { "v": "copied" }], ["B2", "blue", { "v": "b" }], ["New", null, { "n": 1 }]]));
    assert_eq!(envs[1]["meta"]["id"], "env_b");
    assert!(envs[0]["meta"]["id"] != "env_a" && envs[0]["meta"]["id"] == json!(c.envs[1].id));
}

#[test]
fn history_follows_a_moved_request() {
    use sendwright::history::History;
    let root = std::env::temp_dir().join(format!("sendwright-history-move-{}", std::process::id()));
    let (old, new) = (History::new(&root, "a", "req"), History::new(&root, "b", "req"));
    old.move_to(&new).unwrap();
    old.record(7, "GET", "Base", &Outcome::default(), Default::default(), &[]).unwrap();
    old.move_to(&new).unwrap();
    assert_eq!((old.entries().len(), new.entries()[0].at), (0, 7));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn history_keeps_the_last_runs() {
    use sendwright::history::{History, Retention};
    const KEPT: usize = 20;
    let root = std::env::temp_dir().join(format!("sendwright-history-{}", std::process::id()));
    let (_, outcome) = scripted("insomnia.environment.set('v', 1); console.log('avant\\nmore')", "insomnia.test('ok', () => {})");
    let history = History::new(&root, "a.yaml", "req_1");
    assert!(history.entries().is_empty());
    for _ in 0..KEPT + 2 {
        // Same time: each run is still kept separately.
        history.record(1000, "POST", "Base", &outcome, Retention::default(), &[]).unwrap();
    }
    let entries = history.entries();
    assert_eq!((entries.len(), entries[0].at, entries[KEPT - 1].at), (KEPT, 1000 + KEPT as u64 + 1, 1002));
    assert_eq!((entries[0].method.as_str(), entries[0].status, entries[0].env.as_str()), ("POST", Some(200), "Base"));

    let (entry, read) = history.read(entries[0].at).unwrap();
    let (sent, kept) = (outcome.response.as_ref().unwrap(), read.response.as_ref().unwrap());
    assert_eq!((&kept.body, entry.size), (&sent.body, sent.body.len()));
    // Except for its secrets, such as the session cookie.
    let headers = |r: &sendwright::http::Response| r.headers.iter().filter(|(k, _)| k != "set-cookie").cloned().collect::<Vec<_>>();
    assert_eq!(headers(kept), headers(sent));
    assert_eq!((read.logs[0].text.as_str(), read.tests[0].name.as_str()), ("avant\nmore", "ok"));

    let failed = Outcome { error: Some("host not found".into()), ..Default::default() };
    let other = History::new(&root, "b.yaml", "req_1");
    let at = other.record(5, "GET", "Base", &failed, Retention::default(), &[]).unwrap();
    let (entry, read) = other.read(at).unwrap();
    assert_eq!((entry.status, read.error.as_deref(), read.response.is_none()), (None, Some("host not found"), true));

    history.clear().unwrap();
    assert_eq!((history.entries().len(), other.entries().len()), (0, 1));
    History::clear_collection(&root, "b.yaml").unwrap();
    assert!(other.entries().is_empty());
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn workspace_preferences_survive_a_restart() {
    let folder = std::env::temp_dir().join(format!("sendwright-workspace-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let (path, known) = (folder.join("preferences.json"), folder.join("c.yaml").display().to_string());
    std::fs::write(&known, "").unwrap();
    // Preferences from a single-collection version: files still present are used.
    std::fs::write(&path, json!({ "collections": { &known: { "used": {} }, "absent.yaml": {} } }).to_string()).unwrap();
    let mut prefs = Preferences::load(&path).unwrap();
    assert_eq!(prefs.workspace(), [known.clone()]);
    prefs.set_workspace(&["b.yaml".into(), known.clone()]);
    prefs.set_active_env(&known, "env_1");
    prefs.set_collapsed(&known, true);
    prefs.forget("absent.yaml");
    prefs.save(&path).unwrap();
    let prefs = Preferences::load(&path).unwrap();
    assert_eq!(prefs.workspace(), ["b.yaml".to_owned(), known.clone()]);
    assert_eq!((prefs.active_env(&known), prefs.collapsed(&known), prefs.collapsed("b.yaml")), ("env_1", true, false));
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Empty folder for a test, deleted by a previous one if needed.
fn scratch(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("sendwright-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn history_retention_and_deletion() {
    use sendwright::history::{History, Retention};
    let root = scratch("retention");
    let history = History::new(&root, "c.yaml", "req_1");
    let other = History::new(&root, "closed.yaml", "req_1");
    let day = 86_400_000;
    let keep = |runs, max_days: Option<u64>| Retention { runs, max_age: max_days.map(|d| std::time::Duration::from_secs(d * 86_400)) };
    let record = |h: &History, at, retention| h.record(at, "GET", "", &Outcome::default(), retention, &[]).unwrap();
    let dates = |h: &History| h.entries().iter().map(|e| e.at / day).collect::<Vec<_>>();

    for i in 1..=4 {
        record(&history, i * day, keep(3, None));
    }
    assert_eq!(dates(&history), [4, 3, 2]);
    record(&history, 10 * day, keep(3, Some(7)));
    assert_eq!(dates(&history), [10, 4, 3]);

    // At startup: every request, including those of collections that are not open.
    record(&other, day, keep(3, None));
    History::prune_all(&root, keep(3, Some(7)), 11 * day).unwrap();
    assert_eq!(dates(&history), [10, 4]);
    assert!(dates(&other).is_empty());
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);

    History::delete_all(&root).unwrap();
    assert!(!root.exists() && history.entries().is_empty());
    History::delete_all(&root).unwrap();
}

#[test]
fn history_settings_survive_a_restart() {
    let folder = scratch("history-prefs");
    let path = folder.join("preferences.json");
    let mut prefs = Preferences::load(&path).unwrap();
    assert!(prefs.history && prefs.retention().runs == 20 && prefs.retention().max_age.is_none());
    (prefs.history, prefs.history_runs, prefs.history_days) = (false, 5, 7);
    prefs.save(&path).unwrap();
    let saved = Preferences::load(&path).unwrap();
    assert_eq!((saved.history, saved.history_runs, saved.history_days), (false, 5, 7));

    // A value that is not understood does not turn the history back on.
    std::fs::write(&path, r#"{ "history": "no" }"#).unwrap();
    assert!(!Preferences::load(&path).unwrap().history);
    assert!(!Preferences::unreadable().history);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn secrets_are_masked_in_the_history() {
    use sendwright::history::{History, Retention};
    let root = scratch("mask");
    let c = collection(
        "environments: { name: B, data: { t: tok-SECRET-1 } }
collection:
  - name: bearer
    method: POST
    url: 'HOST/echo?access_token=url-SECRET-2&visible=shown-value'
    headers: [{ name: Cookie, value: 'a=cookie-SECRET-3' }, { name: X-Custom, value: custom-SECRET-4 }]
    authentication: { type: bearer, token: '{{ t }}' }
    body: { mimeType: application/json, text: '{\"password\":\"body-SECRET-5\"}' }
    scripts: { afterResponse: \"console.log(pm.environment.get('t'), pm.response.text()); pm.test('x', () => pm.expect(pm.environment.get('t')).to.equal(1));\" }
  - name: query key
    method: GET
    url: HOST/echo
    authentication: { type: apikey, key: my-own-name, value: key-SECRET-6, addTo: queryParams }
  - name: header key
    method: GET
    url: HOST/echo
    authentication: { type: apikey, key: X-Own, value: key-SECRET-7 }
  - name: refused
    method: GET
    url: 'http://user:pass-SECRET-8@127.0.0.1:1/?api_key=key-SECRET-9'
",
    );
    for (i, name) in ["bearer", "query key", "header key", "refused"].into_iter().enumerate() {
        let history = History::new(&root, "c", name);
        let mut outcome = pipeline::run(&c, find(&c, name), 0, &Client::default());
        if let Some(r) = &mut outcome.response {
            r.headers.push(("location".into(), "http://h/cb?id_token=loc-SECRET-10".into()));
        }
        let at = history.record(i as u64, "GET", "", &outcome, Retention::default(), &["x-custom".into()]).unwrap();
        let file = root_file(&root, at);
        assert!(!file.contains("SECRET"), "{name}: {file}");
        assert!(file.contains("[masked]"), "{name}");
    }
    let (_, read) = History::new(&root, "c", "bearer").read(0).unwrap();
    assert_eq!(read.url.split_once('?').unwrap().1, "access_token=[masked]&visible=shown-value");
    let cookie = &read.response.as_ref().unwrap().headers.iter().find(|(k, _)| k == "set-cookie").unwrap().1;
    assert_eq!(cookie, "session=[masked]; Path=/");
    std::fs::remove_dir_all(&root).unwrap();
}

/// Content of the run dated `at`, wherever it is.
fn root_file(root: &std::path::Path, at: u64) -> String {
    for collection in std::fs::read_dir(root).unwrap() {
        for request in std::fs::read_dir(collection.unwrap().path()).unwrap() {
            if let Ok(text) = std::fs::read_to_string(request.unwrap().path().join(format!("{at}.run"))) {
                return text;
            }
        }
    }
    panic!("no run {at}")
}

#[test]
fn overlapping_and_numerous_secrets_are_all_masked() {
    use sendwright::{http::Response, redact::Redactor};
    let tokens: Vec<_> = (0..20_000).map(|i| serde_json::json!({ "token": format!("tok-{i:08}") })).collect();
    let response = Response { body: serde_json::to_vec(&tokens).unwrap(), ..Default::default() };
    let mut redact = Redactor::new([]);
    redact.response(&[], &response.body);
    assert!(!String::from_utf8(redact.bytes(&response.body, usize::MAX)).unwrap().contains("tok-"));

    let mut redact = Redactor::new([]);
    redact.response(&[], br#"[{ "token": "abcdefgh" }, { "token": "efghijkl" }]"#);
    assert_eq!(redact.text("é abcdefghijkl é abcdefgh"), "é [masked] é [masked]");
    // A secret cut by the limit does not stay.
    assert_eq!(redact.bytes(b"0123456789abcdefgh", 14), b"0123456789[mas");
}

/// Collection with a file body and a multipart body naming `path`.
fn uploading(path: &std::path::Path, scripts: &str) -> Collection {
    let doc = json!({ "type": "collection.insomnia.rest/5.0", "name": "T",
        "environments": { "name": "Base", "data": { "host": server(), "path": path } },
        "collection": [
            { "name": "file", "method": "POST", "url": "{{ _.host }}/echo", "scripts": { "preRequest": scripts },
              "body": { "mimeType": "application/octet-stream", "fileName": "{{ _.path }}" } },
            { "name": "multipart", "method": "POST", "url": "{{ _.host }}/echo",
              "body": { "mimeType": "multipart/form-data", "params": [{ "name": "f", "type": "file", "fileName": "{{ _.path }}" }] } },
        ] });
    Collection::parse(&doc.to_string()).unwrap()
}

#[test]
fn files_are_listed_before_anything_is_sent() {
    let folder = scratch("upload");
    let file = folder.join("secret.txt");
    std::fs::write(&file, "file content").unwrap();
    let c = uploading(&folder.join(".").join("secret.txt"), "");
    for i in 0..2 {
        let staged = pipeline::prepare(c.clone(), i, 0, Client::default(), Default::default());
        // Resolved: this is the file that would be read.
        assert_eq!(staged.files().len(), 1);
        assert_eq!(staged.files()[0].path, std::fs::canonicalize(&file).unwrap());
        assert_eq!(staged.files()[0].size, Some(12));
        assert!(staged.destination().starts_with("http://127.0.0.1:"));
        let (o, _) = staged.refuse("no");
        assert!(o.response.is_none() && o.sent.is_empty() && o.error.as_deref() == Some("no"));

        let o = pipeline::run(&c, i, 0, &Client::default());
        assert!(o.response.is_none() && o.error.unwrap().contains("not confirmed"));

        let (o, _) = pipeline::prepare(c.clone(), i, 0, Client::default(), Default::default()).send();
        assert!(echo(&o)["body"].as_str().unwrap().contains("file content"));
    }
    // A script changes the file through a variable: the list follows.
    let other = folder.join("other.txt");
    std::fs::write(&other, "x").unwrap();
    let script = format!("pm.environment.set('path', {})", json!(other));
    let staged = pipeline::prepare(uploading(&file, &script), 0, 0, Client::default(), Default::default());
    assert_eq!(staged.files()[0].path, std::fs::canonicalize(&other).unwrap());
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn files_that_cannot_be_sent_are_refused() {
    use sendwright::attach::{Attachment, MAX_UPLOAD, is_device_path, is_network_path};
    let folder = scratch("refused");
    let error = |path: &std::path::Path| {
        let o = pipeline::run(&uploading(path, ""), 0, 0, &Client::default());
        assert!(o.response.is_none());
        o.error.unwrap()
    };
    assert!(error(&folder.join("missing")).contains("missing"));
    assert!(error(&folder).contains("not a regular file"));
    assert!(error("relative.txt".as_ref()).contains("not a full path"));
    let huge = folder.join("huge");
    std::fs::File::create(&huge).unwrap().set_len(MAX_UPLOAD + 1).unwrap();
    assert!(error(&huge).contains("more than 200 MB"));
    #[cfg(unix)]
    assert!(error("/dev/zero".as_ref()).contains("not a regular file"));

    // The size is checked again while reading, over all the files of the request.
    let file = folder.join("ten");
    std::fs::write(&file, [b'x'; 10]).unwrap();
    let attachment = Attachment::resolve(file.to_str().unwrap()).unwrap();
    let mut budget = 15;
    assert_eq!(attachment.read(&mut budget).unwrap().len(), 10);
    assert!(attachment.read(&mut budget).is_err());
    std::fs::remove_file(&file).unwrap();
    assert!(attachment.read(&mut 100).is_err());
    std::fs::remove_dir_all(&folder).unwrap();

    assert!(is_network_path(r"\\server\share\f") && is_network_path("//server/share") && is_network_path(r"\\?\UNC\s\f"));
    assert!(!is_network_path(r"\\?\C:\f") && !is_network_path(r"C:\f") && !is_network_path(r"\\.\pipe\x"));
    assert!(is_device_path(r"\\.\PhysicalDrive0") && !is_device_path(r"\\server\f"));
}

#[test]
fn accepted_files_depend_on_the_collection_and_destination() {
    use sendwright::http::origin;
    assert_eq!(origin("HTTPS://user:pw@Example.com:8443/a?b#c"), "https://example.com:8443");
    assert_eq!(origin("example.com/a"), "http://example.com");

    let folder = scratch("allowed");
    let path = folder.join("preferences.json");
    let mut prefs = Preferences::default();
    prefs.allow_file("a.yaml", "/tmp/f", "https://one");
    prefs.save(&path).unwrap();
    let prefs = Preferences::load(&path).unwrap();
    assert!(prefs.file_allowed("a.yaml", "/tmp/f", "https://one"));
    assert!(!prefs.file_allowed("a.yaml", "/tmp/f", "https://two"));
    assert!(!prefs.file_allowed("b.yaml", "/tmp/f", "https://one"));
    std::fs::remove_dir_all(&folder).unwrap();
}

/// Runs a single request with a pre-request script, giving scripts `seconds`.
fn limited(pre: &str, seconds: u64, scripts: bool) -> Outcome {
    let doc = json!({ "type": "collection.insomnia.rest/5.0", "name": "T",
        "environments": { "name": "Base", "data": { "host": server() } },
        "collection": [{ "name": "r", "method": "GET", "url": "{{ _.host }}/echo", "meta": { "id": "req_1" },
            "scripts": { "preRequest": pre } }] });
    let options = Options { scripts, script_timeout: Duration::from_secs(seconds) };
    pipeline::prepare(Collection::parse(&doc.to_string()).unwrap(), 0, 0, Client::default(), options).send().0
}

#[test]
fn scripts_can_be_turned_off() {
    let o = limited("throw new Error('ran')", 5, false);
    assert!(o.scripts_skipped && o.error.is_none() && o.response.is_some() && o.calls.is_empty());
    assert!(!limited("1", 5, true).scripts_skipped);
    assert!(!Preferences::unreadable().scripts);
}

#[test]
fn requests_sent_by_scripts_are_listed_and_masked() {
    use sendwright::history::{History, Retention};
    let o = limited(
        "const h = pm.environment.get('host');
         const r = await pm.sendRequest({ url: h + '/echo?client_secret=call-SECRET-1', method: 'POST', body: 'x',
             header: { Authorization: 'Bearer call-SECRET-2' } });
         console.log(r.text(), r.headers.get('set-cookie'));
         await pm.sendRequest('http://127.0.0.1:1').catch(() => {});",
        10,
        true,
    );
    assert_eq!(o.error, None);
    let calls: Vec<_> = o.calls.iter().map(|c| (c.method.as_str(), c.status, c.error.is_some())).collect();
    assert_eq!(calls, [("POST", Some(200), false), ("GET", None, true)]);

    let root = scratch("calls");
    let history = History::new(&root, "c", "r");
    let at = history.record(1, "GET", "", &o, Retention::default(), &[]).unwrap();
    let file = root_file(&root, at);
    assert!(!file.contains("SECRET"), "{file}");
    let (_, read) = history.read(at).unwrap();
    assert_eq!(read.calls.len(), 2);
    assert!(read.calls[0].url.ends_with("/echo?client_secret=[masked]"));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn scripts_stop_in_time() {
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let silent = format!("http://{}", silent.local_addr().map(|a| (std::mem::forget(silent), a).1).unwrap());
    let check = |script: &str, expected: &str| {
        let start = Instant::now();
        let o = limited(script, 2, true);
        let error = o.error.unwrap_or_default();
        assert!(error.contains(expected), "{script}: {error}");
        assert!(start.elapsed() < Duration::from_secs(5), "{script}: {:?}", start.elapsed());
    };
    check("while (true) {}", "stopped after 2 s");
    check("try { while (true) {} } catch { while (true) {} }", "stopped after 2 s");
    check("for (;;) await Promise.resolve();", "stopped after 2 s");
    check("setInterval(() => {}, 1); await new Promise(() => {});", "stopped after 2 s");
    // A call cannot outlast the script.
    check(&format!("await new Promise(r => setTimeout(r, 1500)); await pm.sendRequest('{silent}'); while (true) {{}}"), "stopped after 2 s");
    // Native code is not interrupted: the template itself is bounded.
    let loops = "{% for a in range(10000) %}{% for b in range(10000) %}{% endfor %}{% endfor %}";
    check(&format!("pm.variables.replaceIn('{loops}')"), "too long");
    // Out of memory, then errors are still reported.
    let o = limited("const a = []; for (;;) a.push('x'.repeat(1e6) + a.length);", 10, true);
    assert!(o.error.is_some() && o.response.is_none());
}

#[test]
fn what_scripts_print_and_send_is_bounded() {
    let o = limited("const s = 'é'.repeat(1e5); for (let i = 0; i < 500; i++) console.log(s);", 20, true);
    assert_eq!(o.error, None);
    assert!(o.logs.iter().map(|l| l.text.len()).sum::<usize>() < 1_100_000);
    assert!(o.logs.last().unwrap().text.ends_with("dropped]"));
    assert_eq!(limited("for (let i = 0; i < 5000; i++) console.log('a');", 20, true).logs.len(), 1001);

    let o = limited("for (let i = 0; i < 101; i++) await pm.sendRequest('http://127.0.0.1:1').catch(e => console.log(e.message));", 20, true);
    assert_eq!(o.calls.len(), 100);
    assert!(o.logs.last().unwrap().text.contains("more than 100"));
}

#[test]
fn templates_in_variables_are_bounded() {
    let loops = "{% for a in range(10000) %}{% for b in range(10000) %}{% endfor %}{% endfor %}";
    let c = collection(&format!(
        "environments: {{ name: B, data: {{ bomb: '{loops}' }} }}
collection:
  - {{ name: r, method: GET, url: 'HOST/{{{{ _.bomb }}}}' }}
"
    ));
    let start = Instant::now();
    let o = pipeline::run(&c, 0, 0, &Client::default());
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    // As for any variable that cannot be rendered, its text is used as is.
    assert!(o.url.contains("{% for"), "{}", o.url);
}
