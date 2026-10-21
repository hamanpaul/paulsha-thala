use std::collections::BTreeMap;

fn main() {
    let mut arguments = std::env::args_os();
    let _program = arguments.next();
    let config = std::env::var_os("THALA_CONFIG");
    let environment = std::env::vars_os()
        .filter_map(|(key, value)| Some((key.into_string().ok()?, value.into_string().ok()?)))
        .collect::<BTreeMap<_, _>>();
    let code = thala_daemon::cli::run(arguments, config, environment);
    std::process::exit(i32::from(code));
}
