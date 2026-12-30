use super::*;
use std::fs;
use tempfile::{TempDir, tempdir};

const DOUBLE: &str = "pub fn double(n: u8) -> u8 { n + n }\n";
// One entry from cargo mutants --list --json --no-config on DOUBLE.
const LIST: &[u8] = br#"[{
  "diff": "--- src/lib.rs\n+++ replace + with - in double\n@@ -1 +1 @@\n-pub fn double(n: u8) -> u8 { n + n }\n+pub fn double(n: u8) -> u8 { n - /* ~ changed by cargo-mutants ~ */ n }\n",
  "file": "src/lib.rs",
  "function": {
    "function_name": "double", "return_type": "-> u8",
    "span": {"end":{"column":37,"line":1},"start":{"column":1,"line":1}}
  },
  "genre": "BinaryOperator",
  "name": "src/lib.rs:1:32: replace + with - in double",
  "package": "sample",
  "replacement": "-",
  "span": {"end":{"column":33,"line":1},"start":{"column":32,"line":1}}
}]"#;

fn project(text: &str) -> TempDir {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(dir.path().join("src/lib.rs"), text).unwrap();
    dir
}

#[test]
fn changes_only_the_selected_operator_in_the_exact_original() {
    let dir = project(DOUBLE);
    let result = discover(dir.path(), LIST).unwrap();
    assert!(result.skipped.is_empty(), "{:?}", result.skipped);
    let [mutation] = result.mutants.as_slice() else {
        panic!("expected one mutation")
    };
    assert_eq!(mutation.function.as_deref(), Some("double"));
    assert_eq!((mutation.line, mutation.column), (1, 32));
    assert_eq!(mutation.original, "+");
    assert_eq!(
        mutation.apply(DOUBLE).unwrap(),
        "pub fn double(n: u8) -> u8 { n - n }\n"
    );
    assert!(mutation.apply(&DOUBLE.replace('+', "*")).is_err());
    assert!(mutation.apply(&format!("{DOUBLE}// modified\n")).is_err());
    assert_eq!(
        fs::read_to_string(dir.path().join("src/lib.rs")).unwrap(),
        DOUBLE
    );
    assert_eq!(json!(mutation).as_object().unwrap().len(), 10);
}

// Mark the declaration with ^ and the proposed edit with ~. Count source
// characters independently of the Rust parser, including multibyte scalars.
fn proposal(marked: &str, genre: &str, replacement: &str) -> (String, Value) {
    let (prefix, rest) = marked.split_once('^').unwrap();
    let (function, suffix) = rest.split_once('^').unwrap();
    let (left, rest) = function.split_once('~').unwrap();
    let (old, right) = rest.split_once('~').unwrap();
    let text = format!("{prefix}{left}{old}{right}{suffix}");
    let at = |i: usize| {
        let mut lines = text[..i].split('\n');
        let column = lines.next_back().unwrap().chars().count() + 1;
        (lines.count() + 1, column)
    };
    let position = |i| {
        let (line, column) = at(i);
        json!({"line": line, "column": column})
    };
    let start = prefix.len() + left.len();
    let end = start + old.len();
    let (line, column) = at(start);
    let label = match genre {
        "FnValue" => format!("replace double -> u8 with {replacement}"),
        "UnaryOperator" => format!("delete {old} in double"),
        "MatchArm" => "delete match arm 0 in double".into(),
        "MatchArmGuard" => format!("replace match guard {old} with {replacement} in double"),
        "StructField" => "delete field x from struct S expression in double".into(),
        _ => format!("replace {old} with {replacement} in double"),
    };
    let mut row: Value = serde_json::from_slice::<Vec<Value>>(LIST)
        .unwrap()
        .remove(0);
    row["span"] = json!({"start": position(start), "end": position(end)});
    row["function"]["span"] = json!({
        "start": position(prefix.len()), "end": position(text.len() - suffix.len())
    });
    row["genre"] = json!(genre);
    row["replacement"] = json!(replacement);
    row["name"] = json!(format!("src/lib.rs:{line}:{column}: {label}"));
    let finish = at(end).0;
    let before = text[..start].rsplit('\n').next().unwrap();
    let after = text[end..].lines().next().unwrap();
    let count = if finish == line {
        String::new()
    } else {
        format!(",{}", finish - line + 1)
    };
    let mut diff = format!("--- src/lib.rs\n+++ {label}\n@@ -{line}{count} +{line} @@\n");
    for removed in text.lines().take(finish).skip(line - 1) {
        diff.push_str(&format!("-{removed}\n"));
    }
    diff.push_str(&format!(
        "+{before}{replacement} /* ~ changed by cargo-mutants ~ */{after}\n"
    ));
    row["diff"] = json!(diff);
    (text, row)
}

