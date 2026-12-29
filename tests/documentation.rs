//! The README, the skill and the program must describe the same behavior.
use std::process::Command;
use verificable::testing::{Class, Kind, Status, Tester};

const README: &str = include_str!("../README.md");
const SKILL: &str = include_str!("../skills/verificable/SKILL.md");
const HEADING: &str = "## Test code that Lean cannot check";

fn printed(flag: &str) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .args(["verificable", flag])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

fn section(text: &str) -> &str {
    let section = text.split_once(HEADING).expect("the section").1;
    section.split("\n## ").next().unwrap()
}

/// The first fenced block in this language.
fn block<'a>(text: &'a str, language: &str) -> &'a str {
    let start = text
        .split_once(&format!("```{language}\n"))
        .expect(language)
        .1;
    start.split_once("```").unwrap().0
}

fn row<'a>(text: &'a str, first: &str) -> &'a str {
    let start = format!("| {first} |");
    text.lines()
        .find(|line| line.starts_with(&start))
        .unwrap_or_else(|| panic!("no table row for {first}"))
}

#[test]
fn the_exported_skill_is_the_file_in_the_repository() {
    assert_eq!(printed("--print-skill"), SKILL);
}

#[test]
fn omitting_the_path_tests_the_project_as_both_documents_say() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("Cargo.toml"),
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    let source = directory.path().join("src");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("lib.rs"), "mod part;\n").unwrap();
    std::fs::write(source.join("part.rs"), "pub fn part(x: i8) -> i8 { x }\n").unwrap();
    let test = |paths: &[&str], code| {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["verificable", "test"])
            .args(paths)
            .current_dir(directory.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{paths:?}: {output:?}");
        String::from_utf8([output.stdout, output.stderr].concat()).unwrap()
    };
    let project = test(&[], 6);
    assert!(project.contains("src/part.rs"), "{project}");
    assert!(project.contains("tested part "), "{project}");
    assert!(project.contains("edition=2021"), "{project}");
    assert!(project.contains("scope=project"), "{project}");
    assert!(!project.contains("unsupported mod part"), "{project}");
    assert!(test(&["src/lib.rs", "src/part.rs"], 2).contains("usage: cargo verificable test"));
    assert!(test(&["src"], 2).contains("cannot read"));
    let root = test(&["src/lib.rs"], 2);
    assert!(root.contains("unsupported mod part"), "{root}");
    assert!(!root.contains("part.rs"), "{root}");
    for text in [README, SKILL] {
        assert!(section(text).contains("\ncargo verificable test\n"));
        assert!(section(text).contains("`mod part;`"));
        assert!(section(text).contains("`scope`"));
        assert!(!section(text).contains("find src -name"));
    }
    let help = printed("--help");
    assert!(
        help.lines()
            .any(|line| line.starts_with("cargo verificable test ") && line.ends_with("[FILE.rs]"))
    );
    for flag in ["--edition", "--function", "--keep", "--replay"] {
        assert!(
            help.lines()
                .any(|line| line.contains(flag) && line.contains("require a file"))
        );
    }
}

#[test]
fn both_documents_list_the_required_methods_of_every_class() {
    for class in Class::ALL {
        for text in [section(README), section(SKILL)] {
            let name = format!("`{class}`");
            let methods: Vec<_> = class.methods().iter().map(|m| format!("`{m}`")).collect();
            let expected = format!("| {} |", methods.join(", "));
            assert!(
                row(text, &name).ends_with(&expected),
                "{class} needs {expected}"
            );
        }
    }
}

#[test]
fn both_documents_and_the_help_explain_every_exit_code() {
    let help = printed("--help");
    let codes = help
        .split_once("Exit codes: ")
        .unwrap()
        .1
        .replace('\n', " ");
    for code in ["0", "1", "2", "3", "4", "5", "6", "7", "8", "124"] {
        assert!(
            codes
                .split(", ")
                .any(|c| c.starts_with(&format!("{code} "))),
            "{code} in {codes}"
        );
        row(README, code);
        assert!(SKILL.contains(&format!("**{code}**")), "{code}");
    }
}

#[test]
fn the_readme_explains_every_kind_of_failure() {
    for kind in Kind::ALL {
        assert!(section(README).contains(&format!("- `{kind}`: ")), "{kind}");
    }
}

#[test]
fn the_readme_examples_print_the_documented_results() {
    let text = section(README);
    let report = Tester::default().test(block(text, "rust"), None).unwrap();
    assert_eq!(report.text("insert.rs"), block(text, "text"));
    assert_eq!(report.exit_code(), 6);

    let text = text
        .split_once("### Test an async function")
        .expect("the example")
        .1;
    let source = block(text, "rust");
    let name = Some("Bank::transfer");
    let report = Tester::default().test(source, name).unwrap();
    assert_eq!(report.text("bank.rs"), block(text, "text"));
    assert_eq!(report.exit_code(), 7);
    // The text also says how to fix it.
    let second = "        *self.to.lock().await += amount;\n";
    let both = source.replace(second, "        *to += amount;\n").replace(
        "        if *from",
        "        let mut to = self.to.lock().await;\n        if *from",
    );
    assert_ne!(both, source);
    let report = Tester::default().test(&both, name).unwrap();
    assert_eq!(report.exit_code(), 6, "{}", report.text("bank.rs"));
}

/// The plan runs nothing, so it shows what the analysis accepts.
#[test]
fn both_documents_name_what_async_tests_replace_and_refuse() {
    let supported = |code: &str| {
        let source = format!("pub async fn f(x: &std::sync::atomic::AtomicU8) {{ {code} }}");
        let report = Tester::default().plan(&source, None).unwrap();
        report.targets[0].status != Status::Unsupported
    };
    for (names, code) in [
        ("`Mutex`", "std::sync::Mutex::new(1);"),
        ("`RwLock`", "std::sync::RwLock::new(1);"),
        ("`Condvar`", "std::sync::Condvar::new();"),
        ("`atomic`", "std::sync::atomic::AtomicBool::new(true);"),
        ("`tokio::sync::Mutex`", "tokio::sync::Mutex::new(1);"),
        (
            "`tokio::task::yield_now`",
            "tokio::task::yield_now().await;",
        ),
    ] {
        assert!(supported(code), "{names}");
        for text in [section(README), section(SKILL)] {
            assert!(text.contains(names), "{names}");
        }
    }
    for (names, code) in [
        ("`mpsc`", "std::sync::mpsc::channel::<u8>();"),
        ("`Barrier`", "std::sync::Barrier::new(1);"),
        ("`OnceLock`", "std::sync::OnceLock::<u8>::new();"),
        ("`std::thread`", "std::thread::yield_now();"),
        ("`thread_local!`", "thread_local! { static A: u8 = 0; }"),
        ("`tokio::select!`", "tokio::select! { _ = g() => {} }"),
    ] {
        assert!(!supported(code), "{names}");
        for text in [section(README), section(SKILL)] {
            assert!(text.contains(names), "{names}");
        }
    }
}
