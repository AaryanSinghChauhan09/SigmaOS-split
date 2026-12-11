#![forbid(unsafe_code)]
use sigmaos_split::{output_name, split_bytes, split_lines};
use std::env;
use std::fs;
use std::io::{self, Read};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: split [OPTION]... [FILE [PREFIX]]\n\nSplit FILE into pieces.\n\n  -b, --bytes=SIZE        put SIZE bytes per output file\n  -C, --line-bytes=SIZE   put at most SIZE bytes of records per output file\n  -l, --lines=NUMBER      put NUMBER lines/records per output file\n  -n, --number=CHUNKS     generate CHUNKS output files; see explanation below\n  -t, --separator=SEP     use SEP instead of newline as the record separator;\n                        '\\0' (zero) specifies the NUL character\n  -u, --unbuffered        immediately copy input to output with '--n r/...'.\n                        See split(1) manual for detailed description\n  -d                      use numeric suffixes starting at 0, not alphabetic\n  --additional-suffix=SUFFIX  additional suffix to append to file names\n  --verbose              print a diagnostic just before each\n                        output file is opened\n  --help        display this help and exit\n  --version     output version information and exit\n\nCHUNKS may be:\n  N       split into N files based on size of input\n  K/N     output Kth of N to stdout\n  l/N     split into N files without splitting lines/records\n  l/K/N   output Kth of N to stdout without splitting lines/records\n  r/N     like 'l' but use round robin distribution\n  e/N     like 'l/r' but use empty files to fill up to N\n  u/N     like 'l/r' but distribute unconditionally\n\nSIZE is an integer and optional unit (example: 10K is 10*1024).\nUnits are K,M,G,T,P,E,Z,Y,R,Q (powers of 1024) or KB,MB,... (powers of 1000).\nBinary prefixes can be used, too: KiB=K, MiB=M, and so on.");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("split (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let mut mode = "lines".to_string();
    let mut num: usize = 1000;
    let mut prefix = "x".to_string();
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        match a.as_str() {
            "-l" | "--lines" => {
                i += 1;
                if i < args.len() {
                    num = args[i].parse().unwrap_or(1000);
                }
                mode = "lines".into();
            }
            "-b" | "--bytes" => {
                i += 1;
                if i < args.len() {
                    num = parse_size(&args[i]);
                    mode = "bytes".into();
                }
            }
            "-C" | "--line-bytes" => {
                i += 1;
                if i < args.len() {
                    num = parse_size(&args[i]);
                    mode = "linebytes".into();
                }
            }
            "-n" | "--number" => {
                i += 1;
                if i < args.len() {
                    num = args[i].parse().unwrap_or(1);
                    mode = "number".into();
                }
            }
            s if s.starts_with("-l") && s.len() > 2 => {
                num = s[2..].parse().unwrap_or(1000);
                mode = "lines".into();
            }
            s if s.starts_with("-b") && s.len() > 2 => {
                num = parse_size(&s[2..]);
                mode = "bytes".into();
            }
            s if s.starts_with("--lines=") => {
                num = s[8..].parse().unwrap_or(1000);
                mode = "lines".into();
            }
            s if s.starts_with("--bytes=") => {
                num = parse_size(&s[8..]);
                mode = "bytes".into();
            }
            s if s.starts_with("--number=") => {
                num = s[9..].parse().unwrap_or(1);
                mode = "number".into();
            }
            "-d"
            | "--verbose"
            | "-u"
            | "--unbuffered"
            | "-t"
            | "--separator"
            | "--additional-suffix" => {
                if a == "-t" || a == "--separator" || a == "--additional-suffix" {
                    i += 1;
                }
            }
            s if s.starts_with('-') && s.len() > 1 => {}
            _ => {
                if files.is_empty() {
                    files.push(a.clone());
                } else {
                    prefix = a.clone();
                }
            }
        }
        i += 1;
    }
    // read input
    let data = if files.is_empty() {
        let mut d = Vec::new();
        let _ = io::stdin().read_to_end(&mut d);
        d
    } else {
        match fs::read(&files[0]) {
            Ok(d) => d,
            Err(e) => {
                eprintln!("split: {}: {}", files[0], e);
                return ExitCode::from(1);
            }
        }
    };
    let mut status = ExitCode::SUCCESS;
    match mode.as_str() {
        "bytes" => {
            let chunks = split_bytes(&data, num.max(1));
            for (idx, chunk) in chunks.iter().enumerate() {
                let name = output_name(&prefix, idx, 2);
                if let Err(e) = fs::write(&name, chunk) {
                    eprintln!("split: {name}: {e}");
                    status = ExitCode::from(1);
                }
            }
        }
        "lines" | "linebytes" | "number" => {
            let text = String::from_utf8_lossy(&data);
            let lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
            let per = if mode == "number" {
                (lines.len() + num.saturating_sub(1)) / num.max(1)
            } else {
                num.max(1)
            };
            let groups = split_lines(&lines, per);
            for (idx, group) in groups.iter().enumerate() {
                let name = output_name(&prefix, idx, 2);
                let content = group.join("\n");
                if let Err(e) = fs::write(&name, format!("{content}\n")) {
                    eprintln!("split: {name}: {e}");
                    status = ExitCode::from(1);
                }
            }
        }
        _ => {}
    }
    status
}

fn parse_size(s: &str) -> usize {
    let mult = if s.ends_with('K') || s.ends_with('k') {
        1024
    } else if s.ends_with('M') {
        1024 * 1024
    } else if s.ends_with('G') {
        1024 * 1024 * 1024
    } else {
        1
    };
    s.trim_end_matches(['K', 'k', 'M', 'G'])
        .parse::<usize>()
        .unwrap_or(1)
        * mult
}
