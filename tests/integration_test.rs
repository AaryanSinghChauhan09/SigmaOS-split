use pretty_assertions::assert_eq;
use sigmaos_split::{output_name, split_bytes, split_lines};

#[test]
fn splits_bytes() {
    let chunks = split_bytes(b"abcdefghij", 4);
    assert_eq!(chunks.len(), 3);
    assert_eq!(chunks[0], b"abcd".to_vec());
    assert_eq!(chunks[2], b"ij".to_vec());
}

#[test]
fn splits_lines() {
    let lines: Vec<String> = (1..=5).map(|i| i.to_string()).collect();
    let groups = split_lines(&lines, 2);
    assert_eq!(groups.len(), 3);
    assert_eq!(groups[0].len(), 2);
}

#[test]
fn names_files() {
    assert_eq!(output_name("x", 0, 2), "x00");
    assert_eq!(output_name("x", 5, 2), "x05");
}
