//! The README, the skill and the program must describe the same behavior.
use std::process::Command;
use verificable::testing::{Class, Kind, Method, MethodStatus, Status, Tester};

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

fn rust_example(heading: &str) -> &'static str {
    let example = section(README).split_once(heading).unwrap().1;
    let code = example.split_once("~~~rust\n").unwrap().1;
    code.split_once("~~~").unwrap().0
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
fn both_guides_select_the_rust_edition_for_proofs_and_rechecks() {
    for text in [README, SKILL] {
        for example in [
            "cargo verificable --edition 2021 packet.rs",
            "cargo verificable test --edition 2021 --prove packet.rs",
            "--recheck --edition 2021",
            "recheck.edition",
        ] {
            assert!(text.contains(example), "missing {example}");
        }
    }
}

#[test]
fn both_guides_offer_separate_preview_and_write_prompts() {
    fn prompts(text: &str) -> Vec<&str> {
        text.split("```text\n")
            .filter(|block| block.starts_with("$verificable generalize "))
            .map(|block| block.split_once("\n```").unwrap().0)
            .collect()
    }

    let examples = prompts(README);
    assert_eq!(examples, prompts(SKILL));
    let [preview, write] = examples.as_slice() else {
        panic!("expected a generalize preview and a separate request to add tests");
    };
    assert!(preview.contains("cargo verificable generalize --json"));
    for guide in [README, SKILL] {
        for field in [
            "summary.actions.convert",
            "summary.applied",
            "summary.validated_tests",
            "targets[].tests[].proposal_sha256",
            "changed_files",
            "rerun",
        ] {
            assert!(guide.contains(field), "missing generalize field {field}");
        }
    }
    assert!(preview.contains("default members"));
    assert!(preview.contains("proposal_sha256") && write.contains("proposal_sha256"));
    assert!(preview.contains("suggest") && preview.contains("hold"));
    assert!(!preview.contains("--write") && !preview.contains("--replace"));
    assert!(write.contains("cargo verificable generalize --all-tests --write"));
    assert!(!write.contains("--replace"));
    assert!(write.contains("cargo test -- --show-output"));
    assert!(write.contains("no property tests ran"));
}

