//! stub
use proc_macro::TokenStream;
#[proc_macro_attribute]
pub fn module(_a: TokenStream, i: TokenStream) -> TokenStream {
    i
}
