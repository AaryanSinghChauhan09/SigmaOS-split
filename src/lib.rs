//! Faithful port of the GNU coreutils split(1): quotearg base,
//! xstrtoimax suffix parsing, suffix-name generation, and the
//! lines/bytes/line-bytes/chunk/rr split engines.
#![allow(missing_docs)]
// SAFETY: unsafe is confined to libc FFI (locale/errno/fs ops),
// matching the established SigmaOS port pattern.
#![allow(unsafe_code)]

use std::sync::OnceLock;

// ------------------------------------------------------------------
// Locale detection (gnulib gettext_quote / MB_CUR_MAX)
// ------------------------------------------------------------------

/// Whether the locale codeset is UTF-8 (single-byte locales get ''
/// quotes and per-byte isprint checks, like MB_CUR_MAX == 1).
pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // SAFETY: one-time locale probe at first use.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            let cs = libc::nl_langinfo(libc::CODESET);
            if cs.is_null() {
                return false;
            }
            let v = std::ffi::CStr::from_ptr(cs).to_string_lossy();
            let u = v.to_ascii_uppercase();
            u.contains("UTF-8") || u.contains("UTF8")
        }
    })
}

fn unibyte_locale() -> bool {
    !is_utf8_locale()
}

// ------------------------------------------------------------------
// quotearg: faithful port of quotearg_buffer_restyled for the styles
// pathchk needs (shell_escape+colon, shell_escape_always, locale).
// ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    /// Resolved shell_always_quoting_style (all shell styles resolve
    /// to this inside quotearg_buffer_restyled).
    ShellAlways,
    /// c_quoting_style (single-quote restyle).
    CQuote,
    /// locale_quoting_style.
    Locale,
}

struct QState {
    out: Vec<u8>,
    elide: bool,
    style: QStyle,
    escaping: bool,
    pending_shell_escape_end: bool,
    encountered_single_quote: bool,
    all_compat: bool,
    unibyte: bool,
    qtt_colon: bool,
}

impl QState {
    #[inline]
    fn store(&mut self, c: u8) {
        self.out.push(c);
    }

    /// START_ESC — Err means C `goto force_outer_quoting_style`.
    fn start_esc(&mut self) -> Result<(), ()> {
        if self.elide {
            return Err(());
        }
        self.escaping = true;
        if self.style == QStyle::ShellAlways && !self.pending_shell_escape_end {
            self.store(b'\'');
            self.store(b'$');
            self.store(b'\'');
            self.pending_shell_escape_end = true;
        }
        self.store(b'\\');
        Ok(())
    }

    /// END_ESC — runs before every store_c.
    fn end_esc(&mut self) {
        if self.pending_shell_escape_end && !self.escaping {
            self.store(b'\'');
            self.store(b'\'');
            self.pending_shell_escape_end = false;
        }
    }
}

/// UTF-8 quote marks for locale_quoting_style (gettext_quote fallback).
fn locale_quotes() -> (&'static [u8], &'static [u8]) {
    if is_utf8_locale() {
        ("\u{2018}".as_bytes(), "\u{2019}".as_bytes())
    } else {
        (b"'", b"'")
    }
}

/// scan one char / multibyte sequence: (length, printable)
fn scan_mb(arg: &[u8], i: usize, unibyte: bool) -> (usize, bool) {
    if unibyte {
        let c = arg[i];
        return (1, (0x20..=0x7e).contains(&c));
    }
    let rest = &arg[i..];
    match std::str::from_utf8(rest) {
        Ok(s) => {
            let ch = s.chars().next().unwrap();
            (ch.len_utf8(), is_c32print(ch))
        }
        Err(e) => {
            let v = e.valid_up_to();
            if v > 0 {
                let ch = std::str::from_utf8(&rest[..v])
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap();
                (ch.len_utf8(), is_c32print(ch))
            } else {
                (1, false)
            }
        }
    }
}

extern "C" {
    /// POSIX iswprint(3); wint_t is u32 on Linux.
    fn iswprint(wc: u32) -> i32;
}

/// gnulib c32isprint on glibc/Linux resolves to the system iswprint(3)
/// under the (already set) locale.
fn is_c32print(ch: char) -> bool {
    // SAFETY: iswprint is always safe to call; the locale was set by
    // is_utf8_locale() before any multibyte scan.
    unsafe { iswprint(ch as u32) != 0 }
}

/// Result of one quotearg_buffer_restyled pass: output bytes plus the
/// state variables that persist across C's `goto process_input`
/// re-run (pending_shell_escape_end, encountered_single_quote,
/// all_c_and_shell_quote_compat are declared before the label in
/// coreutils 9.4's quotearg.c and therefore carry over).
#[derive(Default)]
pub struct QResult {
    out: Vec<u8>,
    pending_end: bool,
    all_compat: bool,
    encountered_sq: bool,
}

/// One pass of quotearg_buffer_restyled.
/// `pending0` seeds pending_shell_escape_end (nonzero only on the
/// C-faithful re-run after the single-quote scan pass).
/// Err(()) == C `goto force_outer_quoting_style`.
fn quotearg_pass(
    arg: &[u8],
    elide: bool,
    style: QStyle,
    qtt_colon: bool,
    pending0: bool,
) -> Result<QResult, ()> {
    let n = arg.len();
    let (left_quote, right_quote) = if style == QStyle::Locale {
        locale_quotes()
    } else {
        (&b"'"[..], &b"'"[..])
    };
    // quote_string: c/shell styles use "'" (shell) or "\"" (c);
    // locale uses right_quote.
    let quote_string: &[u8] = match style {
        QStyle::CQuote => b"\"",
        QStyle::Locale => right_quote,
        _ => b"'",
    };
    // is_shell: C `quoting_style == shell_always_quoting_style` after
    // style resolution — true for both ShellAlways and CQuote? No:
    // CQuote is the literal c_quoting_style, not shell_always.
    let is_shell = style == QStyle::ShellAlways;

    let mut q = QState {
        out: Vec::new(),
        elide,
        style,
        escaping: false,
        pending_shell_escape_end: pending0,
        encountered_single_quote: false,
        all_compat: true,
        unibyte: unibyte_locale(),
        qtt_colon,
    };

    // ---- style-resolution switch ----
    match style {
        QStyle::CQuote => {
            if !elide {
                q.store(b'"');
            }
        }
        QStyle::Locale => {
            if !elide {
                for &b in left_quote {
                    q.store(b);
                }
            }
        }
        QStyle::ShellAlways => {
            if !elide {
                q.store(b'\'');
            }
        }
    }

    let mut i = 0usize;
    while i < n {
        q.escaping = false;
        let mut is_right_quote = false;
        // backslash_escapes && style != shell_always && quote_string_len
        // && memeq(arg+i, quote_string)
        if style != QStyle::ShellAlways
            && !quote_string.is_empty()
            && arg[i..].starts_with(quote_string)
        {
            if elide {
                return Err(());
            }
            is_right_quote = true;
        }

        let c = arg[i];
        let mut compat = false;
        let mut esc: Option<u8> = None;
        let mut mb: Option<(usize, bool)> = None;
        let mut pre: Option<&'static [u8]> = None;

        match c {
            0 => {
                q.start_esc()?;
                if style != QStyle::ShellAlways && i + 1 < n && arg[i + 1].is_ascii_digit() {
                    q.store(b'0');
                    q.store(b'0');
                }
                // c = '0' → store_c stores '0' after the escape prefix
                q.end_esc();
                q.store(b'0');
                if !compat {
                    q.all_compat = false;
                }
                i += 1;
                continue;
            }
            b'?' => {
                // trigraph split only for c_quoting_style with
                // QA_SPLIT_TRIGRAPHS — never set for our callers.
                if is_shell && elide {
                    return Err(());
                }
            }
            0x07 => esc = Some(b'a'),
            0x08 => esc = Some(b'b'),
            0x0c => esc = Some(b'f'),
            b'\n' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'n');
            }
            b'\r' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'r');
            }
            b'\t' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b't');
            }
            0x0b => esc = Some(b'v'),
            b'\\' => {
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    // goto store_c: raw backslash
                } else {
                    esc = Some(b'\\');
                }
            }
            b'{' | b'}' => {
                if n == 1 {
                    // isolated → falls into #/~ group → i==0 →
                    // space/special group
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b'#' | b'~' => {
                if i == 0 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b' ' => {
                compat = true;
                if is_shell && elide {
                    return Err(());
                }
            }
            b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'['
            | b'^' | b'`' | b'|' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            b'\'' => {
                q.encountered_single_quote = true;
                compat = true;
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    pre = Some(b"'\\'");
                    q.pending_shell_escape_end = false;
                }
            }
            b'%'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b']'
            | b'_'
            | b'a'..=b'z'
            | b':' => {
                compat = true;
            }
            _ => {
                mb = Some(scan_mb(arg, i, q.unibyte));
            }
        }

        if let Some((m, printable)) = mb {
            compat = printable;
            if 1 < m || (!printable) {
                // multibyte sequence or unprintable unibyte char
                let ilim = i + m;
                let mut j = i;
                let mut cc = arg[j];
                loop {
                    if !printable {
                        q.start_esc()?;
                        q.store(b'0' + (cc >> 6));
                        q.store(b'0' + ((cc >> 3) & 7));
                        cc = b'0' + (cc & 7);
                    } else if is_right_quote {
                        q.store(b'\\');
                        is_right_quote = false;
                    }
                    if ilim <= j + 1 {
                        break;
                    }
                    q.end_esc();
                    q.store(cc);
                    j += 1;
                    cc = arg[j];
                }
                q.end_esc();
                q.store(cc);
                if !compat {
                    q.all_compat = false;
                }
                i = j + 1;
                continue;
            }
        }

        // quote_these_too escape: consulted when
        // ((backslash_escapes && style != shell_always) || elide)
        // && quote_these_too && bit(c).  backslash_escapes and
        // quote_string_len are always true for our styles; only ':'
        // is ever flagged.
        if !is_right_quote && (!is_shell || elide) && q.qtt_colon && c == b':' {
            q.start_esc()?;
            q.end_esc();
            q.store(b':');
            if !compat {
                q.all_compat = false;
            }
            i += 1;
            continue;
        }

        if let Some(p) = pre {
            for &b in p {
                q.store(b);
            }
        }
        if esc.is_some() {
            q.start_esc()?;
        }
        q.end_esc();
        q.store(esc.unwrap_or(c));
        if !compat {
            q.all_compat = false;
        }
        i += 1;
    }

    if q.out.is_empty() && is_shell && elide {
        return Err(());
    }

    // closing quote_string
    if !elide {
        for &b in quote_string {
            q.store(b);
        }
    }
    Ok(QResult {
        out: q.out,
        pending_end: q.pending_shell_escape_end,
        all_compat: q.all_compat,
        encountered_sq: q.encountered_single_quote,
    })
}

/// Non-elide shell_always pass with the C-faithful single-quote
/// handling: a scan pass detects whether every character is compatible
/// with both C and shell quoting; if so the result is restyled to
/// c_quoting_style, otherwise the pass re-runs with
/// pending_shell_escape_end carried over from the scan.
fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, false, QStyle::CQuote, qtt_colon, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' in quote_these_too.
/// Used for file-name diagnostics (coreutils quotef).
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always_quoting_style — always '…' quoted,
/// restyled to "…" when a single quote is the only problem.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — always quoted, C-style escapes.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}
/// Mirrors gnulib `emit_ancillary_info`: returns true when the
/// effective LC_MESSAGES locale name starts with "en_" (English
/// locales suppress the --help translation-bugs line). Applies
/// `setlocale(LC_ALL, "")` first, like `initialize_main`.
pub fn lc_messages_is_en() -> bool {
    // SAFETY: setlocale with valid category and ""/NULL pointers is
    // always safe; the returned pointer is a static C string.
    unsafe {
        libc::setlocale(libc::LC_ALL, c"".as_ptr());
        let p = libc::setlocale(libc::LC_MESSAGES, std::ptr::null());
        if p.is_null() {
            return false;
        }
        std::ffi::CStr::from_ptr(p).to_bytes().starts_with(b"en_")
    }
}

