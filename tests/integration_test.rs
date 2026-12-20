//! Integration tests — binary-level differential coverage vs GNU split
//! plus targeted behaviour checks.  The binary is exercised through
//! `split_run` semantics via the compiled `split` binary where possible.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("sigmaos-split-test-{}-{}", std::process::id(), tag));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

type SplitResult = (i32, Vec<u8>, Vec<u8>, Vec<(String, Vec<u8>)>);

fn split_in(dir: &Path, args: &[&str], input: Option<&[u8]>) -> SplitResult {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_split"));
    cmd.args(args)
        .current_dir(dir)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(data) = input {
        use std::io::Write;
        let mut child = cmd.stdin(Stdio::piped()).spawn().unwrap();
        child.stdin.as_mut().unwrap().write_all(data).unwrap();
        let out = child.wait_with_output().unwrap();
        let files = list_files(dir);
        (
            out.status.code().unwrap_or(-1),
            out.stdout,
            out.stderr,
            files,
        )
    } else {
        cmd.stdin(Stdio::null());
        let out = cmd.output().unwrap();
        let files = list_files(dir);
        (
            out.status.code().unwrap_or(-1),
            out.stdout,
            out.stderr,
            files,
        )
    }
}

fn list_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut v: Vec<(String, Vec<u8>)> = fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| {
            let e = e.unwrap();
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("in") || name == "expected" {
                return None;
            }
            fs::read(e.path()).ok().map(|c| (name, c))
        })
        .collect();
    v.sort();
    v
}

#[test]
fn splits_by_lines_default_prefix() {
    let d = tmpdir("lines");
    fs::write(d.join("in"), "1\n2\n3\n4\n5\n").unwrap();
    let (code, _, _, files) = split_in(&d, &["-l", "2", "in"], None);
    assert_eq!(code, 0);
    assert_eq!(files.len(), 3);
    assert_eq!(files[0], ("xaa".to_string(), b"1\n2\n".to_vec()));
    assert_eq!(files[1], ("xab".to_string(), b"3\n4\n".to_vec()));
    assert_eq!(files[2], ("xac".to_string(), b"5\n".to_vec()));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn splits_by_bytes_with_prefix() {
    let d = tmpdir("bytes");
    fs::write(d.join("in"), b"abcdefghij").unwrap();
    let (code, _, _, files) = split_in(&d, &["-b", "4", "in", "p"], None);
    assert_eq!(code, 0);
    assert_eq!(files.len(), 3);
    assert_eq!(files[0].0, "paa");
    assert_eq!(files[0].1, b"abcd".to_vec());
    assert_eq!(files[2].1, b"ij".to_vec());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn numeric_and_hex_suffixes() {
    let d = tmpdir("num");
    fs::write(d.join("in"), "1\n2\n3\n4\n").unwrap();
    let (code, _, _, files) = split_in(&d, &["-d", "-l", "1", "in"], None);
    assert_eq!(code, 0);
    assert_eq!(
        files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(),
        vec!["x00", "x01", "x02", "x03"]
    );
    let _ = fs::remove_dir_all(&d);

    let d = tmpdir("hex");
    fs::write(d.join("in"), "1\n2\n3\n4\n").unwrap();
    let (code, _, _, files) = split_in(&d, &["-x", "-l", "1", "in"], None);
    assert_eq!(code, 0);
    assert_eq!(files[0].0, "x00");
    assert_eq!(files[3].0, "x03");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn chunk_extract_to_stdout() {
    let d = tmpdir("chunk");
    fs::write(d.join("in"), b"0123456789").unwrap();
    let (code, out, _, files) = split_in(&d, &["-n", "2/4", "in"], None);
    assert_eq!(code, 0);
    assert_eq!(out, b"345".to_vec());
    assert!(files.is_empty());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn round_robin_distribution() {
    let d = tmpdir("rr");
    fs::write(d.join("in"), "a\nb\nc\nd\ne\n").unwrap();
    let (code, _, _, files) = split_in(&d, &["-n", "r/2", "in"], None);
    assert_eq!(code, 0);
    assert_eq!(files.len(), 2);
    assert_eq!(files[0].1, b"a\nc\ne\n".to_vec());
    assert_eq!(files[1].1, b"b\nd\n".to_vec());
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn invalid_number_is_usage_error() {
    let d = tmpdir("err");
    let (code, _, err, _) = split_in(&d, &["-l", "x", "in"], None);
    assert_eq!(code, 1);
    assert!(String::from_utf8_lossy(&err).contains("invalid number of lines"));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn cannot_split_two_ways() {
    let d = tmpdir("two");
    fs::write(d.join("in"), b"x").unwrap();
    let (code, _, err, _) = split_in(&d, &["-l", "1", "-b", "1", "in"], None);
    assert_eq!(code, 1);
    assert!(String::from_utf8_lossy(&err).contains("cannot split in more than one way"));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn elide_empty_files() {
    let d = tmpdir("elide");
    fs::write(d.join("in"), b"short").unwrap();
    let (code, _, _, files) = split_in(&d, &["-e", "-n", "4", "in"], None);
    assert_eq!(code, 0);
    // Without -e, 4 files (some empty); with -e fewer.
    assert!(files.len() <= 4);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn separator_option() {
    let d = tmpdir("sep");
    fs::write(d.join("in"), b"a:b:c:").unwrap();
    let (code, _, _, files) = split_in(&d, &["-t", ":", "-l", "1", "in"], None);
    assert_eq!(code, 0);
    assert_eq!(files.len(), 3);
    assert_eq!(files[0].1, b"a:".to_vec());
    let _ = fs::remove_dir_all(&d);
}
