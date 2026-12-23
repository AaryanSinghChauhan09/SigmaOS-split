# AGENTS.md — SigmaOS-split

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

## Rules

- No unsafe code (`#![forbid(unsafe_code)]`).
- No hardcoded secrets — env vars or secret manager only.
- GPL-3.0-or-later. SigmaOS identity only; no upstream project references.
- Single `main` branch; tests follow AAA pattern.
- Component manifest: `COMPONENT.toml`. Interconnect: `tools-sigmaos.sh`.
- NO DEMO & NO STUB — real working code only.
- Fidelity target: byte-identical observable behaviour vs the reference
  tool where applicable.

## Component notes

- split(1)-compatible file splitter
- Faithful port of GNU coreutils 9.4 split.c: getopt_long
  "0123456789C:a:b:del:n:t:ux" emulation (permute, digit options,
  --numeric-suffixes/--hex-suffixes optional args, hidden
  ---io-blksize), all split types (-b/-l/-C/-n N,l/N,K/N,l/K/N,r/N,
  r/K/N,-d,-x,-a,--additional-suffix,-e,-u,-t,-,--filter,--verbose),
  gnulib xstrtoimax suffix/multiplier parsing (bEGKkMmPQRTYZ0 +
  iB/kB/D second-suffix rules), suffix-name generation with
  auto-widening and numeric/hex start values, O_EXCL create with
  same-inode input protection, per-file filter pipes via $SHELL -c
  with FILE env + SIGPIPE/EPIPE handling + waitpid diagnostics,
  round-robin ofile_open EMFILE/ENFILE fd-recycling, input_file_size
  + copy_to_tmpfile for non-seekable input.
- Verbose "creating file"/"executing with FILE=" diagnostics are
  buffered like GNU stdio stdout and flushed at exit (after filter
  children finish).
- Known divergence: --hex-suffixes=[a-f] start values make GNU read
  past the alphabet string (sufindex = ch - '0' is out of range);
  GNU's output there is uninitialized-memory-dependent, so SigmaOS
  produces a deterministic (different) sequence for those starts.
- Differential contract: stdout/stderr/exit + generated file names
  and contents byte-identical to GNU split 9.4 (verified incl. pipe
  stdin, -n r/1500 fd-pressure, --filter exit/signal propagation).

## Repository Skill

- Read `.agents/skills/sigmaos-split-maintenance/SKILL.md` before changing code, tests, manifests, or documentation.
- Also load `~/.agents/skills/sigmaos-universal-component-maintenance/SKILL.md` (universal rules for all SigmaOS repos).
- Also load `~/.agents/skills/sigmaos-engineering-principles-extended/SKILL.md` (domain-specific rules).
- Also load `.agents/skills/sigmaos-debian-mint-parity/SKILL.md`, `.agents/skills/sigmaos-testing-and-verification/SKILL.md`, and `.agents/skills/sigmaos-docs-wiki-and-security/SKILL.md`.
