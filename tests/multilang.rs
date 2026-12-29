use assert_cmd::Command;
use serde_json::{json, Value};
use std::fs;
fn cli() -> Command {
    Command::cargo_bin("symedit").unwrap()
}

#[test]
fn shared_export_never_replaces_siblings() {
    let d = tempfile::tempdir().unwrap();
    for ext in ["js", "ts"] {
        let f = d.path().join(format!("lib.{ext}"));
        let src = "export const a = () => 1, b = () => 2;\n";
        fs::write(&f, src).unwrap();
        cli()
            .arg("replace")
            .arg(&f)
            .args(["--symbol", "a", "--old", "2", "--code", "0"])
            .assert()
            .failure();
        cli()
            .arg("replace")
            .arg(&f)
            .args(["--symbol", "b", "--code", "b = () => 3"])
            .assert()
            .success();
        assert_eq!(fs::read_to_string(&f).unwrap(), src.replace('2', "3"));
    }
}

#[test]
fn multiline_preserves_prefix_crlf_blank_lines_and_escapes() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("lib.py");
    fs::write(&f, "class A:\r\n    def run(self): return 1\r\n").unwrap();
    let lines = json!(["def run(self):", "", "    return 'a\\nb'"]).to_string();
    cli()
        .arg("replace")
        .arg(&f)
        .args(["--symbol", "A.run", "--lines-json", &lines])
        .assert()
        .success();
    assert_eq!(
        fs::read_to_string(&f).unwrap(),
        "class A:\r\n    def run(self):\r\n\r\n        return 'a\\nb'\r\n"
    );
}

#[test]
fn multiline_rejects_ambiguous_inputs_or_invalid_syntax() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("lib.go");
    let src = "package test\nfunc Run() int { return 1 }\n";
    fs::write(&f, src).unwrap();
    for input in [
        "[]",
        "null",
        r#"["func Run() {\n}"]"#,
        r#"["func Run() {"]"#,
    ] {
        cli()
            .arg("replace")
            .arg(&f)
            .args(["--symbol", "Run", "--lines-json", input])
            .assert()
            .failure();
    }
    cli()
        .arg("replace")
        .arg(&f)
        .args(["--symbol", "Run", "--lines-json", "[]", "--stdin"])
        .assert()
        .failure();
    assert_eq!(fs::read_to_string(&f).unwrap(), src);
    cli()
        .arg("replace")
        .arg(&f)
        .args([
            "--symbol",
            "Run",
            "--lines-json",
            r#"["func Run() int {","\treturn 2","}"]"#,
        ])
        .assert()
        .success();
    assert!(fs::read_to_string(f).unwrap().contains("\n\treturn 2\n"));
}

#[test]
fn mcp_preview_returns_exact_symbol_without_write_access() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("lib.ts");
    let src = "export function read() { return 1; }\n";
    fs::write(&f, src).unwrap();
    let call = |a: Value| json!({"jsonrpc":"2.0","method":"tools/call","id":42,"params":{"name":"symedit_preview","arguments":a}});
    let mut args = json!({"file":"lib.ts","symbol":"read","old":"1","code":"2"});
    let ok = call(args.clone());
    args["dry_run"] = json!(false);
    let bad = call(args.clone());
    args.as_object_mut().unwrap().remove("dry_run");
    args["code"] = json!("(");
    let req = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        ok,
        bad,
        call(args),
    ];
    let input = req
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let out = cli()
        .args(["mcp", "--root"])
        .arg(d.path())
        .write_stdin(input)
        .assert()
        .success();
    let res: Vec<Value> = String::from_utf8_lossy(&out.get_output().stdout)
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let tools = res[1]["result"]["tools"].as_array().unwrap();
    for (name, read_only) in [("symedit_preview", true), ("symedit_replace", false)] {
        assert_eq!(
            tools.iter().find(|s| s["name"] == name).unwrap()["annotations"]["readOnlyHint"],
            read_only
        );
    }
    let preview = &res[2]["result"]["structuredContent"];
    assert_eq!(preview["before"], src.trim());
    assert_eq!(preview["after"], src.trim().replace('1', "2"));
    assert_eq!(preview["verified"], true);
    assert_eq!(res[3]["result"]["isError"], true);
    assert_eq!(res[4]["result"]["isError"], true);
    assert_eq!(fs::read_to_string(f).unwrap(), src);
}
