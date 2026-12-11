//! split — split a file into pieces.
#![forbid(unsafe_code)]

/// Split data into chunks of `size` bytes.
pub fn split_bytes(data: &[u8], size: usize) -> Vec<Vec<u8>> {
    if size == 0 {
        return vec![data.to_vec()];
    }
    data.chunks(size).map(|c| c.to_vec()).collect()
}

/// Split lines into groups of `n` lines.
pub fn split_lines(lines: &[String], n: usize) -> Vec<Vec<String>> {
    if n == 0 {
        return vec![lines.to_vec()];
    }
    lines.chunks(n).map(|c| c.to_vec()).collect()
}

/// Generate output filename prefix + suffix.
pub fn output_name(prefix: &str, idx: usize, suffix_len: usize) -> String {
    format!("{prefix}{:0width$}", idx, width = suffix_len)
}
