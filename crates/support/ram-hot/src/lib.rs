//! Mark selected Rust functions for placement in executable on-chip RAM.
//!
//! `#[ram_hot]` gives a function the `.text.ram_hot` input section on bare-metal
//! targets and prevents it from being inlined away from that section. The final
//! image chooses whether to map this input section to SRAM or leave it in `.text`.
//! It does not relocate callees or data; this is not a flash-off safety guarantee.

use proc_macro::TokenStream;
use std::str::FromStr;

/// Mark a synchronous function or method, including generic implementations.
///
/// ```
/// use ram_hot::ram_hot;
///
/// #[ram_hot]
/// fn area(width: usize, height: usize) -> usize { width * height }
/// assert_eq!(area(3, 4), 12);
/// ```
///
/// ```compile_fail
/// #[ram_hot::ram_hot(flash)]
/// fn misplaced() {}
/// ```
#[proc_macro_attribute]
pub fn ram_hot(args: TokenStream, item: TokenStream) -> TokenStream {
    if !args.is_empty() {
        return TokenStream::from_str("compile_error!(\"ram_hot does not accept arguments\");")
            .expect("valid compile_error token stream");
    }

    let mut output = TokenStream::from_str(
        "#[cfg_attr(target_os = \"none\", inline(never), unsafe(link_section = \".text.ram_hot\"))]",
    )
    .expect("valid ram_hot attributes");
    output.extend(item);
    output
}