use std::ffi::CStr;
#[cfg(unix)]
#[allow(dead_code)]
fn errno() -> i32 {
    // SAFETY: __errno_location is always available on Linux/glibc.
    unsafe { *libc::__errno_location() }
}

/// strerror(3) text for `errno`, matching error(3) output.
pub fn errno_str(e: i32) -> Vec<u8> {
    // SAFETY: strerror returns a pointer to a static C string.
    unsafe {
        let p = libc::strerror(e);
        if p.is_null() {
            Vec::new()
        } else {
            CStr::from_ptr(p).to_bytes().to_vec()
        }
    }
}

#[allow(dead_code)]
fn c_str(bytes: &[u8]) -> std::ffi::CString {
    std::ffi::CString::new(bytes).expect("argv strings cannot contain NUL")
}

/// Copy a possibly-null C string into owned bytes.
#[allow(dead_code)]
unsafe fn cstr_bytes(p: *const libc::c_char) -> Option<Vec<u8>> {
    if p.is_null() {
        None
    } else {
        Some(CStr::from_ptr(p).to_bytes().to_vec())
    }
}

// ==================================================================
// shell_escape (non-always) quoting — quotearg_n_style(1,
// shell_escape_quoting_style) for diagnose_leading_hyphen.
// ==================================================================

/// shell_escape_quoting_style without colon quoting: quotes only
/// when the name contains shell-special characters.
pub fn quote_shell(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, false, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

// ==================================================================
// split.c — support core
// ==================================================================

use std::ffi::CString;

fn cstring(b: &[u8]) -> CString {
    CString::new(b).unwrap_or_else(|_| CString::new("").unwrap())
}

fn full_write(fd: i32, mut buf: &[u8]) -> isize {
    let mut total = 0isize;
    while !buf.is_empty() {
        // SAFETY: write.
        let n = unsafe { libc::write(fd, buf.as_ptr() as *const _, buf.len()) } as isize;
        if n < 0 {
            let e = errno_val();
            if e == libc::EINTR {
                continue;
            }
            return if total == 0 { -1 } else { total };
        }
        if n == 0 {
            errno_set(libc::EIO);
            return -1;
        }
        total += n;
        buf = &buf[n as usize..];
    }
    total
}

fn errno_val() -> i32 {
    // SAFETY: __errno_location.
    unsafe { *libc::__errno_location() }
}
fn errno_set(e: i32) {
    // SAFETY: __errno_location.
    unsafe {
        *libc::__errno_location() = e;
    }
}

fn stderr_write(b: &[u8]) {
    // SAFETY: write stderr.
    unsafe {
        libc::write(libc::STDERR_FILENO, b.as_ptr() as *const _, b.len());
    }
}

fn stdout_write(b: &[u8]) {
    // SAFETY: write stdout.
    unsafe {
        libc::write(libc::STDOUT_FILENO, b.as_ptr() as *const _, b.len());
    }
}

const LOK: u8 = 0;
const LOVER: u8 = 1; // LONGINT_OVERFLOW
const LSFX: u8 = 2; // LONGINT_INVALID_SUFFIX_CHAR
const LINV: u8 = 4; // LONGINT_INVALID

/// gnulib xstrtol base-10 (signed), valid_suffixes semantics:
/// '0' entry enables iB/kB-style second suffixes for power letters.
/// Returns (value clamped to i64, err bits).
fn xstrtoimax_sp(s: &[u8], valid_suffixes: &[u8]) -> (i64, u8) {
    // strtoimax(s, &p, 10)
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        neg = s[i] == b'-';
        i += 1;
    }
    let mut tmp: i128 = 0;
    let mut ndig = 0usize;
    while i < s.len() && s[i].is_ascii_digit() {
        tmp = tmp.saturating_mul(10).saturating_add((s[i] - b'0') as i128);
        ndig += 1;
        i += 1;
    }
    let mut err = LOK;
    if ndig == 0 {
        // *p == s: if first char (of s, incl. ws/sign) is a valid
        // suffix → number is 1; else invalid.
        let c = s.first().copied().unwrap_or(0);
        if c != 0 && valid_suffixes.contains(&c) {
            return xstr_suffix_tail(valid_suffixes, s, 0, 1, LOK);
        }
        return (0, LINV);
    }
    // clamp like strtoimax + ERANGE
    let lim: i128 = if neg {
        i64::MAX as i128 + 1
    } else {
        i64::MAX as i128
    };
    if tmp > lim {
        err |= LOVER;
        tmp = lim;
    }
    if neg {
        tmp = -tmp;
    }
    xstr_suffix_tail(valid_suffixes, s, i, tmp, err)
}

/// Suffix processing for tail s[pos..] with parsed value tmp.
fn xstr_suffix_tail(
    valid_suffixes: &[u8],
    s: &[u8],
    pos: usize,
    tmp: i128,
    mut err: u8,
) -> (i64, u8) {
    if pos >= s.len() {
        return (clamp_i64(tmp), err);
    }
    let c = s[pos];
    if !valid_suffixes.contains(&c) {
        return (clamp_i64(tmp), err | LSFX);
    }
    let mut base: i128 = 1024;
    let mut suffixes = 1usize;
    let powish = matches!(
        c,
        b'E' | b'G'
            | b'g'
            | b'k'
            | b'K'
            | b'M'
            | b'm'
            | b'P'
            | b'Q'
            | b'R'
            | b'T'
            | b't'
            | b'Y'
            | b'Z'
    );
    if powish && valid_suffixes.contains(&b'0') && pos + 1 < s.len() {
        match s[pos + 1] {
            b'i' => {
                if pos + 2 < s.len() && s[pos + 2] == b'B' {
                    suffixes += 2;
                }
            }
            b'B' | b'D' => {
                base = 1000;
                suffixes += 1;
            }
            _ => {}
        }
    }
    // multiplier
    let mut mul: i128 = 1;
    let mut is_pow = false;
    let mut pexp = 0u32;
    match c {
        b'b' => mul = 512,
        b'B' => mul = 1024, // obsolescent first-suffix 'B'
        b'c' => mul = 1,
        b'w' => mul = 2,
        b'E' => {
            is_pow = true;
            pexp = 6;
        }
        b'G' | b'g' => {
            is_pow = true;
            pexp = 3;
        }
        b'k' | b'K' => {
            is_pow = true;
            pexp = 1;
        }
        b'M' | b'm' => {
            is_pow = true;
            pexp = 2;
        }
        b'P' => {
            is_pow = true;
            pexp = 5;
        }
        b'Q' => {
            is_pow = true;
            pexp = 10;
        }
        b'R' => {
            is_pow = true;
            pexp = 9;
        }
        b'T' | b't' => {
            is_pow = true;
            pexp = 4;
        }
        b'Y' => {
            is_pow = true;
            pexp = 8;
        }
        b'Z' => {
            is_pow = true;
            pexp = 7;
        }
        _ => return (clamp_i64(tmp), err | LSFX),
    }
    let mut oflow = false;
    let result = if is_pow {
        let mut m: i128 = 1;
        for _ in 0..pexp {
            m = m.saturating_mul(base);
        }
        bkm_mul(tmp, m, &mut oflow)
    } else {
        bkm_mul(tmp, mul, &mut oflow)
    };
    if oflow {
        err |= LOVER;
    }
    let next = pos + suffixes;
    if next < s.len() {
        err |= LSFX;
    }
    (clamp_i64(result), err)
}

/// bkm_scale: multiply with i64-range overflow → saturate + flag.
fn bkm_mul(tmp: i128, mul: i128, of: &mut bool) -> i128 {
    if mul == 0 {
        return 0;
    }
    let lim = i64::MAX as i128;
    let limn = i64::MIN as i128;
    if tmp == 0 {
        return 0;
    }
    // tmp*mul may overflow i128? mul ≤ 1024^10 ≈ 2^100 fits i128;
    // tmp ≤ 2^63 → product ≤ 2^163 overflows i128 → use checked on
    // reduced form: divide first when possible? GNU bkm_scale uses
    // __int128? It uses intprops: checks tmp > max/mul etc.
    let max_abs = if tmp < 0 { limn } else { lim };
    // Compare |tmp| > |max_abs / mul| carefully with signs.
    let q = max_abs / mul; // trunc toward zero
    let r = max_abs % mul;
    // |tmp| > |q| or (==|q| and sign mismatch on remainder)
    let at = tmp.abs();
    let limabs = max_abs.abs();
    let qq = limabs / mul.abs();
    let rr = limabs % mul.abs();
    if at > qq || (at == qq && rr != 0 && tmp.signum() != max_abs.signum()) {
        *of = true;
        return if tmp < 0 { limn } else { lim };
    }
    let _ = (q, r);
    tmp.saturating_mul(mul)
}

fn clamp_i64(v: i128) -> i64 {
    if v > i64::MAX as i128 {
        i64::MAX
    } else if v < i64::MIN as i128 {
        i64::MIN
    } else {
        v as i64
    }
}

