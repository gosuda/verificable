//! Run the generated tests against real source edits without installing proof tools.
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TEST: &str = "tests/verificable.rs";
const PACKET: &str = include_str!("../cases/packet.rs");
const ACCOUNT: &str = include_str!("../cases/account.rs");
const PLAIN: &str = "pub fn pick(x: u8) -> u8 { x }";
const SINGLE: &str = "#[hax_lib::requires(x < 255)]\n#[hax_lib::ensures(|r| r > x)]\n\
                      pub fn bump(x: u8) -> u8 { x + 1 }";
const EXTRAS: &str = "use other::A;\nfn parse(s: &str) -> usize { s.len() }";
const HEADER: &str = "registered contract or signature changed";
const EXCLUSIONS: &str = "registered production exclusions changed";
// Reaching this error means the registration accepted the input and tried
// to prove it. Keep cargo-hax off PATH and out of CARGO_HOME/bin.
const PROOF: &str = if cfg!(windows) {
    "WSL"
} else {
    "Launch { stage: \"hax\""
};

fn init(root: &Path, file: &str, function: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.current_dir(root).args(["verificable", "init"]);
    if let Some(name) = function {
        cmd.args(["--function", name]);
    }
    cmd.arg(file).output().unwrap()
}

fn cargo_test(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO"));
    cmd.current_dir(root)
        .args(["test", "--offline"])
        .env("CARGO_TARGET_DIR", root.join("target"))
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .env("CARGO_PROFILE_TEST_DEBUG", "0")
        .env("CARGO_INCREMENTAL", "0");
    cmd
}

// Compile the actual generated files together, once. Each executable reads
// a separate standalone source so cargo need not compile the hax attributes.
fn compile(root: &Path, registrations: &[(&str, &str, Option<&str>)]) -> HashMap<String, PathBuf> {
    let member = root.join("rust2021");
    for (package, edition, workspace) in [
        (root, "2024", "[workspace]\nmembers=['rust2021']\n"),
        (member.as_path(), "2021", ""),
    ] {
        fs::create_dir_all(package.join("src")).unwrap();
        fs::write(package.join("src/lib.rs"), "").unwrap();
        fs::write(
            package.join("Cargo.toml"),
            format!(
                "[package]\nname='consumer{edition}'\nversion='0.1.0'\nedition='{edition}'\n\
                 {workspace}[dev-dependencies]\nverificable={{path={:?}}}\n",
                env!("CARGO_MANIFEST_DIR")
            ),
        )
        .unwrap();
    }
    for &(name, source, function) in registrations {
        let root = if name == "rust2021" { &member } else { root };
        let file = format!("{name}.rs");
        fs::write(root.join(&file), source).unwrap();
        let out = init(root, &file, function);
        assert!(out.status.success(), "{out:?}");
        let instructions = String::from_utf8_lossy(&out.stdout);
        assert!(instructions.contains("Preview any header edits"));
        assert!(instructions.contains("cargo verificable update-reduced"));
        if name != "verificable" {
            fs::rename(root.join(TEST), root.join("tests").join(file)).unwrap();
        }
    }
    let build = cargo_test(root)
        .args([
            "--workspace",
            "--tests",
            "--no-run",
            "--message-format=json-render-diagnostics",
        ])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    build
        .stdout
        .split(|&c| c == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|a| a["target"]["kind"][0] == "test")
        .filter_map(|a| {
            Some((
                a["target"]["name"].as_str()?.into(),
                a["executable"].as_str()?.into(),
            ))
        })
        .collect()
}

