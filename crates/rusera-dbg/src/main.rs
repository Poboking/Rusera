fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(rusera_dbg::cli::run(&args));
}