// xdectoimax/xdectoumax shared core (__xnumtoint):
/// parse base-10 with suffixes, range-check, die on error.
/// `signed` selects intmax vs uintmax semantics for range errno.
fn xnumtoint_die(
    prog: &[u8],
    s: &[u8],
    min: i64,
    max: i64,
    suffixes: &[u8],
    msg: &[u8],
    unsigned: bool,
) -> i64 {
    // unsigned rejects leading '-' like gnulib __xstrtol.
    let e;
    let n;
    if unsigned {
        let mut i = 0;
        while i < s.len() && s[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < s.len() && s[i] == b'-' {
            e = LINV;
            n = 0;
        } else {
            let (nv, ev) = xstrtoimax_sp(s, suffixes);
            n = nv;
            e = ev;
        }
    } else {
        let (nv, ev) = xstrtoimax_sp(s, suffixes);
        n = nv;
        e = ev;
    }
    let mut errno_v: i32;
    if e == LOK {
        if n < min || n > max {
            // heuristic: huge magnitude → EOVERFLOW else ERANGE
            if n > i32::MAX as i64 / 2 || (!unsigned && n < i32::MIN as i64 / 2) {
                errno_v = libc::EOVERFLOW;
            } else {
                errno_v = libc::ERANGE;
            }
        } else {
            return n;
        }
    } else if e == LOVER {
        errno_v = libc::EOVERFLOW;
    } else {
        errno_v = 0;
    }
    // error(EXIT_FAILURE, errno==EINVAL?0:errno, "%s: %s", msg, quote(arg))
    let q = quote_locale(s);
    let mut body = msg.to_vec();
    body.extend_from_slice(b": ");
    body.extend_from_slice(&q);
    if errno_v == libc::EINVAL {
        errno_v = 0;
    }
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(&body);
    if errno_v != 0 {
        m.extend_from_slice(b": ");
        m.extend_from_slice(&errno_str(errno_v));
    }
    m.push(b'\n');
    stderr_write(&m);
    std::process::exit(1);
}

/// xdectoimax(s, min, max, suffixes, msg).
fn xdectoimax_sp(prog: &[u8], s: &[u8], min: i64, max: i64, suffixes: &[u8], msg: &[u8]) -> i64 {
    xnumtoint_die(prog, s, min, max, suffixes, msg, false)
}

/// xdectoumax(s, min, max, suffixes, msg).
#[allow(dead_code)]
fn xdectoumax_sp(prog: &[u8], s: &[u8], min: i64, max: i64, suffixes: &[u8], msg: &[u8]) -> i64 {
    xnumtoint_die(prog, s, min, max, suffixes, msg, true)
}

/// strtoint_die: error(EXIT_FAILURE, errno==EINVAL?0:errno,
/// "%s: %s", msgid, quote(arg)).
fn strtoint_die(prog: &[u8], msgid: &[u8], arg: &[u8], e: u8) -> ! {
    let errno_v = if e == LOVER { libc::ERANGE } else { 0 };
    let q = quote_locale(arg);
    let mut body = msgid.to_vec();
    body.extend_from_slice(b": ");
    body.extend_from_slice(&q);
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(&body);
    if errno_v != 0 {
        m.extend_from_slice(b": ");
        m.extend_from_slice(&errno_str(errno_v));
    }
    m.push(b'\n');
    stderr_write(&m);
    std::process::exit(1);
}

/// parse_n_units: positive intmax with multipliers.
fn parse_n_units(prog: &[u8], arg: &[u8], multipliers: &[u8], msgid: &[u8]) -> i64 {
    let (n, e) = xstrtoimax_sp(arg, multipliers);
    // OVERFLOW_OK = overflow allowed; n<1 invalid
    if (e & !LOVER) != 0 || n < 1 {
        strtoint_die(prog, msgid, arg, e);
    }
    n
}

/// xstrtoimax with endptr for parse_chunk (suffixes="").
/// Returns (value, err, endpos) where endpos is the index of the
/// first unparsed byte (strtol endptr semantics).
fn xstrtoimax_end(s: &[u8]) -> (i64, u8, usize) {
    let mut i = 0;
    while i < s.len() && s[i].is_ascii_whitespace() {
        i += 1;
    }
    let start_digits = i;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        i += 1;
    }
    let mut tmp: i128 = 0;
    let mut ndig = 0usize;
    while i < s.len() && s[i].is_ascii_digit() {
        tmp = tmp.saturating_mul(10).saturating_add((s[i] - b'0') as i128);
        ndig += 1;
        i += 1;
    }
    if ndig == 0 {
        // strtol endptr = s (start)
        return (0, LINV, 0);
    }
    let endpos = i;
    let neg = s[start_digits] == b'-';
    let lim: i128 = if neg {
        i64::MAX as i128 + 1
    } else {
        i64::MAX as i128
    };
    let mut err = LOK;
    if tmp > lim {
        err |= LOVER;
        tmp = lim;
    }
    if neg {
        tmp = -tmp;
    }
    // suffixes="" → any remaining char is invalid suffix
    if endpos < s.len() {
        err |= LSFX;
    }
    (clamp_i64(tmp), err, endpos)
}

/// parse_chunk(k_units, n_units, arg).
fn parse_chunk(prog: &[u8], arg: &[u8]) -> (i64, i64) {
    let (mut n, e, endpos) = xstrtoimax_end(arg);
    if e == LSFX && endpos < arg.len() && arg[endpos] == b'/' {
        let k = n;
        n = parse_n_units(prog, &arg[endpos + 1..], b"", b"invalid number of chunks");
        if !(0 < k && k <= n) {
            // invalid chunk number: quote_mem(arg, argend-arg)
            let sub = &arg[..endpos];
            let q = quote_locale(sub);
            let mut body = b"invalid chunk number: ".to_vec();
            body.extend_from_slice(&q);
            let mut m = prog.to_vec();
            m.extend_from_slice(b": ");
            m.extend_from_slice(&body);
            m.push(b'\n');
            stderr_write(&m);
            std::process::exit(1);
        }
        (k, n)
    } else if !(e <= LOVER && 0 < n) {
        strtoint_die(prog, b"invalid number of chunks", arg, e);
    } else {
        (0, n)
    }
}

fn usable_st_size(st: &libc::stat) -> bool {
    (st.st_mode & libc::S_IFMT) == libc::S_IFREG
}

fn same_inode(a: &libc::stat, b: &libc::stat) -> bool {
    a.st_dev == b.st_dev && a.st_ino == b.st_ino
}

fn io_blksize(st: &libc::stat) -> usize {
    if st.st_blksize > 0 {
        st.st_blksize as usize
    } else {
        512
    }
}

const SYS_BUFSIZE_MAX: usize = 0x7ff0_0000;

// ==================================================================
// split.c — runtime state + file naming + output
// ==================================================================

#[derive(Clone, Copy, PartialEq)]
enum SplitType {
    Undef,
    Bytes,
    BytesLines,
    Lines,
    Digits,
    ChunkBytes,
    ChunkLines,
    Rr,
}

pub struct Split {
    prog: Vec<u8>,
    infile: Vec<u8>,
    outbase: Vec<u8>,
    suffix_length: usize,
    suffix_auto: bool,
    suffix_alphabet: Vec<u8>,
    numeric_suffix_start: Option<Vec<u8>>,
    additional_suffix: Option<Vec<u8>>,
    verbose: bool,
    elide_empty_files: bool,
    unbuffered: bool,
    eolchar: i32, // -1 until resolved
    split_type: SplitType,
    n_units: i64,
    k_units: i64,
    filter_command: Option<Vec<u8>>,
    in_blk_size: usize,
    // output state
    outfile: Option<Vec<u8>>,
    sufindex: Vec<usize>,
    outbase_length: usize,
    addsuf_length: usize,
    output_desc: i32,
    filter_pid: i32,
    open_pipes: Vec<i32>,
    default_sigpipe: bool,
    in_stat: libc::stat,
    /// Buffered stdout diagnostics (GNU stdio stdout): verbose
    /// "creating file"/"executing with FILE=" messages are flushed
    /// at exit, after any direct fd writes (filter children).
    verbose_buf: std::cell::RefCell<Vec<u8>>,
}

fn last_component(p: &[u8]) -> &[u8] {
    let i = p
        .iter()
        .rposition(|&c| c == b'/')
        .map(|x| x + 1)
        .unwrap_or(0);
    &p[i..]
}

impl Split {
    fn new(prog: Vec<u8>) -> Self {
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        unsafe { libc::fstat(libc::STDIN_FILENO, &mut st) };
        Split {
            prog,
            infile: b"-".to_vec(),
            outbase: b"x".to_vec(),
            suffix_length: 0,
            suffix_auto: true,
            suffix_alphabet: b"abcdefghijklmnopqrstuvwxyz".to_vec(),
            numeric_suffix_start: None,
            additional_suffix: None,
            verbose: false,
            elide_empty_files: false,
            unbuffered: false,
            eolchar: -1,
            split_type: SplitType::Undef,
            n_units: 0,
            k_units: 0,
            filter_command: None,
            in_blk_size: 0,
            outfile: None,
            sufindex: Vec::new(),
            outbase_length: 0,
            addsuf_length: 0,
            output_desc: -1,
            filter_pid: 0,
            open_pipes: Vec::new(),
            default_sigpipe: false,
            in_stat: st,
            verbose_buf: std::cell::RefCell::new(Vec::new()),
        }
    }

    /// Buffered stdout write for verbose diagnostics (stdio model).
    fn vout(&self, bytes: &[u8]) {
        let mut b = self.verbose_buf.borrow_mut();
        b.extend_from_slice(bytes);
        // glibc flushes when the buffer fills (~st_blksize); approximate
        // with 4096 so huge --verbose runs still interleave correctly.
        if b.len() >= 4096 {
            stdout_write(&b);
            b.clear();
        }
    }

    /// Flush remaining buffered stdout diagnostics.
    fn vout_flush(&self) {
        let mut b = self.verbose_buf.borrow_mut();
        if !b.is_empty() {
            stdout_write(&b);
            b.clear();
        }
    }

    /// error(status, errnum, fmt-args-preformatted).
    fn fail(&self, code: i32, body: &[u8], err: i32) -> ! {
        self.vout_flush();
        let mut m = self.prog.clone();
        m.extend_from_slice(b": ");
        m.extend_from_slice(body);
        if err != 0 {
            m.extend_from_slice(b": ");
            m.extend_from_slice(&errno_str(err));
        }
        m.push(b'\n');
        stderr_write(&m);
        std::process::exit(code);
    }

    fn usage_fail(&self) -> ! {
        let mut m = b"Try '".to_vec();
        m.extend_from_slice(&self.prog);
        m.extend_from_slice(b" --help' for more information.\n");
        stderr_write(&m);
        std::process::exit(1);
    }

    /// set_suffix_length(n_units, split_type).
    fn set_suffix_length(&mut self, n_units: i64) {
        const DEFAULT_SUFFIX_LENGTH: usize = 2;
        let mut needed = 0usize;

        if self.numeric_suffix_start.is_some() {
            self.suffix_auto = false;
        }

        let is_chunk = matches!(
            self.split_type,
            SplitType::ChunkBytes | SplitType::ChunkLines | SplitType::Rr
        );
        if is_chunk {
            let mut n_units_end = n_units - 1;
            if let Some(start) = &self.numeric_suffix_start {
                let (ns, e) = xstrtoimax_sp(start, b"");
                if e == 0 && ns < n_units {
                    n_units_end = n_units_end.saturating_add(ns);
                    if n_units_end < 0 {
                        n_units_end = i64::MAX;
                    }
                }
            }
            let alen = self.suffix_alphabet.len() as i64;
            let mut v = n_units_end;
            loop {
                needed += 1;
                v /= alen;
                if v == 0 {
                    break;
                }
            }
            self.suffix_auto = false;
        }

        if self.suffix_length != 0 {
            // set by user
            if (self.suffix_length as i64) < needed as i64 {
                let mut body = b"the suffix length needs to be at least ".to_vec();
                body.extend_from_slice(needed.to_string().as_bytes());
                self.fail(1, &body, 0);
            }
            self.suffix_auto = false;
            return;
        }
        self.suffix_length = needed.max(DEFAULT_SUFFIX_LENGTH);
    }

    /// next_file_name(): allocate first name or increment suffix.
    fn next_file_name(&mut self) {
        if self.outfile.is_none() {
            // Allocate and initialize the first file name.
            self.outbase_length = self.outbase.len();
            self.addsuf_length = self
                .additional_suffix
                .as_ref()
                .map(|s| s.len())
                .unwrap_or(0);
            let mut name = Vec::new();
            name.extend_from_slice(&self.outbase);
            name.extend(std::iter::repeat(self.suffix_alphabet[0]).take(self.suffix_length));
            if let Some(a) = &self.additional_suffix {
                name.extend_from_slice(a);
            }
            self.outfile = Some(name);
            self.sufindex = vec![0usize; self.suffix_length];
            if let Some(start) = &self.numeric_suffix_start {
                // copy start into tail of suffix; indices likewise
                let slen = self.suffix_length;
                let ilen = start.len();
                let bytes = self.outfile.as_mut().unwrap();
                for j in 0..ilen {
                    let d = start[j];
                    bytes[self.outbase_length + slen - ilen + j] = d;
                    self.sufindex[slen - ilen + j] = (d - b'0') as usize;
                }
            }
            self.check_name_len();
        } else {
            // Increment the suffix in place, widening when exhausted
            // and suffix_auto is set.
            let alen = self.suffix_alphabet.len();
            let mut i = self.suffix_length;
            while i > 0 {
                i -= 1;
                self.sufindex[i] += 1;
                if self.suffix_auto && i == 0 && self.sufindex[0] + 1 >= alen {
                    self.widen_name();
                    return;
                }
                let ch = self
                    .suffix_alphabet
                    .get(self.sufindex[i])
                    .copied()
                    .unwrap_or(0);
                {
                    let name = self.outfile.as_mut().unwrap();
                    name[self.outbase_length + i] = ch;
                }
                if ch != 0 {
                    return;
                }
                self.sufindex[i] = 0;
                let name = self.outfile.as_mut().unwrap();
                name[self.outbase_length + i] = self.suffix_alphabet[0];
            }
            self.fail(1, b"output file suffixes exhausted", 0);
        }
    }