#[test]
fn registered_contracts_signatures_and_exclusions_are_checked_before_proving() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let partial = format!("{PLAIN}\n{EXTRAS}");
    let braces = "\u{feff}// 🦀\r\n/// \"quoted\" { \r\n#[hax_lib::ensures(|r| { r == x })]\r\n\
                  pub fn pick(x: u8) -> u8 /* { */ { x }";
    let registrations = [
        ("single", SINGLE, None),
        ("packet", PACKET, None),
        ("account", ACCOUNT, Some("Account::set")),
        ("partial", &partial, None),
        ("braces", braces, None),
        ("rust2021", SINGLE, None),
        ("verificable", PLAIN, None),
    ];
    let tests = compile(root, &registrations);
    let member = root.join("rust2021");
    let check = |name: &str, source: &str, reason: &str| {
        let root = if name == "rust2021" { &member } else { root };
        fs::write(root.join(format!("{name}.rs")), source).unwrap();
        let out = Command::new(&tests[name])
            .current_dir(root)
            .env("PATH", "")
            .env("CARGO", env!("CARGO"))
            .env("CARGO_HOME", root)
            .output()
            .unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.code(), Some(101), "{source}\n{log}");
        assert!(
            log.contains("verify_source ... FAILED") && log.contains(reason),
            "{source}\n{log}"
        );
        assert_eq!(log.contains(PROOF), reason == PROOF, "{log}");
        if reason == PROOF {
            assert!(!log.contains("warning:"), "{log}");
        }
        log
    };

    for (name, source, _) in registrations {
        check(name, source, PROOF);
    }
    // The compiled 2021 registration must pass Cargo's edition to the
    // verifier on every run, even after a manifest-only edit.
    let manifest = member.join("Cargo.toml");
    let original = fs::read_to_string(&manifest).unwrap();
    fs::write(
        &manifest,
        original.replace("edition='2021'", "edition='2018'"),
    )
    .unwrap();
    check("rust2021", SINGLE, "Rust 2018 is supported for tests only");
    check("rust2021", &SINGLE.replace("r > x", "true"), HEADER);
    fs::write(&manifest, format!("{original}\n[lib]\nedition='2024'")).unwrap();
    check("rust2021", SINGLE, "its targets use 2021 and 2024");
    fs::write(&manifest, &original).unwrap();
    check("rust2021", &SINGLE.replace("x + 1", "x"), PROOF);
    // Exercise Cargo's default capture. Deleting ensures alone excludes the
    // item, while deleting both clauses leaves a valid unannotated function.
    for (source, clause, reason) in [
        (
            SINGLE.lines().skip(1).collect::<Vec<_>>().join("\n"),
            "requires",
            HEADER,
        ),
        (
            SINGLE.replace("#[hax_lib::ensures(|r| r > x)]", ""),
            "ensures",
            "unsupported explicit contract",
        ),
        (
            SINGLE.lines().last().unwrap().into(),
            "requires and ensures",
            "registered contracts removed",
        ),
        (
            SINGLE.replace("x < 255", "x < 2").replace("r > x", "true"),
            "requires and ensures",
            HEADER,
        ),
        (
            SINGLE.replace("x < 255", "x /* review */ < 255"),
            "header/signature",
            HEADER,
        ),
        (SINGLE.replace("u8", "u16"), "header/signature", HEADER),
    ] {
        check("single", &source, reason);
        let out = cargo_test(root)
            .args(["--test", "single"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(101), "{out:?}");
        let log = String::from_utf8_lossy(&out.stdout);
        let warning = log
            .lines()
            .find(|s| s.contains("warning:"))
            .unwrap_or_else(|| panic!("{out:?}"));
        assert!(
            warning.contains(&format!("\"single.rs\": bump: {clause} changed")),
            "{log}"
        );
        assert!(
            warning.contains("re-register") && log.contains(reason),
            "{log}"
        );
        assert!(
            !warning.contains("hax_lib") && !warning.contains("x <"),
            "{log}"
        );
    }
    // Keeping strict growth alone would allow increments larger than one.
    let weaker = PACKET.replace(" && result == x + 1", "");
    let warning = check("packet", &weaker, HEADER);
    assert!(warning.contains("increment: ensures changed"), "{warning}");

    for (before, after) in [
        ("result > x", "true"),
        ("x < 255", "x < 10"),
        ("#[hax_lib::requires(x < 255)]", ""),
        ("length: u32", "length: u16"),
        ("x: u8", "x: u8, extra: u8"),
        ("-> u8", "-> u16"),
    ] {
        check("packet", &PACKET.replace(before, after), HEADER);
    }
    check(
        "packet",
        &PACKET.replace("x < 255", "false"),
        "precondition=impossible",
    );
    check(
        "packet",
        &PACKET.replace("length < 4097", "length < 4096"),
        PROOF,
    );
    let (first, second) = PACKET.split_once("\n\n").unwrap();
    check("packet", &format!("{second}\n{first}"), PROOF);
    check(
        "packet",
        &PACKET.replace("valid_length", "renamed"),
        "registered target valid_length is missing",
    );
    let added = check(
        "packet",
        &PACKET.replace(
            "#[hax_lib::ensures(|accepted|",
            "#[hax_lib::requires(length != 4096)]\n#[hax_lib::ensures(|accepted|",
        ),
        "valid_length: new precondition on an unconditional contract",
    );
    assert!(added.contains("valid_length: requires changed"), "{added}");
    let removed = PACKET
        .lines()
        .filter(|l| !l.starts_with("#[hax_lib::"))
        .collect::<Vec<_>>()
        .join("\n");
    check("packet", &removed, "registered contracts removed");

    for removed in [
        " && future(self).balance == x",
        " && future(self).id == self.id",
    ] {
        let log = check("account", &ACCOUNT.replacen(removed, "", 1), HEADER);
        assert!(log.contains("Account::set: ensures changed"), "{log}");
    }
    check(
        "account",
        &ACCOUNT.replace("self.balance = x;", "self.balance = old;"),
        PROOF,
    );
    check("account", &format!("{ACCOUNT}\n{EXTRAS}"), PROOF);
    check(
        "account",
        &ACCOUNT.replacen("r == self.balance", "true", 1),
        PROOF,
    );
    check(
        "account",
        &ACCOUNT.replace("fn set(", "fn store("),
        "no supported target named Account::set",
    );

    check(
        "partial",
        &format!("{partial}\nfn hidden(s: &str) {{}}"),
        EXCLUSIONS,
    );
    check(
        "partial",
        &partial.replace("parse(", "parse_new("),
        EXCLUSIONS,
    );
    check("partial", &format!("{partial}\nuse other::B;"), EXCLUSIONS);
    check(
        "partial",
        &format!("{PLAIN}\nuse other::A;\nmod parse;"),
        EXCLUSIONS,
    );
    let (import, other) = EXTRAS.split_once('\n').unwrap();
    check(
        "partial",
        &format!("{other}\n{import}\n{PLAIN}\n#[cfg(test)] mod tests {{}}"),
        PROOF,
    );
    check(
        "partial",
        &format!("{partial}\nfn added(x: u8) -> u8 {{ x }}"),
        "registered target set has changed",
    );
    check("partial", PLAIN, PROOF);
    check("braces", &braces.replace("r == x", "true"), HEADER);
    check("braces", &braces.replace("\r\n", "\n"), HEADER);
    check(
        "braces",
        &braces.replace("/* { */", "/* changed */"),
        HEADER,
    );
    check("braces", &braces.replace("{ x }", "{ 0 }"), PROOF);

    check(
        "verificable",
        &partial,
        "registered scope file changed to partial",
    );
    check(
        "verificable",
        &format!("#[hax_lib::ensures(|r| r == x)]\n{PLAIN}"),
        HEADER,
    );
    check("verificable", &PLAIN.replace("u8", "u16"), HEADER);
    let saved = fs::read(root.join(TEST)).unwrap();
    let out = init(root, "verificable.rs", None);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("refusing to replace"));
    assert_eq!(fs::read(root.join(TEST)).unwrap(), saved);
    check("verificable", &PLAIN.replace("{ x }", "{ 0 }"), PROOF);
    assert!(init(root, "verificable.rs", None).status.success());
    assert_eq!(fs::read(root.join(TEST)).unwrap(), saved);
}
