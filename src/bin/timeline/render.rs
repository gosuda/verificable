use std::io::{self, Write};

pub(super) struct View {
    title: String,
    rows: Vec<Row>,
}

struct Row {
    step: Option<usize>,
    kind: &'static str,
    detail: String,
}

impl View {
    pub fn new(title: String) -> Self {
        Self {
            title,
            rows: Vec::new(),
        }
    }

    pub fn add(&mut self, step: Option<usize>, kind: &'static str, detail: impl Into<String>) {
        self.rows.push(Row {
            step,
            kind,
            detail: detail.into(),
        });
    }

    pub fn gap(&mut self, detail: &'static str) {
        self.add(None, "GAP", detail);
    }
}

// The only free text allowed through from a report is the scenario label.
// Keep it on one line, including in terminals that honor bidi overrides.
pub(super) fn label(value: &str) -> String {
    if ["dst1-", "dst2-", "v1-"]
        .iter()
        .any(|prefix| value.contains(prefix))
    {
        return "[hidden]".into();
    }
    let mut chars = value.chars();
    let mut label: String = chars
        .by_ref()
        .take(100)
        .flat_map(char::escape_debug)
        .collect();
    if chars.next().is_some() {
        label.push_str(" [label truncated]");
    }
    label
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

const INTRO: &str = "Each section shows one recording. This view does not replay or verify it.";
const HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Verificable timeline</title>
<style>
body{margin:2rem auto;max-width:70rem;padding:0 1rem;font:1rem/1.5 system-ui,sans-serif;color:#182635;background:#fff}
h1,h2{line-height:1.2}h2{font-size:1.25rem;margin-top:2.2rem}
table{width:100%;border-collapse:collapse;text-align:left;font-variant-numeric:tabular-nums}
th,td{padding:.45em .7em;vertical-align:top;border-bottom:1px solid #d2dae0}
thead{background:#183956;color:white}tbody th{color:#155c65}
td:first-child{width:4em;text-align:right}tbody th{width:8em}
.failure{background:#ffefeb}.failure th{color:#932111}
.gap{background:#fff5da}.gap th{color:#785000}
.fault{background:#ecf4ff}.fault th{color:#164d89}
h2,td,th{overflow-wrap:anywhere}bdi{white-space:pre-wrap}
@media(max-width:36rem){body{padding:0 .4rem;font-size:.9rem}th,td{padding:.4em}tbody th{width:6em}td:first-child{width:2.6em}}
@media print{tr,h2{break-inside:avoid}h2{break-after:avoid}}
</style>
</head>
<body>
<main>
<h1>Verificable timeline</h1>"#;

pub(super) fn write(out: &mut impl Write, views: &[View], html: bool) -> io::Result<()> {
    if html {
        writeln!(out, "{HTML}\n<p>{INTRO}</p>")?;
    } else {
        writeln!(out, "Verificable timeline\n{INTRO}")?;
    }
    for view in views {
        if html {
            writeln!(out, "<section><h2><bdi>{}</bdi></h2>", escape(&view.title))?;
            writeln!(
                out,
                "<table><thead><tr><th>Step</th><th>Record</th><th>Details</th></tr></thead><tbody>"
            )?;
        } else {
            writeln!(out, "\n{}", view.title)?;
        }
        for row in &view.rows {
            let step = row.step.map(|n| n.to_string()).unwrap_or_default();
            if html {
                let class = match row.kind {
                    "FAILURE" => "failure",
                    "GAP" | "INCOMPLETE" => "gap",
                    "Fault" => "fault",
                    _ => "record",
                };
                writeln!(
                    out,
                    r#"<tr class="{class}"><td>{step}</td><th scope="row">{}</th><td>{}</td></tr>"#,
                    row.kind,
                    escape(&row.detail)
                )?;
            } else if step.is_empty() {
                writeln!(out, "  {:<12} {}", row.kind, row.detail)?;
            } else {
                writeln!(out, "  step {step:<4} {:<12} {}", row.kind, row.detail)?;
            }
        }
        if html {
            writeln!(out, "</tbody></table></section>")?;
        }
    }
    if html {
        writeln!(out, "</main></body></html>")?;
    }
    Ok(())
}
