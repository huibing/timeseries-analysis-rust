fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = timeseries_analysis::run(&argv);
    std::process::exit(code);
}
