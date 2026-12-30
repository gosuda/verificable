//! The generalizer runs the existing Verificable generator once, with its
//! regular edge cases and fixed seed. Embed the draws beside a small-domain
//! sweep so the resulting #[test] needs no dependencies or copied runtime.
use verificable::testing::cases::Cases;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Current,
    // Only for matching the exact bytes of an existing sibling.
    Legacy,
}

fn max(ty: &str) -> u64 {
    match ty {
        "bool" => 1,
        "u8" | "i8" => u8::MAX.into(),
        "u16" | "i16" => u16::MAX.into(),
        "u32" | "i32" => u32::MAX.into(),
        _ => u64::MAX,
    }
}

// The old 64-bit casts kept the low 32 bits on narrower targets. Compute
// that fallback here, independently of the machine running the generator.
fn word(ty: &str, n: i128, format: Format) -> String {
    let [a, b, c, d, ..] = n.to_le_bytes();
    let (source, low) = if ty == "isize" {
        ("i64", i128::from(i32::from_le_bytes([a, b, c, d])))
    } else {
        ("u64", i128::from(u32::from_le_bytes([a, b, c, d])))
    };
    match format {
        Format::Legacy => format!("{n}{source} as {ty}"),
        Format::Current if low == n => format!("{n}{ty}"),
        Format::Current => {
            format!("::std::convert::TryFrom::try_from({n}{source}).unwrap_or({low}{ty})")
        }
    }
}

fn literal(ty: &str, draw: u64, format: Format) -> String {
    if ty == "bool" {
        return (draw != 0).to_string();
    }
    if ty.starts_with('i') {
        // Same signed ordering as the property harness: 0, -1, 1, -2, ...
        let n = (draw >> 1).cast_signed();
        let signed = if draw & 1 == 0 { n } else { -n - 1 };
        // Draw extrema on the target, even when the host width differs.
        match (ty, signed) {
            ("isize", i64::MIN) => "isize::MIN".into(),
            ("isize", i64::MAX) => "isize::MAX".into(),
            ("isize", n) => word(ty, n.into(), format),
            _ => format!("{signed}{ty}"),
        }
    } else if ty == "usize" {
        match draw {
            u64::MAX => "usize::MAX".into(),
            n => word(ty, n.into(), format),
        }
    } else {
        format!("{draw}{ty}")
    }
}

pub(super) fn inputs(types: &[String], format: Format) -> String {
    if types.len() == 1 && matches!(types[0].as_str(), "u8" | "i8") {
        let ty = &types[0];
        return format!("({ty}::MIN..={ty}::MAX).map(|n| (n,))");
    }
    let boolean = types.iter().all(|t| t == "bool");
    let bits = if boolean { 1 } else { 8 / types.len() };
    let end = 1 << (bits * types.len());
    let mask = (1 << bits) - 1;
    let small = types
        .iter()
        .enumerate()
        .map(|(i, ty)| {
            let shift = bits * i;
            let value = if shift == 0 {
                "n".to_string()
            } else {
                format!("(n >> {shift})")
            };
            if ty == "bool" {
                return format!("{value} & 1 != 0");
            }
            let byte = if types.len() == 1 {
                value
            } else {
                format!("{value} & {mask}")
            };
            match (format, ty.as_str()) {
                (Format::Legacy, _) if types.len() == 1 => format!("{byte} as {ty}"),
                (Format::Legacy, _) => format!("({byte}) as {ty}"),
                (Format::Current, "u8") => byte,
                // A multi-input field uses at most four bits.
                (Format::Current, "i8") => format!("({byte}).cast_signed()"),
                (Format::Current, _) => format!("{ty}::from({byte})"),
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sweep = if format == Format::Legacy || boolean {
        format!("(0u32..{end}).map(|n| ({small},))")
    } else {
        format!("(0u8..={}).map(|n| ({small},))", end - 1)
    };
    if boolean {
        return sweep;
    }
    let batch = Cases::generate(|g| types.iter().map(|ty| g.number(max(ty))).collect::<Vec<_>>())
        .seed(0u64)
        .prepare();
    let mut draws = String::new();
    for values in batch.inputs() {
        let tuple = types
            .iter()
            .zip(values)
            .map(|(ty, n)| literal(ty, *n, format))
            .collect::<Vec<_>>()
            .join(", ");
        draws.push_str(&format!("\n    ({tuple},),"));
    }
    format!("{sweep}.chain([{draws}\n])")
}