fn check(dir: &TempDir, rows: &[Value]) -> Discovery {
    discover(dir.path(), &serde_json::to_vec(rows).unwrap()).unwrap()
}

fn one(marked: &str, genre: &str, replacement: &str) -> Mutation {
    let (text, row) = proposal(marked, genre, replacement);
    let dir = project(&text);
    let mut result = check(&dir, &[row]);
    assert!(result.skipped.is_empty(), "{:?}", result.skipped);
    let mutation = result.mutants.pop().unwrap();
    let start = marked.find('~').unwrap() - 1;
    let suffix = marked.rsplit_once('~').unwrap().1.replace('^', "");
    let expected = format!("{}{replacement}{suffix}", &text[..start]);
    assert_eq!(mutation.apply(&text).unwrap(), expected);
    mutation
}

fn excluded(dir: &TempDir, row: Value) -> String {
    let result = check(dir, std::slice::from_ref(&row));
    assert!(result.mutants.is_empty());
    assert_eq!(result.skipped.len(), 1);
    let skipped = &result.skipped[0];
    assert_eq!(skipped["file"], row["file"]);
    assert_eq!(skipped["line"], row["span"]["start"]["line"]);
    let reason = skipped["reason"].as_str().unwrap();
    assert!(!reason.is_empty());
    reason.into()
}

#[test]
fn uses_character_columns_and_preserves_line_endings() {
    let marked = "\u{feff}^pub fn double(n: u8) -> u8 {\n\tlet 값 = \"🦀\"; n ~+~ n\n}^\n";
    let lf = one(marked, "BinaryOperator", "-");
    let crlf = one(&marked.replace('\n', "\r\n"), "BinaryOperator", "-");
    assert_eq!(lf.column, 17);
    assert_eq!(lf.id, crlf.id);
    let marked = "^pub fn double(n: u8) -> u8 {\r\n    ~let 값 = n;\r\n    값 + n~\r\n}^\r\n";
    assert_eq!(
        one(marked, "FnValue", "0").original,
        "let 값 = n;\r\n    값 + n"
    );
}

#[test]
fn identity_tracks_implementation_contract_and_relative_site() {
    let marked = "pub fn other() {}\n^#[hax_lib::requires(n < 85)]\npub fn double(n: u8) -> u8 { n ~+~ n + n }^\n";
    let before = one(marked, "BinaryOperator", "-");
    let tests = "#[rustfmt::skip]\n#[test]\nfn verificable_generalized_value() { assert_eq!(double(1), 3); }\n";
    let shifted = one(
        &marked.replacen('^', &format!("{tests}^"), 1),
        "BinaryOperator",
        "-",
    );
    assert_ne!(before.line, shifted.line);
    assert_eq!(before.id, shifted.id);
    for changed in [
        marked.replace("85", "84"),
        marked.replace("+ n }", "+ 1 }"),
        marked.replace("n ~+~ n + n", "n + n ~+~ n"),
    ] {
        assert_ne!(before.id, one(&changed, "BinaryOperator", "-").id);
    }
    assert_ne!(before.id, one(marked, "BinaryOperator", "*").id);
}

#[test]
fn accepts_exact_ranges_for_the_supported_mutation_kinds() {
    for (body, genre, replacement) in [
        ("~n + n~", "FnValue", "1"),
        ("n ~+~ n", "BinaryOperator", "*"),
        ("~!~n", "UnaryOperator", ""),
        ("match n { ~0 => 1,~ _ => n }", "MatchArm", ""),
        (
            "match n { _ if ~n > 1~ => 1, _ => 0 }",
            "MatchArmGuard",
            "false",
        ),
        ("S { ~x: n,~ ..S::default() }.x", "StructField", ""),
    ] {
        let source = format!(
            "#[derive(Default)] struct S {{ x: u8, y: u8 }}\n^pub fn double(n: u8) -> u8 {{ {body} }}^\n"
        );
        one(&source, genre, replacement);
    }
}

