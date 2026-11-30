#[cfg(target_os = "linux")]
mod linux;

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let refs: Vec<_> = args.iter().map(|s| s.to_str().unwrap_or("")).collect();
    match linux::run(&refs) {
        Ok(result) => {
            println!("{result}");
            std::process::ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("aurora-usb4-linux: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("aurora-usb4-linux requires a Linux host");
    std::process::ExitCode::FAILURE
}
