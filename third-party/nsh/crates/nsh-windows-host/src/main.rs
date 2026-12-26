//! The development host with `nsh/base` (all of `nsh/base`).

fn main() -> std::process::ExitCode {
    #[cfg(windows)]
    {
        // Runs any app's JS: every part of `nsh/base` it may import.
        let sets = vec![nsh_base::registry()];
        nsh_platform_windows::set_ui_sets(sets);
    }
    nsh_windows_host::main()
}
