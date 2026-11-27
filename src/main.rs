use std::process;

fn main() {
    let args = meta_cleaner::cli::parse_args();
    if let Err(err) = meta_cleaner::tui::run_tui(args.path, args.ascii) {
        eprintln!("meta-cleaner error: {err}");
        process::exit(1);
    }
}