#[test]
fn excludes_tests_contracts_comments_macros_and_generated_registrations() {
    let f = "pub fn double(n: u8) -> u8 { n ~+~ n }";
    for source in [
        format!("^#[test]\n{f}^"),
        format!("^#[tokio::test]\n{f}^"),
        format!("^#[cfg_attr(test, test)]\n{f}^"),
        format!("#![cfg(test)]\n^{f}^"),
        format!("#[cfg(any(test, debug_assertions))]\nmod helpers {{ ^{f}^ }}"),
        format!("// Generated by cargo verificable init (registration format 1).\n^{f}^"),
        "^#[hax_lib::requires(n ~+~ 1 < 255)] pub fn double(n: u8) -> u8 { n + n }^".into(),
        "^pub fn double(n: u8) -> u8 { /* ~+~ */ n + n }^".into(),
        "^pub fn double(n: u8) -> u8 { assert!(n ~+~ n < 255); n }^".into(),
        "^pub fn double(n: u8) -> u8 { #[cfg(test)] let _ = n ~+~ n; n }^".into(),
        "^pub fn double(n: u8) -> u8 { fn nested(n: u8) -> u8 { n ~+~ n } n }^".into(),
    ] {
        let (text, row) = proposal(&source, "BinaryOperator", "-");
        excluded(&project(&text), row);
    }

    for body in [
        "let m = n; /* keep */ n + m",
        "assert!(n < 128); n + n",
        "verificable::requires!(n < 128); n + n",
        "#[cfg(test)] fn verify() {} n + n",
    ] {
        let (text, row) = proposal(
            &format!("^pub fn double(n: u8) -> u8 {{ ~{body}~ }}^"),
            "FnValue",
            "0",
        );
        excluded(&project(&text), row);
    }
    one(
        "^pub fn double(n: u8) -> u8 { assert!(n < 128); n ~+~ n }^",
        "BinaryOperator",
        "-",
    );
}

fn record(path: &str) -> Value {
    let mut row = serde_json::from_slice::<Vec<Value>>(LIST)
        .unwrap()
        .remove(0);
    for field in ["file", "name", "diff"] {
        row[field] = json!(row[field].as_str().unwrap().replace("src/lib.rs", path));
    }
    row
}

#[test]
fn rejects_malformed_duplicate_and_oversized_lists() {
    let dir = project(DOUBLE);
    for raw in [b"{}".as_slice(), b"null", b"[{}]", b"[", b"\xff"] {
        assert!(discover(dir.path(), raw).is_err());
    }
    let item = record("src/lib.rs");
    let duplicate = serde_json::to_vec(&[&item, &item]).unwrap();
    assert!(
        discover(dir.path(), &duplicate)
            .unwrap_err()
            .contains("duplicate")
    );
    let duplicate_key =
        String::from_utf8_lossy(LIST).replace("\"file\":", "\"file\":\"x.rs\", \"file\":");
    assert!(discover(dir.path(), duplicate_key.as_bytes()).is_err());
    for path in [
        "../lib.rs",
        "/src/lib.rs",
        "src//lib.rs",
        "src/./lib.rs",
        "C:/src/lib.rs",
        "src\\lib.rs",
        "src/lib.txt",
    ] {
        let raw = serde_json::to_vec(&[record(path)]).unwrap();
        assert!(discover(dir.path(), &raw).is_err(), "{path}");
    }
    let mut item = item;
    item["span"]["start"]["column"] = json!(0);
    assert!(discover(dir.path(), &serde_json::to_vec(&[item]).unwrap()).is_err());
    let err = discover(dir.path(), &vec![0; MAX_LIST + 1]).unwrap_err();
    assert!(err.contains("--file") && err.contains("--package"));
}