#[test]
fn both_guides_show_mutation_and_fault_experiments_with_their_limits() {
    let intro = README
        .split_once("Review the LLM's [Rust contract]")
        .unwrap()
        .1
        .split_once("\n\n")
        .unwrap()
        .0;
    let summary = README.split_once("## Why Verificable?").unwrap().0;
    for title in ["Mutation testing", "Fault injection"] {
        let anchor = title.to_ascii_lowercase().replace(' ', "-");
        assert!(intro.contains(&format!("[{title}](#{anchor})")));
        let bullet = summary.split_once(&format!("- **{title} ")).unwrap().1;
        let bullet = bullet
            .split_once("\n\n")
            .unwrap()
            .0
            .split("\n- ")
            .next()
            .unwrap();
        assert!(bullet.contains(&format!("](#{anchor})")));
        for guide in [README, SKILL] {
            let heading = format!("## {title}");
            assert!(guide.lines().any(|line| line == heading));
        }
    }
    for prefix in [
        "$verificable Preview cargo verificable init --automation",
        "$verificable Find gaps",
        "$verificable Check refund retries",
    ] {
        let prompt = README
            .split("```text\n")
            .find(|block| block.starts_with(prefix))
            .unwrap()
            .split_once("\n```")
            .unwrap()
            .0;
        assert!(SKILL.contains(prompt));
    }
    let help = printed("--help");
    for guide in [README, SKILL] {
        for part in [
            "cargo install cargo-mutants --version '=27.1.0' --locked",
            "cargo verificable mutate --list --file src/lib.rs",
            "cargo verificable mutate --lib --suggest --json",
            "cargo verificable fault --list --file src/lib.rs --json",
            "cargo verificable init --automation",
            "cargo verificable test --pbt --function NAME FILE.rs",
            "comparison.newly_caught",
            "unproven",
            "cargo run --locked --features tokio --example fault_refund",
            "Action::Fail",
            "Action::PartialWrite(n)",
            "Action::LoseResponse",
            "plan.sim_injector()",
            "finish()",
            "--dst-replay",
        ] {
            assert!(guide.contains(part), "missing {part}");
        }
    }
    for part in [
        "cargo verificable mutate",
        "--compare",
        "--pbt",
        "testing::fault",
    ] {
        assert!(help.contains(part), "missing {part}");
    }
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
fn independent_refund_examples_expose_two_implementations_allowed_by_a_weak_contract() {
    let section = README
        .split_once("### Can a wrong refund pass verification?")
        .unwrap()
        .1;
    let source = block(section, "rust");
    let strengthened = section
        .split_once("Replace each postcondition with\n`")
        .unwrap()
        .1
        .split_once('`')
        .unwrap()
        .0;
    let precise = source.replace("#[hax_lib::ensures(|r| r <= paid)]", strengthened);
    let tester = Tester::default();
    for function in ["refund_zero", "refund_full"] {
        let weak = tester.sample(source, function).unwrap();
        assert_eq!(weak.exit_code(), 6, "{}", weak.text("weak.rs"));
        let strong = tester.sample(&precise, function).unwrap();
        assert_eq!(strong.exit_code(), 7, "{}", strong.text("precise.rs"));
        let failure = strong.targets[0].failure.as_ref().unwrap();
        assert!(failure.reproduced);
        assert_eq!(failure.kind, Kind::EnsuresViolated);
        let input = |name| {
            failure
                .input
                .iter()
                .find(|(key, _)| key == name)
                .unwrap()
                .1
                .parse::<u64>()
                .unwrap()
        };
        let result = failure.result.as_ref().unwrap().parse::<u64>().unwrap();
        assert_ne!(result, input("paid").min(input("requested")));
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
    ] {
        assert!(!supported(code), "{names}");
        for text in [section(README), section(SKILL)] {
            assert!(text.contains(names), "{names}");
        }
    }
}

#[test]
fn the_tokio_select_example_checks_both_inputs_without_claiming_a_schedule() {
    let source = rust_example("### Test a Tokio function");
    assert!(source.contains("tokio::select!"));
    let report = Tester::default().test(source, None).unwrap();
    assert_eq!(report.exit_code(), 6, "{}", report.text("echo.rs"));
    let target = &report.targets[0];
    assert_eq!(target.name, "echo");
    assert_eq!(target.property, "contracts");
    assert_eq!(target.required(), [Method::Pbt]);
    let method = |name| target.methods.iter().find(|m| m.method == name).unwrap();
    let pbt = method(Method::Pbt);
    assert_eq!(pbt.status, MethodStatus::Passed);
    assert_eq!(pbt.inputs, 2);
    assert!(pbt.exhaustive);
    for name in [Method::Schedules, Method::Cancellation] {
        let skipped = method(name);
        assert_eq!(skipped.status, MethodStatus::NotApplicable);
        assert_eq!(skipped.inputs, 0);
        assert!(skipped.reason.is_some());
    }

    // An accepted macro cannot hide an operation excluded from a file test.
    let reads_file = source.replace(
        "a = async { x } => a",
        r#"a = tokio::fs::read("x") => a.is_ok()"#,
    );
    let plan = Tester::default().plan(&reads_file, None).unwrap();
    let rejected = &plan.targets[0];
    assert_eq!(rejected.status, Status::Unsupported);
    assert!(rejected.reason.as_ref().unwrap().contains("tokio::fs"));
    for text in [README, SKILL] {
        for name in ["`tokio::select!`", "`input_only`", "`controlled_path`"] {
            assert!(text.contains(name), "{name}");
        }
    }
}

#[test]
fn the_generic_example_only_tests_the_selected_instantiation() {
    let source = rust_example("### Test a concrete generic function");
    let tester = Tester {
        prove: true,
        ..Tester::default()
    };
    let report = tester.test(source, Some("id::<u8>")).unwrap();
    assert_eq!(report.exit_code(), 6, "{}", report.text("id.rs"));
    let target = &report.targets[0];
    assert_eq!(target.name, "id::<u8>");
    assert_eq!(target.property, "contracts");
    assert_eq!(target.required(), [Method::Pbt]);
    assert_eq!(target.methods[0].inputs, 256);
    assert!(target.methods[0].exhaustive);
    for text in [README, SKILL, &printed("--help")] {
        assert!(text.contains("test --function 'id::<u8>' id.rs"));
    }
}