    /// new_name with widen=true: fold last alphabet char into prefix,
    /// grow suffix by one, reset suffix to alphabet[0]s.
    fn widen_name(&mut self) {
        let appended = self
            .suffix_alphabet
            .get(self.sufindex[0])
            .copied()
            .unwrap_or(0);
        // outfile[outbase_length] = suffix_alphabet[sufindex[0]]
        self.outbase.push(appended);
        self.outbase_length += 1;
        self.suffix_length += 1;
        let mut name = Vec::new();
        name.extend_from_slice(&self.outbase);
        name.extend(std::iter::repeat(self.suffix_alphabet[0]).take(self.suffix_length));
        if let Some(a) = &self.additional_suffix {
            name.extend_from_slice(a);
        }
        self.outfile = Some(name);
        self.sufindex = vec![0usize; self.suffix_length];
        self.check_name_len();
    }

    fn check_name_len(&self) {
        // pathconf(dir, _PC_NAME_MAX) — NAME_MAX is 255 on Linux filesystems.
        let name = self.outfile.as_ref().unwrap();
        let last = last_component(name);
        if last.len() > 255 {
            let q = quotef(name);
            self.fail(1, &q, libc::ENAMETOOLONG);
        }
    }

    /// create(name) → fd (or filter pipe write end).
    fn create(&mut self, name: &[u8]) -> i32 {
        if self.filter_command.is_none() {
            if self.verbose {
                let mut m = b"creating file ".to_vec();
                m.extend_from_slice(&quoteaf(name));
                m.push(b'\n');
                self.vout(&m);
            }
            let c = cstring(name);
            // SAFETY: open.
            let mut fd = unsafe {
                libc::open(
                    c.as_ptr(),
                    libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
                    0o666,
                )
            };
            if fd < 0 && errno_val() == libc::EEXIST {
                // SAFETY: open.
                fd = unsafe { libc::open(c.as_ptr(), libc::O_WRONLY | libc::O_CREAT, 0o666) };
                if fd < 0 {
                    return -1;
                }
                let mut st: libc::stat = unsafe { std::mem::zeroed() };
                // SAFETY: fstat.
                if unsafe { libc::fstat(fd, &mut st) } != 0 {
                    let q = quoteaf(name);
                    let mut b = b"failed to stat ".to_vec();
                    b.extend_from_slice(&q);
                    self.fail(1, &b, errno_val());
                }
                if same_inode(&self.in_stat, &st) {
                    let q = quoteaf(name);
                    let mut b = Vec::new();
                    b.extend_from_slice(&q);
                    b.extend_from_slice(b" would overwrite input; aborting");
                    self.fail(1, &b, 0);
                }
                let regularish = usable_st_size(&st);
                if !(regularish && st.st_size == 0) {
                    // SAFETY: ftruncate.
                    if unsafe { libc::ftruncate(fd, 0) } != 0 && regularish {
                        let q = quotef(name);
                        let mut b = q;
                        b.extend_from_slice(b": error truncating");
                        self.fail(1, &b, errno_val());
                    }
                }
            } else if fd < 0 {
                return -1;
            }
            fd
        } else {
            self.create_filter(name)
        }
    }

    fn create_filter(&mut self, name: &[u8]) -> i32 {
        let mut fds = [0i32; 2];
        // SAFETY: pipe.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            self.fail(1, b"failed to create pipe", errno_val());
        }
        let file_c = cstring(name);
        let file_env = cstring(b"FILE");
        // SAFETY: setenv.
        if unsafe { libc::setenv(file_env.as_ptr(), file_c.as_ptr(), 1) } != 0 {
            self.fail(1, b"failed to set FILE environment variable", errno_val());
        }
        if self.verbose {
            let mut m = b"executing with FILE=".to_vec();
            m.extend_from_slice(&quotef(name));
            m.push(b'\n');
            self.vout(&m);
        }
        // SAFETY: fork.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // child: close prior pipes, dup read end to stdin, exec shell.
            for &p in &self.open_pipes {
                // SAFETY: close.
                unsafe { libc::close(p) };
            }
            // SAFETY: close write end.
            unsafe { libc::close(fds[1]) };
            if fds[0] != libc::STDIN_FILENO {
                // SAFETY: dup2.
                unsafe {
                    libc::dup2(fds[0], libc::STDIN_FILENO);
                    libc::close(fds[0]);
                }
            }
            if self.default_sigpipe {
                // SAFETY: signal.
                unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
            }
            let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
            let shell_c = cstring(shell.as_bytes());
            let cmd = self.filter_command.clone().unwrap_or_default();
            let cmd_c = cstring(&cmd);
            let base = last_component(shell.as_bytes());
            let base_c = cstring(base);
            // SAFETY: execl.
            unsafe {
                libc::execl(
                    shell_c.as_ptr(),
                    base_c.as_ptr(),
                    c"-c".as_ptr(),
                    cmd_c.as_ptr(),
                    std::ptr::null::<libc::c_char>(),
                );
            }
            // execl failed — GNU error()s here (child exits 1 via
            // exit_failure).  Emit same message then exit.
            let e = errno_val();
            let mut m = self.prog.clone();
            m.extend_from_slice(b": failed to run command: \"");
            m.extend_from_slice(shell.as_bytes());
            m.extend_from_slice(b" -c ");
            m.extend_from_slice(&cmd);
            m.extend_from_slice(b"\": ");
            m.extend_from_slice(&errno_str(e));
            m.push(b'\n');
            stderr_write(&m);
            std::process::exit(1);
        }
        if pid < 0 {
            self.fail(1, b"fork system call failed", errno_val());
        }
        // SAFETY: close read end.
        unsafe {
            libc::close(fds[0]);
        }
        self.filter_pid = pid;
        self.open_pipes.push(fds[1]);
        fds[1]
    }

    /// closeout(fp=null, fd, pid, name).
    fn closeout(&mut self, fd: i32, pid: i32, name: &[u8]) {
        if fd >= 0 {
            // SAFETY: close.
            if unsafe { libc::close(fd) } != 0 {
                let e = errno_val();
                if !(self.filter_command.is_some() && e == libc::EPIPE) {
                    let q = quotef(name);
                    self.fail(1, &q, e);
                }
            }
            if let Some(pos) = self.open_pipes.iter().position(|&p| p == fd) {
                let last = self.open_pipes.len() - 1;
                self.open_pipes.swap(pos, last);
                self.open_pipes.pop();
            }
        }
        if pid > 0 {
            let mut wstatus: i32 = 0;
            // SAFETY: waitpid.
            if unsafe { libc::waitpid(pid, &mut wstatus, 0) } < 0 {
                self.fail(1, b"waiting for child process", errno_val());
            } else if libc::WIFSIGNALED(wstatus) {
                let sig = libc::WTERMSIG(wstatus);
                if sig != libc::SIGPIPE {
                    let signame = sig2str_name(sig);
                    let q = quotef(name);
                    let cmd = self.filter_command.clone().unwrap_or_default();
                    let mut b = b"with FILE=".to_vec();
                    b.extend_from_slice(&q);
                    b.extend_from_slice(b", signal ");
                    b.extend_from_slice(&signame);
                    b.extend_from_slice(b" from command: ");
                    b.extend_from_slice(&cmd);
                    self.fail(128 + sig, &b, 0);
                }
            } else if libc::WIFEXITED(wstatus) {
                let ex = libc::WEXITSTATUS(wstatus);
                if ex != 0 {
                    let q = quotef(name);
                    let cmd = self.filter_command.clone().unwrap_or_default();
                    let mut b = b"with FILE=".to_vec();
                    b.extend_from_slice(&q);
                    b.extend_from_slice(b", exit ");
                    b.extend_from_slice(ex.to_string().as_bytes());
                    b.extend_from_slice(b" from command: ");
                    b.extend_from_slice(&cmd);
                    self.fail(ex, &b, 0);
                }
            } else {
                let mut b = b"unknown status from command (0x".to_vec();
                b.extend_from_slice(format!("{:X}", wstatus as u32).as_bytes());
                b.extend_from_slice(b")");
                self.fail(1, &b, 0);
            }
        }
    }

    /// cwrite(new_file_flag, bp: Option<&[u8]>, bytes).
    /// `None` = C nullptr (0 bytes, elidable); `Some(b)` = non-null.
    fn cwrite(&mut self, new_file_flag: bool, bp: Option<&[u8]>, bytes: usize) -> bool {
        if new_file_flag {
            if bp.is_none() && bytes == 0 && self.elide_empty_files {
                return true;
            }
            let name = self.outfile.clone().unwrap_or_default();
            let fd = self.output_desc;
            let pid = self.filter_pid;
            self.closeout(fd, pid, &name);
            self.filter_pid = 0;
            self.next_file_name();
            let name = self.outfile.clone().unwrap_or_default();
            let fd = self.create(&name);
            self.output_desc = fd;
            if fd < 0 {
                let q = quotef(&name);
                self.fail(1, &q, errno_val());
            }
        }
        let data = bp.unwrap_or(&[]);
        if full_write(self.output_desc, data) == bytes as isize {
            return true;
        }
        let e = errno_val();
        if !(self.filter_command.is_some() && e == libc::EPIPE) {
            let name = self.outfile.clone().unwrap_or_default();
            let q = quotef(&name);
            self.fail(1, &q, e);
        }
        false
    }
}

fn sig2str_name(sig: i32) -> Vec<u8> {
    // GNU sig2str names; fall back to number.
    let names: &[(i32, &[u8])] = &[
        (libc::SIGHUP, b"HUP"),
        (libc::SIGINT, b"INT"),
        (libc::SIGQUIT, b"QUIT"),
        (libc::SIGILL, b"ILL"),
        (libc::SIGTRAP, b"TRAP"),
        (libc::SIGABRT, b"ABRT"),
        (libc::SIGBUS, b"BUS"),
        (libc::SIGFPE, b"FPE"),
        (libc::SIGKILL, b"KILL"),
        (libc::SIGUSR1, b"USR1"),
        (libc::SIGSEGV, b"SEGV"),
        (libc::SIGUSR2, b"USR2"),
        (libc::SIGPIPE, b"PIPE"),
        (libc::SIGALRM, b"ALRM"),
        (libc::SIGTERM, b"TERM"),
        (libc::SIGSTKFLT, b"STKFLT"),
        (libc::SIGCHLD, b"CHLD"),
        (libc::SIGCONT, b"CONT"),
        (libc::SIGSTOP, b"STOP"),
        (libc::SIGTSTP, b"TSTP"),
        (libc::SIGTTIN, b"TTIN"),
        (libc::SIGTTOU, b"TTOU"),
        (libc::SIGURG, b"URG"),
        (libc::SIGXCPU, b"XCPU"),
        (libc::SIGXFSZ, b"XFSZ"),
        (libc::SIGVTALRM, b"VTALRM"),
        (libc::SIGPROF, b"PROF"),
        (libc::SIGWINCH, b"WINCH"),
        (libc::SIGIO, b"IO"),
        (libc::SIGPWR, b"PWR"),
        (libc::SIGSYS, b"SYS"),
    ];
    for &(s, n) in names {
        if s == sig {
            let mut v = b"SIG".to_vec();
            v.extend_from_slice(n);
            return v;
        }
    }
    sig.to_string().into_bytes()
}

