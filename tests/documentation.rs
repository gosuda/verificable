//! The README, the skill and the program must describe the same behavior.
use std::process::Command;
use verificable::testing::{Class, Kind, Tester};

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
fn both_documents_list_the_required_methods_of_every_class() {
    for class in Class::ALL {
        for text in [section(README), section(SKILL)] {
            let name = format!("`{class}`");
            let Some(methods) = class.methods() else {
                assert!(
                    !text.contains(&format!("| {name} |")),
                    "{class} is not implemented"
                );
                continue;
            };
            let methods: Vec<_> = methods.iter().map(|m| format!("`{m}`")).collect();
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
fn the_readme_example_prints_the_documented_result() {
    let text = section(README);
    let report = Tester::default().test(block(text, "rust"), None).unwrap();
    assert_eq!(report.text("insert.rs"), block(text, "text"));
    assert_eq!(report.exit_code(), 6);
}
