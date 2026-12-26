//! MCDR itself. On windows `mcdreforged.exe` starts it, see `main.rs`; elsewhere it is the same as `mcdreforged`

fn main() -> std::process::ExitCode {
    mcdreforged::cli::cli_entry::cli_main()
}