#[test]
fn rejects_inconsistent_or_unsupported_mutations_without_editing() {
    let dir = project(DOUBLE);
    for (field, value) in [
        ("genre", json!("Text")),
        ("replacement", json!("||")),
        ("name", json!("unrelated")),
        ("package", json!("other")),
        (
            "diff",
            json!("--- src/lib.rs\n+++ replace + with - in double\n@@ -1 +1 @@\n-old\n+new\n"),
        ),
        ("function", Value::Null),
    ] {
        let mut row = record("src/lib.rs");
        row[field] = value;
        excluded(&dir, row);
    }
    let mut row = record("src/lib.rs");
    row["function"]["span"]["end"]["column"] = json!(36);
    excluded(&dir, row);
    let mut row = record("src/lib.rs");
    row["span"]["end"]["column"] = json!(34);
    excluded(&dir, row);
    let mut row = record("src/lib.rs");
    row["function"]["function_name"] = json!("other");
    excluded(&dir, row);
    for replacement in ["std::process::exit(1)", "0; panic!()", "Some({ loop {} })"] {
        let (text, row) = proposal(
            "^pub fn double(n: u8) -> u8 { ~n + n~ }^",
            "FnValue",
            replacement,
        );
        assert!(excluded(&project(&text), row).contains("replacement"));
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("src/lib.rs")).unwrap(),
        DOUBLE
    );
    let stale = project(&DOUBLE.replace("n + n", "n + 1"));
    assert!(excluded(&stale, record("src/lib.rs")).contains("diff"));
}

#[test]
fn requires_a_regular_rust_file_with_a_production_module_path() {
    let dir = project("#[cfg(test)] mod hidden;\nmod production;\n");
    let src = dir.path().join("src");
    fs::create_dir_all(src.join("bin/work")).unwrap();
    fs::write(src.join("bin/utility.rs"), "mod work;\nfn main() {}\n").unwrap();
    for file in [
        "src/production.rs",
        "src/bin/work/mod.rs",
        "src/hidden.rs",
        "src/orphan.rs",
    ] {
        fs::write(dir.path().join(file), DOUBLE).unwrap();
    }
    fs::create_dir(src.join("directory.rs")).unwrap();
    let result = check(
        &dir,
        &[record("src/bin/work/mod.rs"), record("src/production.rs")],
    );
    assert_eq!(result.mutants.len(), 2, "{:?}", result.skipped);
    for path in [
        "tests/example.rs",
        "src/hidden.rs",
        "src/orphan.rs",
        "src/directory.rs",
        "src/missing.rs",
    ] {
        excluded(&dir, record(path));
    }
    fs::write(src.join("lib.rs"), " ".repeat(2 * 1024 * 1024 + 1)).unwrap();
    assert!(excluded(&dir, record("src/lib.rs")).contains("limit"));
}

#[cfg(unix)]
#[test]
fn excludes_file_links_and_directory_links() {
    use std::os::unix::fs::symlink;
    let other = project(DOUBLE);
    let dir = project("mod linked;\nmod linked_dir;\nmod hard;\n");
    let src = dir.path().join("src");
    let file = other.path().join("src/lib.rs");
    symlink(&file, src.join("linked.rs")).unwrap();
    symlink(other.path().join("src"), src.join("linked_dir")).unwrap();
    fs::hard_link(file, src.join("hard.rs")).unwrap();
    for path in ["src/linked.rs", "src/linked_dir/lib.rs", "src/hard.rs"] {
        assert!(excluded(&dir, record(path)).contains("link"));
    }
}

#[test]
fn rejects_a_diff_or_label_for_another_site() {
    let dir = project(DOUBLE);
    for (old, new) in [
        ("@@ -1 +1 @@", "@@ -2 +2 @@"),
        ("replace + with - in double", "replace + with * in double"),
        ("double", "dou ble"),
    ] {
        let mut row = record("src/lib.rs");
        for field in ["name", "diff"] {
            let s = row[field].as_str().unwrap();
            row[field] = json!(s.replacen(old, new, 1));
        }
        if old == "double" {
            row["function"]["function_name"] = json!(new);
        }
        excluded(&dir, row);
    }
}
