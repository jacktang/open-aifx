use std::process::ExitCode;

fn main() -> ExitCode {
    let args = std::env::args_os().collect::<Vec<_>>();
    let code = aifx::cli::run(args, &mut std::io::stdout(), &mut std::io::stderr());
    ExitCode::from(code as u8)
}
