//! The generalizer runs the existing Verificable generator once, with its
//! regular edge cases and fixed seed. Embed the draws beside a small-domain
//! sweep so the resulting #[test] needs no dependencies or copied runtime.
use verificable::testing::cases::Cases;

fn max(ty: &str) -> u64 {
    match ty {
        "bool" => 1,
        "u8" | "i8" => u8::MAX.into(),
        "u16" | "i16" => u16::MAX.into(),
        "u32" | "i32" => u32::MAX.into(),
        _ => u64::MAX,
    }
}

fn literal(ty: &str, draw: u64) -> String {
    if ty == "bool" {
        return (draw != 0).to_string();
    }
    if ty.starts_with('i') {
        // Same signed ordering as the property harness: 0, -1, 1, -2, ...
        let n = (draw >> 1) as i64;
        let signed = if draw & 1 == 0 { n } else { -n - 1 };
        // Keep source generated on a 64-bit host compilable on 32-bit
        // targets and retain the target's actual extrema.
        match (ty, signed) {
            ("isize", i64::MIN) => "isize::MIN".into(),
            ("isize", i64::MAX) => "isize::MAX".into(),
            ("isize", n) => format!("{n}i64 as isize"),
            _ => format!("{signed}{ty}"),
        }
    } else if ty == "usize" {
        match draw {
            u64::MAX => "usize::MAX".into(),
            n => format!("{n}u64 as usize"),
        }
    } else {
        format!("{draw}{ty}")
    }
}

pub(super) fn inputs(types: &[String]) -> String {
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
                format!("{value} & 1 != 0")
            } else if types.len() == 1 {
                format!("{value} as {ty}")
            } else {
                format!("({value} & {mask}) as {ty}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sweep = format!("(0u32..{end}).map(|n| ({small},))");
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
            .map(|(ty, n)| literal(ty, *n))
            .collect::<Vec<_>>()
            .join(", ");
        draws.push_str(&format!("\n    ({tuple},),"));
    }
    format!("{sweep}.chain([{draws}\n])")
}
