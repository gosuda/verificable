#![forbid(unsafe_code)]

// run.py supplies packet.rs verbatim as the argument of this macro. Keep
// the signatures and blocks intact and evaluate each attribute expression
// independently, even for a candidate the function would never return.
macro_rules! packet {
    (
        #[hax_lib::requires($pre:expr)]
        #[hax_lib::ensures(|$result:ident| $post:expr)]
        pub fn increment($x:ident: $input:ty) -> $output:ty $increment:block

        #[hax_lib::ensures(|$accepted:ident| $predicate:expr)]
        pub fn valid_length($length:ident: $size:ty) -> $decision:ty $valid:block
    ) => {
        pub fn increment($x: $input) -> $output $increment
        fn requires($x: $input) -> bool { $pre }
        fn increment_post($x: $input, $result: $output) -> bool { $post }

        pub fn valid_length($length: $size) -> $decision $valid
        fn valid_length_post($length: $size, $accepted: $decision) -> bool { $predicate }
    };
}

fn main() {
    for x in 0..=u8::MAX {
        let body = match std::panic::catch_unwind(|| increment(x)) {
            Ok(value) => value.to_string(),
            Err(_) if x == u8::MAX => "panic".to_owned(),
            Err(error) => std::panic::resume_unwind(error),
        };
        println!("increment({x}) {body}");
        println!("increment.pre({x}) {}", requires(x));
        for r in 0..=u8::MAX {
            println!("increment.post({x},{r}) {}", increment_post(x, r));
        }
    }
    for n in (0..=4097).chain([u32::MAX]) {
        println!("valid_length({n}) {}", valid_length(n));
        for b in [false, true] {
            println!("valid_length.post({n},{b}) {}", valid_length_post(n, b));
        }
    }
}