// ==================================================================
// split.c — input sizing + ofile_open
// ==================================================================

/// copy_to_tmpfile(fd, buf, bufsize): copy remaining input to a
/// temp file, dup2 it back onto fd, return bytes copied.
fn copy_to_tmpfile(fd: i32, buf: &mut [u8], bufsize: usize) -> isize {
    // SAFETY: tmpfile.
    let tmp = unsafe { libc::tmpfile() };
    if tmp.is_null() {
        return -1;
    }
    let mut copied: i64 = 0;
    loop {
        // SAFETY: read.
        let r = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut _, bufsize) as isize };
        if r <= 0 {
            if r < 0 {
                unsafe { libc::fclose(tmp) };
                return -1;
            }
            break;
        }
        // SAFETY: fwrite.
        let w = unsafe { libc::fwrite(buf.as_ptr() as *const _, 1, r as usize, tmp) };
        if w != r as usize {
            unsafe { libc::fclose(tmp) };
            return -1;
        }
        copied = copied.saturating_add(r as i64);
    }
    // SAFETY: fileno.
    let tfd = unsafe { libc::fileno(tmp) };
    // SAFETY: dup2.
    if unsafe { libc::dup2(tfd, fd) } < 0 {
        unsafe { libc::fclose(tmp) };
        return -1;
    }
    // SAFETY: fclose.
    if unsafe { libc::fclose(tmp) } != 0 {
        return -1;
    }
    copied as isize
}

/// input_file_size(fd, st, buf, bufsize).
fn input_file_size(fd: i32, st: &libc::stat, buf: &mut [u8], bufsize: usize) -> isize {
    let mut size: usize = 0;
    loop {
        // SAFETY: read into buf[size..bufsize].
        let n = unsafe {
            libc::read(fd, buf.as_mut_ptr().add(size) as *mut _, bufsize - size) as isize
        };
        if n <= 0 {
            if n < 0 {
                return -1;
            }
            return size as isize;
        }
        size += n as usize;
        if size >= bufsize {
            break;
        }
    }

    let mut cur: i64;
    let mut end: i64;
    // SAFETY: lseek.
    cur = unsafe { libc::lseek(fd, 0, libc::SEEK_CUR) };
    // SAFETY: lseek.
    end = unsafe { libc::lseek(fd, 0, libc::SEEK_END) };
    let _ = &mut cur;
    if (usable_st_size(st) && st.st_size >= 0 && st.st_size < size as i64)
        || cur < 0
        || cur < size as i64
        || end < 0
    {
        let mut tmpbuf = vec![0u8; bufsize];
        end = copy_to_tmpfile(fd, &mut tmpbuf, bufsize) as i64;
        if end < 0 {
            return -1;
        }
        cur = 0;
    }

    if end == i64::MAX {
        errno_set(libc::EOVERFLOW);
        return -1;
    }
    if cur < end {
        let add = end - cur;
        if add > i64::MAX - size as i64 {
            errno_set(libc::EOVERFLOW);
            return -1;
        }
        size = (size as i64 + add) as usize;
    }
    if cur < end {
        // SAFETY: lseek.
        if unsafe { libc::lseek(fd, cur, libc::SEEK_SET) } < 0 {
            return -1;
        }
    }
    size as isize
}

/// ofile_open(files, i_check, nfiles) → file_limit bool.
fn ofile_open(sp: &mut Split, files: &mut [OfFile], i_check: usize) -> bool {
    let nfiles = files.len();
    let mut file_limit = false;
    if files[i_check].ofd <= -1 {
        let mut i_reopen = if i_check != 0 {
            i_check - 1
        } else {
            nfiles - 1
        };
        loop {
            let fd = if files[i_check].ofd == -1 {
                sp.create(&files[i_check].name.clone())
            } else {
                // OFD_APPEND: reopen with O_WRONLY|O_APPEND|O_NONBLOCK
                let c = cstring(&files[i_check].name);
                // SAFETY: open.
                unsafe {
                    libc::open(
                        c.as_ptr(),
                        libc::O_WRONLY | libc::O_APPEND | libc::O_NONBLOCK,
                        0,
                    )
                }
            };
            if fd >= 0 {
                files[i_check].ofd = fd;
                // capture filter pid for this file
                files[i_check].opid = sp.filter_pid;
                sp.filter_pid = 0;
                break;
            }
            let e = errno_val();
            if !(e == libc::EMFILE || e == libc::ENFILE) {
                let nm = files[i_check].name.clone();
                let q = quotef(&nm);
                sp.fail(1, &q, e);
            }
            file_limit = true;
            // search backwards for an open file to close
            while files[i_reopen].ofd < 0 {
                i_reopen = if i_reopen != 0 {
                    i_reopen - 1
                } else {
                    nfiles - 1
                };
                if i_reopen == i_check {
                    let nm = files[i_check].name.clone();
                    let q = quotef(&nm);
                    sp.fail(1, &q, e);
                }
            }
            // fclose(files[i_reopen].ofile) — we have no stdio buffer;
            // close fd and mark OFD_APPEND.
            let fd2 = files[i_reopen].ofd;
            // SAFETY: close.
            if unsafe { libc::close(fd2) } != 0 {
                let nm = files[i_reopen].name.clone();
                let q = quotef(&nm);
                sp.fail(1, &q, errno_val());
            }
            files[i_reopen].ofd = -2;
        }
    }
    file_limit
}

struct OfFile {
    name: Vec<u8>,
    ofd: i32, // -1 new, -2 append, >=0 open
    opid: i32,
}

// ==================================================================
// split.c — split algorithms
// ==================================================================

impl Split {
    fn read_buf(&self, buf: &mut [u8]) -> isize {
        loop {
            // SAFETY: read stdin.
            let n = unsafe {
                libc::read(libc::STDIN_FILENO, buf.as_mut_ptr() as *mut _, buf.len()) as isize
            };
            if n < 0 && errno_val() == libc::EINTR {
                continue;
            }
            if n < 0 {
                let q = quotef(&self.infile);
                self.fail(1, &q, errno_val());
            }
            return n;
        }
    }

    /// lines_split(n_lines, buf, bufsize).
    fn lines_split(&mut self, n_lines: i64, bufsize: usize) {
        let mut buf = vec![0u8; bufsize + 1];
        let mut n: i64 = 0;
        let mut new_file_flag = true;
        loop {
            let n_read = self.read_buf(&mut buf[..bufsize]);
            let nr = n_read as usize;
            buf[nr] = self.eolchar as u8; // *eob = eolchar sentinel
            let mut bp = 0usize;
            let eob = nr;
            let mut bp_out = 0usize;
            loop {
                // rawmemchr(bp, eolchar) within [bp, eob]
                let mut p = bp;
                while p < eob && buf[p] != self.eolchar as u8 {
                    p += 1;
                }
                if p == eob {
                    if eob != bp_out {
                        let data = buf[bp_out..eob].to_vec();
                        self.cwrite(new_file_flag, Some(&data), data.len());
                        new_file_flag = false;
                    }
                    break;
                }
                p += 1; // ++bp
                n += 1;
                if n >= n_lines {
                    let data = buf[bp_out..p].to_vec();
                    self.cwrite(new_file_flag, Some(&data), data.len());
                    bp_out = p;
                    new_file_flag = true;
                    n = 0;
                }
                bp = p;
            }
            if nr == 0 {
                break;
            }
        }
    }

    /// bytes_split(n_bytes, rem_bytes, bufsize, initial_read, max_files).
    fn bytes_split(
        &mut self,
        n_bytes: i64,
        rem_bytes: i64,
        buf: &mut [u8],
        bufsize: usize,
        mut initial_read: isize,
        max_files: i64,
    ) {
        let mut new_file_flag = true;
        let mut filter_ok = true;
        let mut opened: i64 = 0;
        let mut to_write = n_bytes + i64::from(0 < rem_bytes);
        let mut eof = to_write == 0;

        while !eof {
            let n_read: isize;
            if initial_read >= 0 {
                n_read = initial_read;
                initial_read = -1;
                eof = n_read < bufsize as isize;
            } else {
                if !filter_ok {
                    // SAFETY: lseek.
                    let r = unsafe { libc::lseek(libc::STDIN_FILENO, to_write, libc::SEEK_CUR) };
                    if r >= 0 {
                        to_write = n_bytes + i64::from(opened + 1 < rem_bytes);
                        new_file_flag = true;
                    }
                }
                n_read = self.read_buf(buf);
                eof = n_read == 0;
            }
            let mut bp_out = 0usize;
            let mut n_left = n_read as usize;
            while to_write > 0 && (to_write as usize) <= n_left {
                let tw = to_write as usize;
                if filter_ok || new_file_flag {
                    let data = buf[bp_out..bp_out + tw].to_vec();
                    filter_ok = self.cwrite(new_file_flag, Some(&data), tw);
                }
                opened += i64::from(new_file_flag);
                new_file_flag = max_files == 0 || opened < max_files;
                if !filter_ok && !new_file_flag {
                    n_left = 0;
                    eof = true;
                    break;
                }
                bp_out += tw;
                n_left -= tw;
                to_write = n_bytes + i64::from(opened < rem_bytes);
            }
            if n_left > 0 {
                if filter_ok || new_file_flag {
                    let data = buf[bp_out..bp_out + n_left].to_vec();
                    filter_ok = self.cwrite(new_file_flag, Some(&data), n_left);
                }
                opened += i64::from(new_file_flag);
                new_file_flag = false;
                if !filter_ok && opened == max_files {
                    break;
                }
                to_write -= n_left as i64;
            }
        }

        // Ensure max_files outputs exist.
        while opened < max_files {
            opened += 1;
            self.cwrite(true, None, 0);
        }
    }

