//! The development host with `nsh/base` (all of `nsh/base`), and with the
//! `nshm` feature the official nshm a TSX app runs without building Rust.

/// The argument that makes the host print the description of the nshm it
/// serves (`nsh_core::element::description::Description`) and exit: how
/// `nsh` learns what a TSX app may import from them (`nsh-cli`
/// `runtime_nshm.rs`). Keep in sync with it.
#[cfg(all(target_os = "macos", feature = "nshm"))]
const DESCRIBE_NSHM: &str = "--describe-nshm";

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    {
        // Runs any app's JS: every part of `nsh/base` it may import.
        #[allow(unused_mut)]
        let mut sets = vec![nsh_base::registry()];
        #[cfg(feature = "nshm")]
        {
            let nshm = vec![nsh_extra::registry(), nsh_icon::registry()];
            if std::env::args().nth(1).as_deref() == Some(DESCRIBE_NSHM) {
                println!(
                    "{}",
                    nsh_core::element::description::Description::of(&nshm).to_json()
                );
                return std::process::ExitCode::SUCCESS;
            }
            sets.extend(nshm);
        }
        nsh_platform_macos::set_ui_sets(sets);
    }
    nsh_macos_host::main()
}
