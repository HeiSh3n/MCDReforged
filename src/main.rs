//! The entrypoint of MCDR. Port of `mcdreforged/__main__.py` and `mcdreforged/mcdr_entrypoint.py`.
//!
//! On windows this program is only a launcher. MCDR itself is `mcdreforged-core.exe`, which cannot start at all if
//! windows does not find the library of python (`python3.dll`), and the folder of python is not in the `PATH` with
//! the python installers of now. So the launcher asks python where it is, and starts the core with that folder in
//! its `PATH`. The launcher itself must not use anything that needs python: it does not use the library crate

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    mcdreforged::cli::cli_entry::cli_main()
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    launcher::main()
}

#[cfg(windows)]
mod launcher {
    use std::env;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode, Stdio};

    const CORE_EXE: &str = "mcdreforged-core.exe";
    const PYTHON_DLL: &str = "python3.dll";
    /// The environment variable that names the python program to use, for when the one to use is not the one that is found
    const PYTHON_ENV: &str = "MCDR_PYTHON";

    /// The folder of the python that the program belongs to, if it has the library of python
    fn python_home(program: &Path) -> Option<PathBuf> {
        let output = Command::new(program)
            .args(["-c", "import sys; print(sys.base_prefix)"])
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let home = PathBuf::from(String::from_utf8(output.stdout).ok()?.trim());
        home.join(PYTHON_DLL).is_file().then_some(home)
    }

    /// The folder of the python to use: the one of `MCDR_PYTHON`, of the virtual environment, or of what `PATH` has
    fn find_python_home() -> Option<PathBuf> {
        if let Some(program) = env::var_os(PYTHON_ENV) {
            return python_home(Path::new(&program));
        }
        let venv = env::var_os("VIRTUAL_ENV").map(|venv| Path::new(&venv).join("Scripts").join("python.exe"));
        let programs = venv.into_iter().chain(["python", "python3", "py"].map(PathBuf::from));
        programs.filter_map(|program| python_home(&program)).next()
    }

    pub fn main() -> ExitCode {
        let core = match env::current_exe() {
            Ok(exe) => exe.with_file_name(CORE_EXE),
            Err(error) => {
                eprintln!("Cannot tell where {CORE_EXE} is: {error}");
                return ExitCode::FAILURE;
            }
        };
        let mut command = Command::new(&core);
        command.args(env::args_os().skip(1));

        let path = env::var_os("PATH").unwrap_or_default();
        let is_python_in_path = env::split_paths(&path).any(|directory| directory.join(PYTHON_DLL).is_file());
        // an explicit choice of python comes before what the PATH has
        if !is_python_in_path || env::var_os(PYTHON_ENV).is_some() {
            let Some(home) = find_python_home() else {
                eprintln!("MCDReforged needs Python 3.9 or newer for its plugins, and cannot find it.");
                eprintln!("Install Python, or set {PYTHON_ENV} to the path of the python program to use.");
                return ExitCode::FAILURE;
            };
            let directories = std::iter::once(home).chain(env::split_paths(&path));
            command.env("PATH", env::join_paths(directories).unwrap_or(path.clone()));
        }

        // an interrupt of the console is for the core, which stops gracefully: the launcher only waits for it
        let _ = ctrlc::set_handler(|| {});
        match command.status() {
            // a code that windows gave for a crash does not fit: any failure is a failure
            Ok(status) => ExitCode::from(status.code().map_or(1, |code| u8::try_from(code).unwrap_or(1))),
            Err(error) => {
                eprintln!("Cannot start {}: {error}", core.display());
                ExitCode::FAILURE
            }
        }
    }
}