    /// line_bytes_split(n_bytes, bufsize).
    fn line_bytes_split(&mut self, n_bytes: i64, bufsize: usize) {
        let mut buf = vec![0u8; bufsize];
        let mut n_out: i64 = 0;
        let mut hold: Vec<u8> = Vec::new();
        let mut split_line = false;
        loop {
            let n_read = self.read_buf(&mut buf);
            if n_read == 0 {
                break;
            }
            let mut n_left = n_read as usize;
            let mut sob = 0usize;
            let eob = n_read as usize;
            while n_left > 0 {
                let mut split_rest: usize = 0;
                let mut have_eoc = false;
                // Determine EOC and/or EOL.
                let avail = n_bytes - n_out - hold.len() as i64;
                let mut eol: Option<usize> = None;
                if avail <= n_left as i64 {
                    // Have enough for split.
                    split_rest = avail as usize;
                    have_eoc = true;
                    // memrchr(sob, eolchar, split_rest)
                    for p in (sob..sob + split_rest).rev() {
                        if buf[p] == self.eolchar as u8 {
                            eol = Some(p);
                            break;
                        }
                    }
                } else {
                    for p in (sob..sob + n_left).rev() {
                        if buf[p] == self.eolchar as u8 {
                            eol = Some(p);
                            break;
                        }
                    }
                }

                // Output hold space if possible.
                if !hold.is_empty() && !(eol.is_none() && n_out == 0) {
                    let d = hold.clone();
                    self.cwrite(n_out == 0, Some(&d), d.len());
                    n_out += hold.len() as i64;
                    hold.clear();
                }

                // Output to eol if present.
                if let Some(e) = eol {
                    split_line = true;
                    let n_write = e + 1 - sob;
                    let d = buf[sob..sob + n_write].to_vec();
                    self.cwrite(n_out == 0, Some(&d), n_write);
                    n_out += n_write as i64;
                    n_left -= n_write;
                    sob += n_write;
                    if have_eoc {
                        split_rest -= n_write;
                    }
                }

                // Output to eoc or eob if possible.
                if n_left > 0 && !split_line {
                    let n_write = if have_eoc { split_rest } else { n_left };
                    let d = buf[sob..sob + n_write].to_vec();
                    self.cwrite(n_out == 0, Some(&d), n_write);
                    n_out += n_write as i64;
                    n_left -= n_write;
                    sob += n_write;
                    if have_eoc {
                        split_rest -= n_write;
                    }
                }

                // Update hold if needed.
                if (have_eoc && split_rest > 0) || (!have_eoc && n_left > 0) {
                    let n_buf = if have_eoc { split_rest } else { n_left };
                    hold.extend_from_slice(&buf[sob..sob + n_buf]);
                    n_left -= n_buf;
                    sob += n_buf;
                }

                // Reset for new split.
                if have_eoc {
                    n_out = 0;
                    split_line = false;
                }
                let _ = eob;
            }
        }
        // Handle no eol at end of file.
        if !hold.is_empty() {
            let d = hold.clone();
            self.cwrite(n_out == 0, Some(&d), d.len());
        }
    }

    /// lines_chunk_split(k, n, bufsize, initial_read, file_size).
    fn lines_chunk_split(
        &mut self,
        k: i64,
        n: i64,
        buf: &mut [u8],
        bufsize: usize,
        mut initial_read: isize,
        file_size: i64,
    ) {
        let rem_bytes = file_size % n;
        let chunk_size = file_size / n;
        let mut chunk_no: i64 = 1;
        let mut chunk_end = chunk_size + i64::from(0 < rem_bytes);
        let mut n_written: i64 = 0;
        let mut new_file_flag = true;
        let mut chunk_truncated = false;

        if k > 1 && file_size > 0 {
            // Start reading 1 byte before kth chunk of file.
            let start = (k - 1) * chunk_size + (k - 1).min(rem_bytes) - 1;
            if start < initial_read as i64 {
                let s = start as usize;
                let keep = (initial_read as i64 - start) as usize;
                buf.copy_within(s..s + keep, 0);
                initial_read -= start as isize;
            } else {
                if initial_read < start as isize
                    // SAFETY: lseek.
                    && unsafe {
                        libc::lseek(
                            libc::STDIN_FILENO,
                            start - initial_read as i64,
                            libc::SEEK_CUR,
                        )
                    } < 0
                {
                    let q = quotef(&self.infile);
                    self.fail(1, &q, errno_val());
                }
                initial_read = -1;
            }
            n_written = start;
            chunk_no = k - 1;
            chunk_end = start + 1;
        }

        while n_written < file_size {
            let mut bp = 0usize;
            let n_read: isize;
            if initial_read >= 0 {
                n_read = initial_read;
                initial_read = -1;
            } else {
                let want = bufsize.min((file_size - n_written) as usize);
                n_read = self.read_buf(&mut buf[..want]);
            }
            if n_read == 0 {
                break; // eof
            }
            chunk_truncated = false;
            let eob = n_read as usize;
            let mut n_rem = n_read as usize; // n_read as remaining

            while bp != eob {
                let mut next = false;
                // Begin looking for eolchar at last byte of chunk.
                let skip = n_rem.min((chunk_end - 1 - n_written).max(0) as usize);
                // memchr(bp + skip, eolchar, n_rem - skip)
                let mut p = bp + skip;
                let mut found = None;
                while p < bp + n_rem {
                    if buf[p] == self.eolchar as u8 {
                        found = Some(p);
                        break;
                    }
                    p += 1;
                }
                let bp_out = if let Some(f) = found {
                    next = true;
                    f + 1
                } else {
                    bp + n_rem
                };
                let to_write = bp_out - bp;

                if k == chunk_no {
                    // write directly to stdout
                    let w = full_write(libc::STDOUT_FILENO, &buf[bp..bp + to_write]);
                    if w != to_write as isize {
                        self.write_error_stdout();
                    }
                } else if k == 0 {
                    let d = buf[bp..bp + to_write].to_vec();
                    self.cwrite(new_file_flag, Some(&d), to_write);
                }
                n_written += to_write as i64;
                bp += to_write;
                n_rem -= to_write;
                new_file_flag = next;

                // A line could have been so long that it skipped
                // entire chunks. So create empty files in that case.
                loop {
                    if !(next || chunk_end <= n_written) {
                        break;
                    }
                    if !next && bp == eob {
                        // replenish buf, before going to next chunk.
                        chunk_truncated = true;
                        break;
                    }
                    if k == chunk_no {
                        return;
                    }
                    chunk_end += chunk_size + i64::from(chunk_no < rem_bytes);
                    chunk_no += 1;
                    if chunk_end <= n_written {
                        if k == 0 {
                            self.cwrite(true, None, 0);
                        }
                    } else {
                        next = false;
                    }
                }
                if chunk_truncated {
                    break;
                }
            }
        }

        if chunk_truncated {
            chunk_no += 1;
        }

        // Ensure NUMBER files are created.
        if k == 0 {
            while chunk_no <= n {
                chunk_no += 1;
                self.cwrite(true, None, 0);
            }
        }
    }

    /// bytes_chunk_extract(k, n, bufsize, initial_read, file_size).
    fn bytes_chunk_extract(
        &mut self,
        k: i64,
        n: i64,
        buf: &mut [u8],
        mut initial_read: isize,
        file_size: i64,
    ) {
        let start = (k - 1) * (file_size / n) + (k - 1).min(file_size % n);
        let end = if k == n {
            file_size
        } else {
            k * (file_size / n) + k.min(file_size % n)
        };
        if start < initial_read as i64 {
            let s = start as usize;
            let keep = (initial_read as i64 - start) as usize;
            buf.copy_within(s..s + keep, 0);
            initial_read -= start as isize;
        } else {
            if initial_read >= 0
                && initial_read < start as isize
                // SAFETY: lseek.
                && unsafe {
                    libc::lseek(
                        libc::STDIN_FILENO,
                        start - initial_read as i64,
                        libc::SEEK_CUR,
                    )
                } < 0
            {
                let q = quotef(&self.infile);
                self.fail(1, &q, errno_val());
            }
            initial_read = -1;
        }
        let mut pos = start;
        while pos < end {
            let n_read: isize;
            if initial_read >= 0 {
                n_read = initial_read;
                initial_read = -1;
            } else {
                n_read = self.read_buf(buf);
            }
            if n_read == 0 {
                break; // eof
            }
            let mut nr = n_read as usize;
            if nr as i64 > end - pos {
                nr = (end - pos) as usize;
            }
            let w = full_write(libc::STDOUT_FILENO, &buf[..nr]);
            if w != nr as isize {
                let e = errno_val();
                if !(self.filter_command.is_some() && e == libc::EPIPE) {
                    let q = quotef(b"-");
                    self.fail(1, &q, e);
                }
            }
            pos += nr as i64;
        }
    }

    /// lines_rr(k, n, bufsize).
    fn lines_rr(&mut self, k: i64, n: i64, bufsize: usize) {
        let mut files: Vec<OfFile> = Vec::new();
        let mut wrapped = false;
        let mut wrote = false;
        let mut file_limit = false;
        let mut i_file: usize = 0;
        let mut line_no: i64 = if k != 0 { 1 } else { 0 };

        if k == 0 {
            for _ in 0..n {
                self.next_file_name();
                let name = self.outfile.clone().unwrap_or_default();
                files.push(OfFile {
                    name,
                    ofd: -1,
                    opid: 0,
                });
            }
            i_file = 0;
            file_limit = false;
        }

        let mut buf = vec![0u8; bufsize];
        'outer: loop {
            let n_read = self.read_buf(&mut buf);
            if n_read == 0 {
                break; // eof
            }
            let mut bp = 0usize;
            let eob = n_read as usize;
            while bp != eob {
                // Find end of line.
                let mut p = bp;
                while p < eob && buf[p] != self.eolchar as u8 {
                    p += 1;
                }
                let next = p < eob;
                let bp_out = if next { p + 1 } else { eob };
                let to_write = bp_out - bp;
                let rec = buf[bp..bp_out].to_vec();

                if k != 0 {
                    if line_no == k {
                        let w = full_write(libc::STDOUT_FILENO, &rec);
                        if w != to_write as isize {
                            self.write_error_stdout();
                        }
                    }
                    if next {
                        line_no = if line_no == n { 1 } else { line_no + 1 };
                    }
                } else {
                    file_limit |= ofile_open(self, files.as_mut_slice(), i_file);
                    let fd = files[i_file].ofd;
                    if self.unbuffered {
                        let w = full_write(fd, &rec);
                        if w != to_write as isize
                            && !(self.filter_command.is_some() && errno_val() == libc::EPIPE)
                        {
                            let nm = files[i_file].name.clone();
                            let q = quotef(&nm);
                            self.fail(1, &q, errno_val());
                        }
                    } else {
                        // buffered fwrite — we write directly (no stdio
                        // buffer); ordering is identical.
                        let w = full_write(fd, &rec);
                        if w != to_write as isize
                            && !(self.filter_command.is_some() && errno_val() == libc::EPIPE)
                        {
                            let nm = files[i_file].name.clone();
                            let q = quotef(&nm);
                            self.fail(1, &q, errno_val());
                        }
                    }
                    let ignorable = self.filter_command.is_some() && errno_val() == libc::EPIPE;
                    if !ignorable {
                        wrote = true;
                    }
                    if file_limit {
                        // fclose(files[i_file].ofile)
                        // SAFETY: close.
                        if unsafe { libc::close(fd) } != 0 {
                            let nm = files[i_file].name.clone();
                            let q = quotef(&nm);
                            self.fail(1, &q, errno_val());
                        }
                        files[i_file].ofd = -2;
                    }
                    if next {
                        i_file += 1;
                        if i_file == n as usize {
                            wrapped = true;
                            // If no filters are accepting input, stop.
                            if !wrote {
                                break 'outer;
                            }
                            wrote = false;
                            i_file = 0;
                        }
                    }
                }
                bp = bp_out;
            }
        }

        // Ensure all files created; close any open descriptors.
        if k == 0 {
            let ceiling = if wrapped { n as usize } else { i_file };
            for i in 0..n as usize {
                if i >= ceiling && !self.elide_empty_files {
                    file_limit |= ofile_open(self, files.as_mut_slice(), i);
                }
                if files[i].ofd >= 0 {
                    let nm = files[i].name.clone();
                    let pid = files[i].opid;
                    self.closeout(files[i].ofd, pid, &nm);
                }
                files[i].ofd = -2;
            }
        }
        let _ = file_limit;
    }

    fn write_error_stdout(&self) -> ! {
        // write_error(): error(EXIT_FAILURE, errno, "write error")
        self.fail(1, b"write error", errno_val());
    }
}

// ==================================================================
// split.c — option parsing + main flow
// ==================================================================

const SPLIT_HELP: &str = r#"Usage: %s [OPTION]... [FILE [PREFIX]]
Output pieces of FILE to PREFIXaa, PREFIXab, ...;
default size is 1000 lines, and default PREFIX is 'x'.

