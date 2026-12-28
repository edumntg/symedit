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
    assert_eq!(syms.len(), 3);
    assert_eq!(syms[0]["doc"], "Authentication service");

    // Read nested method by qualified name (both :: and . separator normalization)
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

    symedit_cmd()
        .args([
            "read",
            file.to_str().unwrap(),
            "--symbol",
            "AuthService.validate_token",
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"kind\":\"method\""));
}

#[test]
fn read_and_replace_specific_lines_with_syntax_verification() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.rs");
    let orig = "use std::path::PathBuf;\n\npub const DEFAULT_PORT: u16 = 8080;\npub const MAX_RETRIES: u32 = 3;\n\npub fn port() -> u16 {\n    DEFAULT_PORT\n}\n";
    fs::write(&file, orig).unwrap();

    // 1. Read specific lines 3..=4 in JSON and numbered text mode
    let out = symedit_cmd()
        .args([
            "lines",
            file.to_str().unwrap(),
            "--start",
            "3",
            "--end",
            "4",
            "--json",
        ])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let v: serde_json::Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(v["start_line"], 3);
    assert_eq!(v["end_line"], 4);
    assert!(v["code"].as_str().unwrap().contains("DEFAULT_PORT"));
    assert!(v["code"].as_str().unwrap().contains("MAX_RETRIES"));

    symedit_cmd()
        .args([
            "lines",
            file.to_str().unwrap(),
            "--start",
            "3",
            "--end",
            "4",
            "--number",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("    3 | pub const DEFAULT_PORT"));

    // 2. Out-of-bounds line range fails cleanly
    symedit_cmd()
        .args(["lines", file.to_str().unwrap(), "--start", "1", "--end", "99"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("out of bounds"));

    // 3. Replace lines with broken syntax -> rejected (code 2) and file untouched
    symedit_cmd()
        .args([
            "replace-lines",
            file.to_str().unwrap(),
            "--start",
            "3",
            "--end",
            "4",
            "--code",
            "pub const DEFAULT_PORT: u16 = ;",
            "--json",
        ])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("\"committed\":false"));
    assert_eq!(fs::read_to_string(&file).unwrap(), orig);

    // 4. Replace lines with valid syntax -> committed
    symedit_cmd()
        .args([
            "replace-lines",
            file.to_str().unwrap(),
            "--start",
            "3",
            "--end",
            "4",
            "--code",
            "pub const DEFAULT_PORT: u16 = 9090;\npub const MAX_RETRIES: u32 = 5;",
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"committed\":true"));

    let updated = fs::read_to_string(&file).unwrap();
    assert!(updated.contains("9090"));
    assert!(updated.contains("MAX_RETRIES: u32 = 5"));

    // 5. Delete line 4 (MAX_RETRIES) cleanly
    symedit_cmd()
        .args([
            "delete-lines",
            file.to_str().unwrap(),
            "--start",
            "4",
            "--end",
            "4",
            "--json",
        ])
        .assert()
        .success();
    let after_del = fs::read_to_string(&file).unwrap();
    assert!(!after_del.contains("MAX_RETRIES"));
    assert!(after_del.contains("DEFAULT_PORT: u16 = 9090"));
}

#[test]
fn move_whole_file_and_move_symbol_across_files() {
    let dir = TempDir::new().unwrap();
    let src_file = dir.path().join("monolith.rs");
    let dst_file = dir.path().join("utils").join("helpers.rs");

    fs::write(
        &src_file,
        "pub fn main_logic() -> i32 {\n    42\n}\n\npub fn shared_helper(x: i32) -> i32 {\n    x + 1\n}\n",
    )
    .unwrap();

    // 1. Dry-run symbol move does not create dst or modify src
    symedit_cmd()
        .args([
            "move",
            src_file.to_str().unwrap(),
            dst_file.to_str().unwrap(),
            "--symbol",
            "shared_helper",
            "--dry-run",
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"dry_run\":true"));
    assert!(!dst_file.exists());

    // 2. Real symbol move creates utils/helpers.rs, removes symbol from monolith.rs, verifies both
    symedit_cmd()
        .args([
            "move",
            src_file.to_str().unwrap(),
            dst_file.to_str().unwrap(),
            "--symbol",
            "shared_helper",
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"committed\":true"));

    let src_after = fs::read_to_string(&src_file).unwrap();
    let dst_after = fs::read_to_string(&dst_file).unwrap();
    assert!(src_after.contains("main_logic"));
    assert!(!src_after.contains("shared_helper"));
    assert!(dst_after.contains("pub fn shared_helper(x: i32) -> i32"));

    // 3. Whole-file move/rename into a new path
    let renamed_file = dir.path().join("utils").join("math_helpers.rs");
    symedit_cmd()
        .args([
            "move",
            dst_file.to_str().unwrap(),
            renamed_file.to_str().unwrap(),
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"committed\":true"));

    assert!(!dst_file.exists());
    assert!(renamed_file.exists());
    assert!(fs::read_to_string(&renamed_file)
        .unwrap()
        .contains("shared_helper"));
}

