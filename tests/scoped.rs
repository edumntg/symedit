use assert_cmd::Command;
use predicates::str::contains;
use serde_json::{json, Value};
use std::{fs, path::Path};
use symedit::editor::{execute_transaction, Transaction};

fn cli() -> Command {
    Command::cargo_bin("symedit").unwrap()
}
fn edit(f: &Path) -> Command {
    let mut cmd = cli();
    cmd.arg("replace").arg(f).args(["--symbol", "send"]);
    cmd
}

#[test]
fn axios_like_duplicate_callback_must_select_an_exact_start_line() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x.js");
    let src="// π\r\nfunction send() {\r\n\tinvoke(lastArgs);\r\n\tconst flush = () => invoke(lastArgs);\r\n}\r\n";
    fs::write(&f, src).unwrap();
    for extra in [
        vec![],
        vec!["--at-line", "0"],
        vec!["--at-line", "2"],
        vec!["--at-line", "6"],
    ] {
        edit(&f)
            .args(["--old", "invoke(lastArgs);", "--code", "skip();"])
            .args(extra)
            .assert()
            .failure();
        assert_eq!(fs::read_to_string(&f).unwrap(), src);
    }
    edit(&f)
        .args(["--old", "invoke(lastArgs);", "--code", "skip();"])
        .assert()
        .failure()
        .stderr(contains("3 and 4"));
    edit(&f)
        .args([
            "--old",
            "invoke(lastArgs);",
            "--at-line",
            "3",
            "--lines-json",
            r#"["if (lastArgs) {","","\tinvoke(lastArgs);","}"]"#,
        ])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        src.replacen(
            "invoke(lastArgs);",
            "if (lastArgs) {\r\n\r\n\t\tinvoke(lastArgs);\r\n\t}",
            1
        )
    );
}

#[test]
fn literal_default_overlap_and_explicit_multiline_decoding() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x.js");
    let src = "function send() {\n  let x = 'πaaa';\n  return x;\n}\n";
    fs::write(&f, src).unwrap();
    for args in [
        vec!["--old", "aa", "--at-line", "2", "--code", "b"],
        vec!["--code", "x", "--at-line", "2"],
        vec!["--escaped", "--code", r"\q"],
        vec!["--old", r"'πaaa';\n  return x;", "--code", "1;"],
    ] {
        edit(&f).args(args).assert().failure();
        assert_eq!(fs::read_to_string(&f).unwrap(), src);
    }
    edit(&f)
        .args([
            "--old",
            r"'πaaa';\n  return x;",
            "--escaped",
            "--at-line",
            "2",
            "--code",
            r"'\\n';\n  return x + 1;",
        ])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        "function send() {\n  let x = '\\n';\n  return x + 1;\n}\n"
    );
}

#[test]
fn stale_revision_aborts_a_batch_and_rejects_null_selectors() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x.js");
    let g = d.path().join("y.js");
    let src = "function send(){ return 0; }";
    fs::write(&f, src).unwrap();
    fs::write(&g, src).unwrap();
    let out = cli()
        .arg("read")
        .arg(&f)
        .args(["--symbol", "send", "--json"])
        .output()
        .unwrap();
    let obj: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rev = obj["revision"].as_str().unwrap();
    edit(&f)
        .args(["--if-match", rev, "--old", "0", "--code", "1"])
        .assert()
        .success();
    edit(&f)
        .args(["--if-match", rev, "--old", "return", "--code", "throw"])
        .assert()
        .failure()
        .stderr(contains("revision"));
    let op =
        json!({"op":"scoped_replace","symbol":"send","old":"return","if_match":rev,"code":"throw"});
    for field in ["old", "at_line", "if_match", "unknown"] {
        let mut bad = op.clone();
        bad[field] = Value::Null;
        assert!(serde_json::from_value::<symedit::editor::EditOp>(bad).is_err());
    }
    // A selector on a legacy operation must never be silently ignored.
    assert!(serde_json::from_value::<symedit::editor::EditOp>(
        json!({"op":"replace","symbol":"send","if_match":rev,"code":"other"})
    )
    .is_err());
    let tx: Transaction =
        serde_json::from_value(json!({"edits":[{"file":g,"ops":[op]},{"file":f,"ops":[op]}]}))
            .unwrap();
    assert!(execute_transaction(&tx, true, false).is_err());
    assert_eq!(fs::read_to_string(g).unwrap(), src);
    assert_eq!(fs::read_to_string(f).unwrap(), src.replace('0', "1"));
}

#[test]
fn preview_revision_is_checked_again_when_mcp_commits() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("x.js");
    let src = "function send(){\n f();\n f();\n}";
    fs::write(&f, src).unwrap();
    let call = |name: &str, args: Value| json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
    let args = json!({"symbol":"send","file":"x.js","old":"f()","at_line":2,"code":"g()"});
    let mut write = args.clone();
    write["dry_run"] = json!(false);
    write["if_match"] = json!(symedit::replacement::revision(src));
    let mut stale = write.clone();
    stale["at_line"] = json!(3);
    let mut null = write.clone();
    null["if_match"] = Value::Null;
    let requests = [
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        call("symedit_read", json!({"symbol":"send","file":"x.js"})),
        call("symedit_preview", args),
        call("symedit_replace", null),
        call("symedit_replace", write.clone()),
        call("symedit_replace", stale),
    ];
    let input = requests
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let out = cli()
        .args(["mcp", "--root"])
        .arg(d.path())
        .write_stdin(input)
        .output()
        .unwrap();
    let res: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap()["result"].clone())
        .collect();
    for r in &res[1..3] {
        assert_eq!(r["structuredContent"]["revision"], write["if_match"])
    }
    assert_eq!(res[3]["isError"], true);
    assert_eq!(res[4]["structuredContent"]["committed"], true);
    assert_eq!(res[5]["isError"], true);
    assert_eq!(
        fs::read_to_string(f).unwrap(),
        src.replacen("f()", "g()", 1)
    );
}