With no FILE, or when FILE is -, read standard input.

Mandatory arguments to long options are mandatory for short options too.
  -a, --suffix-length=N   generate suffixes of length N (default 2)
      --additional-suffix=SUFFIX  append an additional SUFFIX to file names
  -b, --bytes=SIZE        put SIZE bytes per output file
  -C, --line-bytes=SIZE   put at most SIZE bytes of records per output file
  -d                      use numeric suffixes starting at 0, not alphabetic
      --numeric-suffixes[=FROM]  same as -d, but allow setting the start value
  -x                      use hex suffixes starting at 0, not alphabetic
      --hex-suffixes[=FROM]  same as -x, but allow setting the start value
  -e, --elide-empty-files  do not generate empty output files with '-n'
      --filter=COMMAND    write to shell COMMAND; file name is $FILE
  -l, --lines=NUMBER      put NUMBER lines/records per output file
  -n, --number=CHUNKS     generate CHUNKS output files; see explanation below
  -t, --separator=SEP     use SEP instead of newline as the record separator;
                            '\0' (zero) specifies the NUL character
  -u, --unbuffered        immediately copy input to output with '-n r/...'
      --verbose           print a diagnostic just before each
                            output file is opened
      --help        display this help and exit
      --version     output version information and exit

The SIZE argument is an integer and optional unit (example: 10K is 10*1024).
Units are K,M,G,T,P,E,Z,Y,R,Q (powers of 1024) or KB,MB,... (powers of 1000).
Binary prefixes can be used, too: KiB=K, MiB=M, and so on.

CHUNKS may be:
  N       split into N files based on size of input
  K/N     output Kth of N to stdout
  l/N     split into N files without splitting lines/records
  l/K/N   output Kth of N to stdout without splitting lines/records
  r/N     like 'l' but use round robin distribution
  r/K/N   likewise but only output Kth of N to stdout

GNU coreutils online help: <https://www.gnu.org/software/coreutils/>
Full documentation <https://www.gnu.org/software/coreutils/split>
or available locally via: info '(coreutils) split invocation'
"#;

const SPLIT_VERSION: &str = "split (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by Torbjörn Granlund and Richard M. Stallman.\n";

const TRANSLATION_BUGS: &[u8] =
    b"Report any translation bugs to <https://translationproject.org/team/>\n";

fn usage_success(prog: &[u8]) -> ! {
    let mut out = Vec::new();
    let mut rest = SPLIT_HELP.as_bytes();
    while let Some(i) = rest.windows(2).position(|w| w == b"%s") {
        out.extend_from_slice(&rest[..i]);
        out.extend_from_slice(prog);
        rest = &rest[i + 2..];
    }
    out.extend_from_slice(rest);
    if !lc_messages_is_en() {
        let marker = b"\nFull documentation";
        if let Some(i) = out.windows(marker.len()).position(|w| w == marker) {
            let tail: Vec<u8> = out.split_off(i + 1);
            out.extend_from_slice(TRANSLATION_BUGS);
            out.extend_from_slice(&tail);
        } else {
            out.extend_from_slice(TRANSLATION_BUGS);
        }
    }
    stdout_write(&out);
    std::process::exit(0);
}

fn usage_fail_msg(prog: &[u8], msg: &[u8]) -> ! {
    let mut m = prog.to_vec();
    m.extend_from_slice(b": ");
    m.extend_from_slice(msg);
    m.push(b'\n');
    stderr_write(&m);
    let mut t = b"Try '".to_vec();
    t.extend_from_slice(prog);
    t.extend_from_slice(b" --help' for more information.\n");
    stderr_write(&t);
    std::process::exit(1);
}

#[derive(Clone, Copy, PartialEq)]
enum HasArg {
    None,
    Required,
    Optional,
}

struct LongOpt {
    name: &'static [u8],
    code: i32,
    has_arg: HasArg,
}

// Order matches split.c longopts[].
const LONGOPTS: &[LongOpt] = &[
    LongOpt {
        name: b"bytes",
        code: b'b' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"lines",
        code: b'l' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"line-bytes",
        code: b'C' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"number",
        code: b'n' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"elide-empty-files",
        code: b'e' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"unbuffered",
        code: b'u' as i32,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"suffix-length",
        code: b'a' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"additional-suffix",
        code: i32::MAX - 3,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"numeric-suffixes",
        code: b'd' as i32,
        has_arg: HasArg::Optional,
    },
    LongOpt {
        name: b"hex-suffixes",
        code: b'x' as i32,
        has_arg: HasArg::Optional,
    },
    LongOpt {
        name: b"filter",
        code: i32::MAX - 2,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"verbose",
        code: i32::MAX - 1,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"separator",
        code: b't' as i32,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"-io-blksize",
        code: i32::MAX - 4,
        has_arg: HasArg::Required,
    },
    LongOpt {
        name: b"help",
        code: -2,
        has_arg: HasArg::None,
    },
    LongOpt {
        name: b"version",
        code: -3,
        has_arg: HasArg::None,
    },
];

const VERBOSE_OPTION: i32 = i32::MAX - 1;
const FILTER_OPTION: i32 = i32::MAX - 2;
const IO_BLKSIZE_OPTION: i32 = i32::MAX - 4;
const ADDITIONAL_SUFFIX_OPTION: i32 = i32::MAX - 3;

