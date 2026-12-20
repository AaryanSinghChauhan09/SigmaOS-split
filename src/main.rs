#![forbid(unsafe_code)]
//! split — faithful GNU coreutils 9.4 port entry point.
//! All option parsing and the engine live in sigmaos_split::split_run.

use sigmaos_split::split_run;
use std::env;
use std::os::unix::ffi::OsStrExt;

fn main() {
    let prog = env::args_os()
        .next()
        .map(|s| s.as_bytes().to_vec())
        .unwrap_or_else(|| b"split".to_vec());
    let args: Vec<Vec<u8>> = env::args_os()
        .skip(1)
        .map(|s| s.as_bytes().to_vec())
        .collect();
    split_run(&prog, &args);
}
