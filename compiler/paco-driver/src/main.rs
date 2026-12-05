use clap::Parser;
use paco_driver::{Cli, Commands, exec_program, run, set_format};

fn main() {
    // A panic here is a compiler bug, never the user's program (that runs as its own process).
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default_hook(info);
        eprintln!(
            "error: internal compiler error in paco {}: this is a bug in the compiler, not in your program\n\
             note: please report it with the input that triggered it: https://github.com/pacolang/paco/issues/new",
            env!("CARGO_PKG_VERSION")
        );
    }));

    let cli = Cli::parse();
    if let Commands::Run { file, args, format } = &cli.command {
        set_format(format.unwrap_or_default());
        let file = file.clone().unwrap_or_else(|| "main.paco".into());
        std::process::exit(exec_program(&file, args));
    }

    match run(cli) {
        Ok(output) => {
            print!("{}", output.stdout);
            eprint!("{}", output.stderr);
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
