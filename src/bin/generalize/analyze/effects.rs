//! Look inside assertion macros as well as ordinary expressions. A namespace
//! such as std::net also contains plain values, including all address types.
use super::{Context, Decision, text};
use proc_macro2::{Delimiter, Spacing, TokenStream, TokenTree};
use syn::ItemFn;

impl Context<'_> {
    pub fn effects(&self, test: &ItemFn) -> Option<Decision> {
        for attr in &test.attrs {
            if attr.path().is_ident("ignore") {
                return Some(Decision::Hold("ignored test"));
            }
            if attr.path().is_ident("should_panic") {
                return Some(Decision::Hold(
                    "should_panic has different failure semantics",
                ));
            }
        }
        if test.attrs.iter().any(|attr| {
            let path = &attr.path().segments;
            path.len() == 2 && path[0].ident == "tokio" && path[1].ident == "test"
        }) {
            return Some(Decision::Suggest(
                "keep the Tokio test and register an explicit tokio or sim scenario with verificable::dst_test!",
                "a Tokio runtime needs an async property or a controlled simulation",
            ));
        }
        let body = text(self.code(), &*test.block);
        let mut pending = vec![body.parse::<TokenStream>().ok()?];
        while let Some(stream) = pending.pop() {
            let mut tokens = stream.into_iter().peekable();
            let mut qualified = false;
            while let Some(token) = tokens.next() {
                match token {
                    TokenTree::Group(group) => pending.push(group.stream()),
                    TokenTree::Punct(p) => {
                        qualified = matches!(p.as_char(), '.' | ':');
                        continue;
                    }
                    TokenTree::Ident(id) => {
                        let path = matches!(tokens.peek(), Some(TokenTree::Punct(p))
                            if p.as_char() == ':' && p.spacing() == Spacing::Joint);
                        let call = matches!(tokens.peek(), Some(TokenTree::Group(g))
                            if g.delimiter() == Delimiter::Parenthesis);
                        let effect = match id.to_string().as_str() {
                            "dst_test" => return Some(Decision::Hold("already uses dst_test!")),
                            "thread" | "tokio" | "reqwest" | "mpsc" | "atomic" | "Mutex"
                            | "RwLock" | "Barrier" | "Condvar" | "Semaphore" | "Once"
                            | "OnceLock" | "Notify" | "TcpSocket" | "TcpStream" | "TcpListener"
                            | "UdpSocket" | "UnixStream" | "UnixListener" | "UnixDatagram" => path,
                            "AtomicBool" | "AtomicPtr" | "AtomicUsize" | "AtomicIsize"
                            | "AtomicU8" | "AtomicI8" | "AtomicU16" | "AtomicI16" | "AtomicU32"
                            | "AtomicI32" | "AtomicU64" | "AtomicI64" => path,
                            "spawn" | "spawn_blocking" | "to_socket_addrs" => call || path,
                            "connect" | "connect_timeout" | "bind" | "accept" | "recv"
                            | "recv_from" | "send" | "send_to" | "lock" | "try_lock" => {
                                qualified && (call || path)
                            }
                            _ => false,
                        };
                        if effect {
                            return Some(Decision::Suggest(
                                "provide a deterministic model or thread input and observer for verificable::dst_test!",
                                "threads or network effects require an explicit schedule model",
                            ));
                        }
                    }
                    TokenTree::Literal(_) => {}
                }
                qualified = false;
            }
        }
        None
    }
}
