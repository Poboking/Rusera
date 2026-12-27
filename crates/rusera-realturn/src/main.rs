//! W2-E2E bin：真实 erbc 回合驱动。参数与退出码见 `rusera_realturn::driver`。

use rusera_realturn::driver::{parse_cli, run, CliAction, USAGE};

fn main() {
    let action = match parse_cli(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("realturn-driver: {msg}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let exit = match action {
        CliAction::Help => {
            print!("{USAGE}");
            0
        }
        CliAction::Run(args) => run(args),
    };
    std::process::exit(exit);
}
