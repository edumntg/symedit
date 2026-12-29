use assert_cmd::Command;
use predicates::str::contains;
use serde_json::{json, Value};
use std::fs;

fn cli() -> Command {
    Command::cargo_bin("symedit").unwrap()
}

#[test]
fn stdin_and_files_keep_newlines_and_reject_conflicting_sources() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("lib.py");
    let input = dir.path().join("code.txt");
    let src = "def work():\n    return 1\n";
    fs::write(&file, src).unwrap();
    fs::write(&input, "def work():\n    return 3").unwrap();
    cli()
        .arg("replace")
        .arg(&file)
        .args(["--symbol", "work", "--code", r"def work():\n    return 2"])
        .assert()
        .failure()
        .stderr(contains("--stdin"));
    assert_eq!(fs::read_to_string(&file).unwrap(), src);
    cli()
        .arg("replace")
        .arg(&file)
        .args(["--symbol", "work", "--code", "pass", "--stdin"])
        .assert()
        .failure();
    cli()
        .arg("replace")
        .arg(&file)
        .args(["--symbol", "work", "--code-file", "-"])
        .write_stdin("def work():\n    return 2")
        .assert()
        .success();
    assert!(fs::read_to_string(&file).unwrap().contains("return 2"));
    cli()
        .arg("replace")
        .arg(&file)
        .args(["--symbol", "work", "--code-file"])
        .arg(input)
        .assert()
        .success();
    assert!(fs::read_to_string(&file).unwrap().contains("return 3"));
}

#[test]
fn closest_read_is_opt_in_and_write_never_guesses() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("app.py");
    let src = "class Login:\n    def authenticate(self): return 0\n";
    fs::write(&f, src).unwrap();
    cli()
        .arg("read")
        .arg(&f)
        .args(["--symbol", "authentcate"])
        .assert()
        .failure()
        .stderr(contains("Login.authenticate"));
    cli()
        .arg("read")
        .arg(&f)
        .args(["--symbol", "authentcate", "--fuzzy", "--json"])
        .assert()
        .success()
        .stdout(contains("Login.authenticate"));
    cli()
        .arg("replace")
        .arg(&f)
        .args(["--symbol", "authentcate", "--code", "pass"])
        .assert()
        .failure();
    assert_eq!(fs::read_to_string(&f).unwrap(), src);
    fs::write(
        &f,
        format!("{src}class Other:\n    def authenticate(self): return 1\n"),
    )
    .unwrap();
    cli()
        .arg("read")
        .arg(&f)
        .args(["--symbol", "authentcate", "--fuzzy"])
        .assert()
        .failure();
}

#[test]
fn unique_fragment_is_local_and_ambiguous_edits_do_not_publish() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("app.py");
    let src = "def a(): return 'aaa'\ndef b(): return 'aaa'\n";
    fs::write(&f, src).unwrap();
    for old in ["", "aa", "absent"] {
        cli()
            .arg("replace")
            .arg(&f)
            .args(["--symbol", "a", "--old", old, "--code", "b"])
            .assert()
            .failure();
    }
    assert_eq!(fs::read_to_string(&f).unwrap(), src);
    cli()
        .arg("replace")
        .arg(&f)
        .args(["--symbol", "a", "--old", "aaa", "--stdin"])
        .write_stdin("é")
        .assert()
        .success();
    assert_eq!(fs::read_to_string(f).unwrap(), src.replacen("aaa", "é", 1));
}

#[test]
fn mcp_roundtrip_previews_validates_and_contains_writes() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("lib.py");
    fs::write(&f, "def go(): return 3\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&f, dir.path().join("link.py")).unwrap();
    let call = |name: &str, args: Value| json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":name,"arguments":args}});
    let read = |path: &str| call("symedit_read", json!({"symbol":"go","file":path}));
    let write = |code: &str| {
        call(
            "symedit_replace",
            json!({"symbol":"go","file":"lib.py","old":"return 3","code":code,"dry_run":false}),
        )
    };
    let mut notification = write("return 0");
    notification.as_object_mut().unwrap().remove("id");
    let requests = vec![
        read("lib.py"),
        json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        read("../lib.py"),
        read("link.py"),
        call(
            "symedit_replace",
            json!({"symbol":"go","file":"lib.py","code":"def go(): return 8"}),
        ),
        notification,
        write("return ("),
        read("lib.py"),
        write("return 7"),
        read("lib.py"),
    ];
    let input = requests
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let assertion = cli()
        .args(["mcp", "--root"])
        .arg(dir.path())
        .write_stdin(input)
        .assert()
        .success();
    let res: Vec<Value> = String::from_utf8_lossy(&assertion.get_output().stdout)
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(res.len(), 10);
    assert!(res[0]["error"].is_object());
    assert_eq!(res[1]["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(res[2]["result"]["tools"].as_array().unwrap().len(), 3);
    for n in [3, 4, 6] {
        assert_eq!(res[n]["result"]["isError"], true)
    }
    assert_eq!(res[5]["result"]["structuredContent"]["committed"], false);
    assert_eq!(
        res[7]["result"]["structuredContent"]["code"],
        "def go(): return 3"
    );
    assert_eq!(res[8]["result"]["structuredContent"]["committed"], true);
    assert_eq!(
        res[9]["result"]["structuredContent"]["code"],
        "def go(): return 7"
    );
}
