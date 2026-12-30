use super::{Edit, Error, Site, identity};
use sha2::{Digest, Sha256};

impl Site {
    /// Return a copy with just this definition wrapped. The caller supplies
    /// the runtime items and checks compilation and execution separately.
    /// Only a completed operation or explicit injection reports a finish.
    /// A panic or dropped pending future cannot attest to a return value.
    pub fn instrument(&self, source: &str, runtime: &str) -> Result<String, String> {
        if let Some(reason) = &self.reason {
            return Err(reason.clone());
        }
        let edit = self.edit.as_ref().ok_or("no eligible fault site")?;
        let digest = Sha256::digest(source).into();
        if self.id != identity(&self.file, &self.function, edit.block.start, &digest)
            || self.write != edit.buffer.is_some()
        {
            return Err("source or fault site changed since discovery".into());
        }
        let body = source
            .get(edit.block.clone())
            .ok_or("invalid function span")?;
        let ty = source
            .get(edit.output.clone())
            .ok_or("invalid return type span")?;
        if !body.starts_with('{') || !body.ends_with('}') {
            return Err("invalid function body delimiters".into());
        }
        let mut prefix = format!("__verificable_fault_{}", &self.id[..16]);
        while source.contains(&prefix) || runtime.contains(&prefix) {
            prefix.push('_');
        }
        let replacement = edit.wrap(&prefix, &self.id, runtime, ty, body);
        let mut copy = source.to_owned();
        copy.replace_range(edit.block.start + 1..edit.block.end - 1, &replacement);
        Ok(copy)
    }
}

impl Error {
    fn make(self, message: &str) -> String {
        let value = match self {
            Self::Io => format!("::std::io::Error::other({message:?})"),
            Self::String => format!("::std::string::String::from({message:?})"),
            Self::StaticStr => format!("{message:?}"),
        };
        format!("::std::result::Result::Err({value})")
    }
}

impl Edit {
    fn wrap(&self, p: &str, id: &str, runtime: &str, ty: &str, body: &str) -> String {
        // The first return pins the async block's output before Rust infers
        // it from e.g. Ok(&some_string) in a method returning Result<&str, _>.
        let body = format!(
            "{{
                if let {p}::Action::Fail = {p}_action {{
                    let {p}_error: {ty} = {failed};
                    return {p}_error;
                }}
                {inner}
            }}",
            failed = self.error.make("verificable injected failure"),
            inner = &body[1..body.len() - 1],
        );
        // Give return and ? their own boundary. FnOnce allows a method to
        // return a borrow of its &mut self, which an inferred FnMut cannot.
        let operation = if self.asynchronous {
            format!("async move {body}.await")
        } else {
            format!(
                "{{ fn {p}_call<T>({p}_op: impl ::std::ops::FnOnce() -> T) -> T {{ {p}_op() }}
                {p}_call::<{ty}>(move || {body}) }}"
            )
        };
        // Reject an invalid runtime request before running the body. In
        // particular, never let a full write count as a partial write.
        let (len, invalid, prefix, partial) = if let Some(buf) = &self.buffer {
            (
                format!("::std::option::Option::Some({buf}.len())"),
                format!("{p}::Action::PartialWrite({p}_n) if {p}_n == 0 || {p}_n >= {buf}.len()"),
                format!("let {buf} = match {p}_action {{
                    {p}::Action::PartialWrite({p}_n) => &{buf}[..{p}_n],
                    _ => {buf},
                }};"),
                format!("({p}::Action::PartialWrite({p}_n), ::std::result::Result::Ok({p}_written)) =>
                    (::std::result::Result::Ok({p}_written), if {p}_written == {p}_n {{ \"partial_write\" }} else {{ \"short_mismatch\" }}),"),
            )
        } else {
            (
                "::std::option::Option::None".to_owned(),
                format!("{p}::Action::PartialWrite(_)"),
                String::new(),
                String::new(),
            )
        };
        format!(
            r#"
    #[allow(dead_code)]
    mod {p} {{
{runtime}
    }}
    let {p}_a = {p}::begin("{id}", {len});
    let {p}_action = {p}_a.action;
    let ({p}_result, {p}_outcome) = match {p}_action {{
        {invalid} => ({invalid_error}, "short_mismatch"),
        _ => {{
            {prefix}
            let {p}_value = {operation};
            match ({p}_action, {p}_value) {{
                ({p}::Action::Fail, {p}_e) => ({p}_e, "injected"),
                (_, {p}_e @ ::std::result::Result::Err(_)) => ({p}_e, "operation_error"),
                ({p}::Action::LoseResponse, _) => ({lost}, "response_lost"),
                {partial}
                (_, {p}_v) => ({p}_v, "returned"),
            }}
        }}
    }};
    {p}_a.finish({p}_outcome);
    {p}_result
"#,
            lost = self.error.make("verificable lost response"),
            invalid_error = self.error.make("verificable invalid partial write"),
        )
    }
}