fn is_space_c(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// Apply one parsed option (short char or pseudo-code) to `sp`.
/// `optind` is the argv index of the current option element (for
/// digit-option grouping).  `arg` is the option argument if any.
fn apply_opt(
    sp: &mut Split,
    code: i32,
    arg: Option<&[u8]>,
    optind: usize,
    digits_optind: &mut usize,
) {
    const MULTIPLIERS: &[u8] = b"bEGKkMmPQRTYZ0";
    macro_rules! fail_only_one_way {
        () => {{
            usage_fail_msg(&sp.prog.clone(), b"cannot split in more than one way");
        }};
    }
    match code {
        c if c == b'a' as i32 => {
            sp.suffix_length = xdectoimax_sp(
                &sp.prog.clone(),
                arg.unwrap(),
                0,
                i64::MAX,
                b"",
                b"invalid suffix length",
            ) as usize;
        }
        c if c == ADDITIONAL_SUFFIX_OPTION => {
            let optarg = arg.unwrap();
            let last = last_component(optarg);
            let bad = last.as_ptr() != optarg.as_ptr() || (optarg.last() == Some(&b'/'));
            if bad {
                let q = quote_locale(optarg);
                let mut b = b"invalid suffix ".to_vec();
                b.extend_from_slice(&q);
                b.extend_from_slice(b", contains directory separator");
                usage_fail_msg(&sp.prog.clone(), &b);
            }
            sp.additional_suffix = Some(optarg.to_vec());
        }
        c if c == b'b' as i32 => {
            if sp.split_type != SplitType::Undef {
                fail_only_one_way!();
            }
            sp.split_type = SplitType::Bytes;
            sp.n_units = parse_n_units(
                &sp.prog.clone(),
                arg.unwrap(),
                MULTIPLIERS,
                b"invalid number of bytes",
            );
        }
        c if c == b'l' as i32 => {
            if sp.split_type != SplitType::Undef {
                fail_only_one_way!();
            }
            sp.split_type = SplitType::Lines;
            sp.n_units = parse_n_units(
                &sp.prog.clone(),
                arg.unwrap(),
                b"",
                b"invalid number of lines",
            );
        }
        c if c == b'C' as i32 => {
            if sp.split_type != SplitType::Undef {
                fail_only_one_way!();
            }
            sp.split_type = SplitType::BytesLines;
            sp.n_units = parse_n_units(
                &sp.prog.clone(),
                arg.unwrap(),
                MULTIPLIERS,
                b"invalid number of lines",
            );
        }
        c if c == b'n' as i32 => {
            if sp.split_type != SplitType::Undef {
                fail_only_one_way!();
            }
            // skip any whitespace
            let mut a = arg.unwrap();
            while !a.is_empty() && is_space_c(a[0]) {
                a = &a[1..];
            }
            if a.len() >= 2 && &a[..2] == b"r/" {
                sp.split_type = SplitType::Rr;
                a = &a[2..];
            } else if a.len() >= 2 && &a[..2] == b"l/" {
                sp.split_type = SplitType::ChunkLines;
                a = &a[2..];
            } else {
                sp.split_type = SplitType::ChunkBytes;
            }
            let (k, n) = parse_chunk(&sp.prog.clone(), a);
            sp.k_units = k;
            sp.n_units = n;
        }
        c if c == b'u' as i32 => {
            sp.unbuffered = true;
        }
        c if c == b't' as i32 => {
            let optarg = arg.unwrap();
            if optarg.is_empty() {
                // error(EXIT_FAILURE, 0, ...) — no Try-help line.
                let mut m = sp.prog.clone();
                m.extend_from_slice(b": empty record separator\n");
                stderr_write(&m);
                std::process::exit(1);
            }
            let mut neweol = optarg[0] as i32;
            if optarg.len() > 1 {
                if optarg == b"\\0" {
                    neweol = 0;
                } else {
                    let q = quote_locale(optarg);
                    let mut b = b"multi-character separator ".to_vec();
                    b.extend_from_slice(&q);
                    let mut m = sp.prog.clone();
                    m.extend_from_slice(b": ");
                    m.extend_from_slice(&b);
                    m.push(b'\n');
                    stderr_write(&m);
                    std::process::exit(1);
                }
            }
            if sp.eolchar >= 0 && neweol != sp.eolchar {
                let mut m = sp.prog.clone();
                m.extend_from_slice(b": multiple separator characters specified\n");
                stderr_write(&m);
                std::process::exit(1);
            }
            sp.eolchar = neweol;
        }
        c if (c as u8).is_ascii_digit() => {
            if sp.split_type == SplitType::Undef {
                sp.split_type = SplitType::Digits;
                sp.n_units = 0;
            }
            if sp.split_type != SplitType::Digits {
                fail_only_one_way!();
            }
            if *digits_optind != 0 && *digits_optind != optind {
                sp.n_units = 0; // More than one number given; ignore other.
            }
            *digits_optind = optind;
            // ckd_mul/add with saturation to INTMAX_MAX
            let d = (c - b'0' as i32) as i64;
            sp.n_units = sp
                .n_units
                .checked_mul(10)
                .and_then(|v| v.checked_add(d))
                .unwrap_or(i64::MAX);
        }
        c if c == b'd' as i32 || c == b'x' as i32 => {
            if c == b'd' as i32 {
                sp.suffix_alphabet = b"0123456789".to_vec();
            } else {
                sp.suffix_alphabet = b"0123456789abcdef".to_vec();
            }
            if let Some(optarg) = arg {
                let alen = sp.suffix_alphabet.len();
                let ok = optarg
                    .iter()
                    .all(|&ch| sp.suffix_alphabet[..alen].contains(&ch));
                if !ok {
                    let q = quote_locale(optarg);
                    let msgid: &[u8] = if c == b'd' as i32 {
                        b"%s: invalid start value for numerical suffix"
                    } else {
                        b"%s: invalid start value for hexadecimal suffix"
                    };
                    // format: msgid %s → "'arg': invalid start value..."
                    let mut body = Vec::new();
                    body.extend_from_slice(&q);
                    // strip leading "%s: " from msgid, append rest
                    body.extend_from_slice(b": invalid start value for ");
                    body.extend_from_slice(if c == b'd' as i32 {
                        b"numerical suffix"
                    } else {
                        b"hexadecimal suffix"
                    });
                    let _ = msgid;
                    usage_fail_msg(&sp.prog.clone(), &body);
                } else {
                    // Skip any leading zero.
                    let mut a = optarg;
                    while a.len() > 1 && a[0] == b'0' {
                        a = &a[1..];
                    }
                    sp.numeric_suffix_start = Some(a.to_vec());
                }
            }
        }
        c if c == b'e' as i32 => {
            sp.elide_empty_files = true;
        }
        c if c == FILTER_OPTION => {
            sp.filter_command = Some(arg.unwrap().to_vec());
        }
        c if c == IO_BLKSIZE_OPTION => {
            sp.in_blk_size = xdectoumax_sp(
                &sp.prog.clone(),
                arg.unwrap(),
                1,
                SYS_BUFSIZE_MAX as i64,
                MULTIPLIERS,
                b"invalid IO block size",
            ) as usize;
        }
        c if c == VERBOSE_OPTION => {
            sp.verbose = true;
        }
        -2 => usage_success(&sp.prog.clone()),
        -3 => {
            stdout_write(SPLIT_VERSION.as_bytes());
            std::process::exit(0);
        }
        _ => {
            // getopt already reported; GNU default → usage failure.
            sp.usage_fail();
        }
    }
}

/// Full split(1) entry: getopt_long emulation + engine.
/// `args` excludes argv[0]; `prog` is argv[0] verbatim.
pub fn split_run(prog: &[u8], args: &[Vec<u8>]) -> ! {
    let mut sp = Split::new(prog.to_vec());
    let posix = std::env::var_os("POSIXLY_CORRECT").is_some();
    let mut digits_optind = 0usize;
    let mut operands: Vec<Vec<u8>> = Vec::new();
    let mut options = true;
    let mut i = 0usize;
    while i < args.len() {
        let a = &args[i];
        if options && a.as_slice() == b"--" {
            options = false;
        } else if options && a.len() > 2 && a[0] == b'-' && a[1] == b'-' {
            let body = &a[2..];
            let eq = body.iter().position(|&b| b == b'=');
            let (name, inline_arg) = match eq {
                Some(p) => (&body[..p], Some(&body[p + 1..])),
                None => (body, None),
            };
            if name.is_empty() {
                usage_fail_msg(prog, b"unrecognized option '--'");
            }
            let mut found: Option<&LongOpt> = LONGOPTS.iter().find(|o| o.name == name);
            if found.is_none() {
                let matches: Vec<&LongOpt> = LONGOPTS
                    .iter()
                    .filter(|o| o.name.len() > name.len() && o.name.starts_with(name))
                    .collect();
                if !matches.is_empty()
                    && matches
                        .iter()
                        .all(|m| m.code == matches[0].code && m.has_arg == matches[0].has_arg)
                {
                    found = Some(matches[0]);
                } else if matches.len() > 1 {
                    let mut msg = b"option '--".to_vec();
                    msg.extend_from_slice(name);
                    msg.extend_from_slice(b"' is ambiguous; possibilities:");
                    for m in &matches {
                        msg.extend_from_slice(b" '--");
                        msg.extend_from_slice(m.name);
                        msg.push(b'\'');
                    }
                    usage_fail_msg(prog, &msg);
                }
            }
            let lo = match found {
                Some(lo) => lo,
                None => {
                    let mut msg = b"unrecognized option '--".to_vec();
                    msg.extend_from_slice(name);
                    msg.push(b'\'');
                    usage_fail_msg(prog, &msg);
                }
            };
            match lo.has_arg {
                HasArg::None => {
                    if inline_arg.is_some() {
                        let mut msg = b"option '--".to_vec();
                        msg.extend_from_slice(lo.name);
                        msg.extend_from_slice(b"' doesn't allow an argument");
                        usage_fail_msg(prog, &msg);
                    }
                    apply_opt(&mut sp, lo.code, None, i, &mut digits_optind);
                }
                HasArg::Optional => {
                    apply_opt(&mut sp, lo.code, inline_arg, i, &mut digits_optind);
                }
                HasArg::Required => {
                    let arg: Vec<u8> = match inline_arg {
                        Some(v) => v.to_vec(),
                        None => {
                            i += 1;
                            if i >= args.len() {
                                let mut msg = b"option '--".to_vec();
                                msg.extend_from_slice(lo.name);
                                msg.extend_from_slice(b"' requires an argument");
                                usage_fail_msg(prog, &msg);
                            }
                            args[i].clone()
                        }
                    };
                    apply_opt(
                        &mut sp,
                        lo.code,
                        Some(&arg),
                        i - if inline_arg.is_none() { 1 } else { 0 },
                        &mut digits_optind,
                    );
                }
            }
        } else if options && a.len() > 1 && a[0] == b'-' {
            let mut j = 1usize;
            while j < a.len() {
                let c = a[j];
                let code = c as i32;
                match c {
                    b'a' | b'b' | b'C' | b'l' | b'n' | b't' => {
                        // required arg: rest of element or next argv
                        let arg: Vec<u8> = if j + 1 < a.len() {
                            a[j + 1..].to_vec()
                        } else {
                            i += 1;
                            if i >= args.len() {
                                let mut msg = b"option requires an argument -- '".to_vec();
                                msg.push(c);
                                msg.push(b'\'');
                                usage_fail_msg(prog, &msg);
                            }
                            args[i].clone()
                        };
                        apply_opt(&mut sp, code, Some(&arg), i, &mut digits_optind);
                        j = a.len();
                    }
                    b'd' | b'x' | b'e' | b'u' => {
                        apply_opt(&mut sp, code, None, i, &mut digits_optind);
                        j += 1;
                    }
                    b'0'..=b'9' => {
                        apply_opt(&mut sp, code, None, i, &mut digits_optind);
                        j += 1;
                    }
                    _ => {
                        let mut msg = b"invalid option -- '".to_vec();
                        msg.push(c);
                        msg.push(b'\'');
                        usage_fail_msg(prog, &msg);
                    }
                }
            }
        } else {
            operands.push(a.clone());
            if posix {
                options = false;
            }
        }
        i += 1;
    }

    // --filter does not process a chunk extracted to stdout
    if sp.k_units != 0 && sp.filter_command.is_some() {
        usage_fail_msg(
            prog,
            b"--filter does not process a chunk extracted to stdout",
        );
    }

    // Handle default case.
    if sp.split_type == SplitType::Undef {
        sp.split_type = SplitType::Lines;
        sp.n_units = 1000;
    }
    if sp.n_units == 0 {
        let q = quote_locale(b"0");
        let mut body = b"invalid number of lines: ".to_vec();
        body.extend_from_slice(&q);
        usage_fail_msg(prog, &body);
    }

    if sp.eolchar < 0 {
        sp.eolchar = b'\n' as i32;
    }

    sp.set_suffix_length(sp.n_units);

    // Get out the filename arguments.
    let mut idx = 0usize;
    if idx < operands.len() {
        sp.infile = operands[idx].clone();
        idx += 1;
    }
    if idx < operands.len() {
        sp.outbase = operands[idx].clone();
        idx += 1;
    }
    if idx < operands.len() {
        let q = quote_locale(&operands[idx]);
        let mut body = b"extra operand ".to_vec();
        body.extend_from_slice(&q);
        usage_fail_msg(prog, &body);
    }

    // Check that the suffix length is large enough for the
    // numerical suffix start value.
    if let Some(start) = &sp.numeric_suffix_start {
        if start.len() > sp.suffix_length {
            usage_fail_msg(
                prog,
                b"numerical suffix start value is too large for the suffix length",
            );
        }
    }

    // Open the input file.
    if sp.infile != b"-" {
        let c = cstring(&sp.infile);
        // SAFETY: open.
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY, 0) };
        if fd < 0 {
            let q = quoteaf(&sp.infile);
            let mut body = b"cannot open ".to_vec();
            body.extend_from_slice(&q);
            body.extend_from_slice(b" for reading");
            sp.fail(1, &body, errno_val());
        }
        // fd_reopen: dup2 onto stdin
        // SAFETY: dup2/close.
        unsafe {
            libc::dup2(fd, libc::STDIN_FILENO);
            libc::close(fd);
        }
    }

    // Advise the kernel of our access pattern.
    // SAFETY: posix_fadvise.
    unsafe {
        libc::posix_fadvise(libc::STDIN_FILENO, 0, 0, libc::POSIX_FADV_SEQUENTIAL);
    }

    // Get the optimal block size of input device and make a buffer.
    // SAFETY: fstat.
    if unsafe { libc::fstat(libc::STDIN_FILENO, &mut sp.in_stat) } != 0 {
        let q = quotef(&sp.infile);
        sp.fail(1, &q, errno_val());
    }

    if sp.in_blk_size == 0 {
        sp.in_blk_size = io_blksize(&sp.in_stat);
        if SYS_BUFSIZE_MAX < sp.in_blk_size {
            sp.in_blk_size = SYS_BUFSIZE_MAX;
        }
    }

    let bufsize = sp.in_blk_size;
    let mut buf = vec![0u8; bufsize + 1];
    let mut initial_read: isize = -1;
    let mut file_size: i64 = i64::MAX;

    if sp.split_type == SplitType::ChunkBytes || sp.split_type == SplitType::ChunkLines {
        let fs = input_file_size(libc::STDIN_FILENO, &sp.in_stat, &mut buf, bufsize);
        if fs < 0 {
            let q = quotef(&sp.infile);
            let mut body = q;
            body.extend_from_slice(b": cannot determine file size");
            sp.fail(1, &body, errno_val());
        }
        file_size = fs as i64;
        initial_read = file_size.min(bufsize as i64) as isize;
    }

    // When filtering, closure of one pipe must not terminate the
    // process, as there may still be other streams expecting input.
    if sp.filter_command.is_some() {
        // SAFETY: signal.
        let old = unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
        sp.default_sigpipe = old == libc::SIG_DFL;
    }

    match sp.split_type {
        SplitType::Digits | SplitType::Lines => {
            sp.lines_split(sp.n_units, bufsize);
        }
        SplitType::Bytes => {
            sp.bytes_split(sp.n_units, 0, &mut buf, bufsize, -1, 0);
        }
        SplitType::BytesLines => {
            sp.line_bytes_split(sp.n_units, bufsize);
        }
        SplitType::ChunkBytes => {
            if sp.k_units == 0 {
                sp.bytes_split(
                    file_size / sp.n_units,
                    file_size % sp.n_units,
                    &mut buf,
                    bufsize,
                    initial_read,
                    sp.n_units,
                );
            } else {
                sp.bytes_chunk_extract(sp.k_units, sp.n_units, &mut buf, initial_read, file_size);
            }
        }
        SplitType::ChunkLines => {
            sp.lines_chunk_split(
                sp.k_units,
                sp.n_units,
                &mut buf,
                bufsize,
                initial_read,
                file_size,
            );
        }
        SplitType::Rr => {
            sp.lines_rr(sp.k_units, sp.n_units, bufsize);
        }
        SplitType::Undef => unreachable!(),
    }

    // SAFETY: close.
    if unsafe { libc::close(libc::STDIN_FILENO) } != 0 {
        let q = quotef(&sp.infile);
        sp.fail(1, &q, errno_val());
    }
    let name = sp.outfile.clone().unwrap_or_default();
    let fd = sp.output_desc;
    let pid = sp.filter_pid;
    sp.closeout(fd, pid, &name);
    // stdio stdout flushes at exit (atexit close_stdout) — after
    // closeout has waited for filter children.
    sp.vout_flush();

    std::process::exit(0);
}
