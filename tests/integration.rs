use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;

fn symedit_cmd() -> Command {
    Command::cargo_bin("symedit").unwrap()
}

#[test]
fn outline_and_read_rust_symbols() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("auth.rs");
    fs::write(
        &file,
        r#"/// Authentication service
pub struct AuthService {
    secret: String,
}

impl AuthService {
    /// Validate an incoming token
    pub fn validate_token(&self, token: &str) -> bool {
        token == self.secret
    }

    pub fn issue(&self) -> String {
        self.secret.clone()
    }
}

pub fn helper() -> usize {
    42
}
"#,
    )
    .unwrap();

    let output = symedit_cmd()
        .args(["outline", file.to_str().unwrap(), "--json"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let parsed: serde_json::Value = serde_json::from_slice(&output).unwrap();
    let syms = parsed[0]["symbols"].as_array().unwrap();
    assert_eq!(syms.len(), 3); // struct, impl, fn

    // Read nested method by qualified name
    symedit_cmd()
        .args([
            "read",
            file.to_str().unwrap(),
            "--symbol",
            "AuthService::validate_token",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("token == self.secret"));
}

#[test]
fn replace_verifies_syntax_and_rejects_broken_code() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("math.py");
    let original = r#"class Calculator:
    def add(self, a: int, b: int) -> int:
        return a + b

    def sub(self, a: int, b: int) -> int:
        return a - b
"#;
    fs::write(&file, original).unwrap();

    // Invalid Python syntax should be rejected with exit code 2 and file left intact
    symedit_cmd()
        .args([
            "replace",
            file.to_str().unwrap(),
            "--symbol",
            "Calculator.add",
            "--code",
            "def add(self, a, b\n        return a + b",
            "--json",
        ])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("\"committed\":false"));

    assert_eq!(fs::read_to_string(&file).unwrap(), original);

    // Valid Python replacement succeeds
    symedit_cmd()
        .args([
            "replace",
            file.to_str().unwrap(),
            "--symbol",
            "Calculator.add",
            "--code",
            "def add(self, a: int, b: int) -> int:\n        return a + b + 1",
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"committed\":true"));

    let updated = fs::read_to_string(&file).unwrap();
    assert!(updated.contains("return a + b + 1"));
    assert!(updated.contains("return a - b"));
}

#[test]
fn atomic_multi_file_transaction_rolls_back_on_syntax_error() {
    let dir = TempDir::new().unwrap();
    let ts_file = dir.path().join("service.ts");
    let go_file = dir.path().join("server.go");

    let ts_orig = "export function greet(name: string): string {\n  return `hi ${name}`;\n}\n";
    let go_orig = "package main\n\ntype Server struct{}\n\nfunc (s *Server) Start() error {\n\treturn nil\n}\n";

    fs::write(&ts_file, ts_orig).unwrap();
    fs::write(&go_file, go_orig).unwrap();

    // Transaction with valid TS edit + INVALID Go edit -> neither file should change
    let bad_tx = dir.path().join("bad_tx.json");
    let tx_json = serde_json::json!({
        "edits": [
            {
                "file": ts_file,
                "ops": [{ "op": "replace", "symbol": "greet", "code": "export function greet(name: string): string { return name; }" }]
            },
            {
                "file": go_file,
                "ops": [{ "op": "replace", "symbol": "Server.Start", "code": "func (s *Server) Start( { broken" }]
            }
        ]
    });
    fs::write(&bad_tx, serde_json::to_string_pretty(&tx_json).unwrap()).unwrap();

    symedit_cmd()
        .args(["apply", "--tx", bad_tx.to_str().unwrap(), "--json"])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("\"committed\":false"));

    // Both files must remain untouched
    assert_eq!(fs::read_to_string(&ts_file).unwrap(), ts_orig);
    assert_eq!(fs::read_to_string(&go_file).unwrap(), go_orig);

    // Now fix the Go edit -> both files commit cleanly
    let good_tx = dir.path().join("good_tx.json");
    let tx_json = serde_json::json!({
        "edits": [
            {
                "file": ts_file,
                "ops": [{ "op": "replace", "symbol": "greet", "code": "export function greet(name: string): string {\n  return `hello ${name}`;\n}" }]
            },
            {
                "file": go_file,
                "ops": [{ "op": "replace", "symbol": "Server.Start", "code": "func (s *Server) Start() error {\n\tprintln(\"started\")\n\treturn nil\n}" }]
            }
        ]
    });
    fs::write(&good_tx, serde_json::to_string_pretty(&tx_json).unwrap()).unwrap();

    symedit_cmd()
        .args(["apply", "--tx", good_tx.to_str().unwrap(), "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"committed\":true"));

    assert!(fs::read_to_string(&ts_file).unwrap().contains("hello ${name}"));
    assert!(fs::read_to_string(&go_file).unwrap().contains("started"));
}

#[test]
fn insert_delete_search_and_check() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    fs::write(&file, "pub fn alpha() -> i32 { 1 }\n").unwrap();

    symedit_cmd()
        .args([
            "insert",
            file.to_str().unwrap(),
            "--after",
            "alpha",
            "--code",
            "pub fn beta() -> i32 { 2 }",
        ])
        .assert()
        .success();

    symedit_cmd()
        .args([
            "search",
            dir.path().to_str().unwrap(),
            "--query",
            "beta",
            "--kind",
            "fn",
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"id\":\"beta\""));

    symedit_cmd()
        .args(["delete", file.to_str().unwrap(), "--symbol", "alpha"])
        .assert()
        .success();

    let content = fs::read_to_string(&file).unwrap();
    assert!(!content.contains("alpha"));
    assert!(content.contains("beta"));

    symedit_cmd()
        .args(["check", dir.path().to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("ok (1 files checked)"));
}