#[test]
fn replace_verifies_syntax_and_supports_stdin_and_decorators() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("math.py");
    let original = r#"class Calculator:
    @staticmethod
    def add(a: int, b: int) -> int:
        return a + b

    def sub(self, a: int, b: int) -> int:
        return a - b
"#;
    fs::write(&file, original).unwrap();

    // Invalid Python syntax rejected with exit code 2
    symedit_cmd()
        .args([
            "replace",
            file.to_str().unwrap(),
            "--symbol",
            "Calculator.add",
            "--code",
            "def add(a, b\n        return a + b",
            "--json",
        ])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("\"committed\":false"));

    assert_eq!(fs::read_to_string(&file).unwrap(), original);

    // Valid replacement via --stdin replaces decorator + method cleanly
    symedit_cmd()
        .args([
            "replace",
            file.to_str().unwrap(),
            "--symbol",
            "Calculator.add",
            "--stdin",
            "--json",
        ])
        .write_stdin("@staticmethod\n    def add(a: int, b: int) -> int:\n        return a + b + 1")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"committed\":true"));

    let updated = fs::read_to_string(&file).unwrap();
    assert!(updated.contains("return a + b + 1"));
    assert!(updated.contains("def sub"));
}

#[test]
fn atomic_multi_file_transaction_rolls_back_on_syntax_error() {
    let dir = TempDir::new().unwrap();
    let ts_file = dir.path().join("service.ts");
    let go_file = dir.path().join("server.go");

    let ts_orig = "export const toUpper = (s: string): string => {\n  return s.toUpperCase();\n};\n\nexport function greet(name: string): string {\n  return `hi ${name}`;\n}\n";
    let go_orig = "package main\n\ntype Server struct{}\n\nfunc (s *Server) Start() error {\n\treturn nil\n}\n";

    fs::write(&ts_file, ts_orig).unwrap();
    fs::write(&go_file, go_orig).unwrap();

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

    assert_eq!(fs::read_to_string(&ts_file).unwrap(), ts_orig);
    assert_eq!(fs::read_to_string(&go_file).unwrap(), go_orig);

    let good_tx = dir.path().join("good_tx.json");
    let tx_json = serde_json::json!({
        "edits": [
            {
                "file": ts_file,
                "ops": [
                    { "op": "replace", "symbol": "toUpper", "code": "export const toUpper = (s: string): string => s.trim().toUpperCase();" },
                    { "op": "replace", "symbol": "greet", "code": "export function greet(name: string): string {\n  return `hello ${toUpper(name)}`;\n}" }
                ]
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

    assert!(fs::read_to_string(&ts_file).unwrap().contains("hello ${toUpper(name)}"));
    assert!(fs::read_to_string(&go_file).unwrap().contains("started"));
}

#[test]
fn insert_before_after_delete_ambiguous_errors_search_and_check() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    fs::write(
        &file,
        "pub struct A;\nimpl A { pub fn run(&self) {} }\npub struct B;\nimpl B { pub fn run(&self) {} }\npub fn alpha() -> i32 { 1 }\n",
    )
    .unwrap();

    // Ambiguous short name `run` lists qualified IDs `A::run, B::run`
    symedit_cmd()
        .args(["read", file.to_str().unwrap(), "--symbol", "run"])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("A::run"))
        .stderr(predicate::str::contains("B::run"));

    // Insert before and after alpha
    symedit_cmd()
        .args([
            "insert",
            file.to_str().unwrap(),
            "--before",
            "alpha",
            "--code",
            "pub fn zero() -> i32 { 0 }",
        ])
        .assert()
        .success();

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

    // Search with kind filter
    symedit_cmd()
        .args([
            "search",
            dir.path().to_str().unwrap(),
            "--query",
            "RUN",
            "--kind",
            "method",
            "--json",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"id\":\"A::run\""))
        .stdout(predicate::str::contains("\"id\":\"B::run\""));

    symedit_cmd()
        .args(["delete", file.to_str().unwrap(), "--symbol", "alpha"])
        .assert()
        .success();

    let content = fs::read_to_string(&file).unwrap();
    assert!(!content.contains("alpha"));
    assert!(content.contains("zero"));
    assert!(content.contains("beta"));

    symedit_cmd()
        .args(["check", dir.path().to_str().unwrap()])
        .assert()
        .success()
        .stdout(predicate::str::contains("ok (1 files checked)"));
}

#[test]
fn tsx_and_go_outline_read_and_replace() {
    let dir = TempDir::new().unwrap();
    let tsx = dir.path().join("Button.tsx");
    let go = dir.path().join("store.go");

    fs::write(
        &tsx,
        "export interface ButtonProps { label: string; }\nexport function Button(p: ButtonProps) {\n  return <button>{p.label}</button>;\n}\n",
    )
    .unwrap();
    fs::write(
        &go,
        "package store\n\ntype Store interface {\n\tGet(key string) string\n}\n\ntype MemStore struct{}\n\nfunc (m *MemStore) Get(key string) string {\n\treturn key\n}\n",
    )
    .unwrap();

    symedit_cmd()
        .args(["read", tsx.to_str().unwrap(), "--symbol", "Button"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<button>{p.label}</button>"));

    symedit_cmd()
        .args([
            "replace",
            tsx.to_str().unwrap(),
            "--symbol",
            "Button",
            "--code",
            "export function Button(p: ButtonProps) {\n  return <button className=\"primary\">{p.label}</button>;\n}",
        ])
        .assert()
        .success();
    assert!(fs::read_to_string(&tsx).unwrap().contains("className=\"primary\""));

    symedit_cmd()
        .args(["read", go.to_str().unwrap(), "--symbol", "MemStore.Get"])
        .assert()
        .success()
        .stdout(predicate::str::contains("return key"));
}

#[test]
fn check_detects_syntax_errors_with_exit_code_2() {
    let dir = TempDir::new().unwrap();
    let broken = dir.path().join("broken.rs");
    fs::write(&broken, "pub fn oops( {\n    1 +\n}\n").unwrap();

    symedit_cmd()
        .args(["check", broken.to_str().unwrap(), "--no-cache", "--json"])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("\"ok\":false"));
}

#[test]
fn mixed_line_and_symbol_ops_in_single_transaction() {
    let dir = TempDir::new().unwrap();
    let f = dir.path().join("mod.rs");
    fs::write(
        &f,
        "use std::fmt;\n\npub fn first() -> i32 {\n    1\n}\n\npub fn second() -> i32 {\n    2\n}\n",
    )
    .unwrap();

    let tx_path = dir.path().join("tx.json");
    let tx = serde_json::json!({
        "edits": [{
            "file": f,
            "ops": [
                { "op": "replace_lines", "start_line": 1, "end_line": 1, "code": "use std::collections::HashMap;" },
                { "op": "replace", "symbol": "second", "code": "pub fn second() -> i32 {\n    20\n}" },
                { "op": "insert_after", "symbol": "second", "code": "pub fn third() -> i32 {\n    30\n}" }
            ]
        }]
    });
    fs::write(&tx_path, serde_json::to_string(&tx).unwrap()).unwrap();

    symedit_cmd()
        .args(["apply", "--tx", tx_path.to_str().unwrap(), "--json"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"committed\":true"));

    let res = fs::read_to_string(&f).unwrap();
    assert!(res.contains("HashMap"));
    assert!(res.contains("20"));
    assert!(res.contains("pub fn third()"));
}

#[test]
fn move_symbol_rejects_broken_destination_without_touching_source() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("src.rs");
    let dst = dir.path().join("dst.rs");
    let src_orig = "pub fn valid_fn() -> i32 { 7 }\n";
    let dst_broken = "pub fn broken_existing( { }\n";
    fs::write(&src, src_orig).unwrap();
    fs::write(&dst, dst_broken).unwrap();

    symedit_cmd()
        .args([
            "move",
            src.to_str().unwrap(),
            dst.to_str().unwrap(),
            "--symbol",
            "valid_fn",
            "--json",
        ])
        .assert()
        .code(2)
        .stdout(predicate::str::contains("\"committed\":false"));

    assert_eq!(fs::read_to_string(&src).unwrap(), src_orig);
    assert_eq!(fs::read_to_string(&dst).unwrap(), dst_broken);
}
