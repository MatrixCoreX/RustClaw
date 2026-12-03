#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VerificationKind {
    Test,
    Compile,
    Formatter,
    Lint,
    Build,
    Diff,
}

impl VerificationKind {
    pub(super) fn evidence_token(self) -> &'static str {
        match self {
            Self::Test => "test",
            Self::Compile => "compile",
            Self::Formatter => "formatter",
            Self::Lint => "lint",
            Self::Build => "build",
            Self::Diff => "other_verification",
        }
    }
}

pub(super) fn is_test_command_token(command: &str) -> bool {
    verification_command_kind(command) == Some(VerificationKind::Test)
}

pub(crate) fn is_verification_command_token(command: &str) -> bool {
    verification_command_kind(command).is_some()
}

pub(super) fn verification_command_kind(command: &str) -> Option<VerificationKind> {
    let mut kinds = fail_fast_command_segments(command)?
        .iter()
        .filter_map(|words| verification_segment(words))
        .collect::<Vec<_>>();
    // A successful aggregate exit proves each segment in an && chain or
    // Bash pipefail pipeline ran successfully. Prefer its strongest test evidence.
    if kinds.contains(&VerificationKind::Test) {
        Some(VerificationKind::Test)
    } else {
        kinds.pop()
    }
}

fn verification_segment(words: &[String]) -> Option<VerificationKind> {
    use VerificationKind::{Build, Compile, Diff, Formatter, Lint, Test};

    let mut words = words
        .iter()
        .map(String::as_str)
        .skip_while(|word| is_environment_assignment(word));
    let program = words.next()?.rsplit('/').next()?;
    let args = words.collect::<Vec<_>>();
    if args
        .iter()
        .any(|arg| matches!(*arg, "--help" | "--version" | "--list" | "--collect-only"))
    {
        return None;
    }
    let (program, args) = match (program, args.as_slice()) {
        ("uv", ["run", program, rest @ ..]) => (*program, rest),
        (program, args) => (program, args),
    };
    match (program, args) {
        ("cargo", ["test", rest @ ..]) if rest.contains(&"--no-run") => Some(Compile),
        ("cargo", ["test", ..] | ["nextest", "run", ..]) | ("go", ["test", ..]) | ("pytest", _) => {
            Some(Test)
        }
        ("cargo", ["check", ..]) | ("tsc", _) => Some(Compile),
        ("cargo" | "go", ["build", ..]) => Some(Build),
        ("cargo", ["fmt", rest @ ..]) if rest.contains(&"--check") => Some(Formatter),
        ("cargo", ["clippy", ..]) | ("ruff", ["check", ..]) | ("go", ["vet", ..]) => Some(Lint),
        ("git", ["diff", rest @ ..]) if rest.contains(&"--check") => Some(Diff),
        ("npm" | "pnpm" | "yarn" | "bun", ["test", ..]) => Some(Test),
        ("npm" | "pnpm" | "yarn" | "bun", ["run", script, ..])
            if *script == "test" || script.starts_with("test:") =>
        {
            Some(Test)
        }
        ("npm" | "pnpm" | "yarn" | "bun", ["run", "typecheck" | "type-check", ..]) => Some(Compile),
        ("npm" | "pnpm" | "yarn" | "bun", ["run", "lint", ..])
        | ("pnpm" | "yarn" | "bun", ["lint", ..]) => Some(Lint),
        ("npm" | "pnpm" | "yarn" | "bun", ["run", "build", ..])
        | ("pnpm" | "yarn" | "bun", ["build", ..]) => Some(Build),
        ("node", ["--test", ..]) => Some(Test),
        ("make" | "just" | "mvn" | "gradle" | "gradlew", ["test", ..]) => Some(Test),
        ("make" | "just", ["check", ..]) => Some(Compile),
        ("make" | "gradle", ["build", ..]) => Some(Build),
        (program, ["-m", "pytest" | "unittest", ..]) if is_python(program) => Some(Test),
        (program, ["-m", "py_compile", ..]) if is_python(program) => Some(Compile),
        (program, [script, ..]) if is_python(program) && is_python_test_script(script) => {
            Some(Test)
        }
        _ => None,
    }
}

fn is_environment_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        let mut bytes = name.bytes();
        bytes
            .next()
            .is_some_and(|ch| ch == b'_' || ch.is_ascii_alphabetic())
            && bytes.all(|ch| ch == b'_' || ch.is_ascii_alphanumeric())
    })
}

fn is_python(program: &str) -> bool {
    matches!(program, "python" | "python3")
        || program.strip_prefix("python3.").is_some_and(|version| {
            !version.is_empty() && version.bytes().all(|ch| ch.is_ascii_digit())
        })
}

fn is_python_test_script(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.ends_with(".py") && (file.starts_with("test_") || file.ends_with("_test.py"))
}

pub(crate) fn command_exit_preserves_failures(command: &str) -> bool {
    fail_fast_command_segments(command).is_some()
}

/// Accept only a linear command or an && / pipefail chain. Commands that can
/// mask failure, skip a check, or run it asynchronously have no check verdict.
fn fail_fast_command_segments(command: &str) -> Option<Vec<Vec<String>>> {
    let mut segments = Vec::new();
    let mut words = Vec::new();
    let mut word = None::<String>;
    let mut quote = None;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if quote != Some('\'') => {
                let escaped = chars.next()?;
                if escaped != '\n' {
                    let word = word.get_or_insert_with(String::new);
                    if quote == Some('"') && !matches!(escaped, '"' | '\\' | '$' | '`') {
                        word.push('\\');
                    }
                    word.push(escaped);
                }
            }
            '\'' | '"' if quote.is_none() || quote == Some(ch) => {
                word.get_or_insert_with(String::new);
                quote = if quote.is_some() { None } else { Some(ch) };
            }
            '`' if quote != Some('\'') => return None,
            '$' if quote != Some('\'') && chars.peek() == Some(&'(') => return None,
            _ if quote.is_some() => word.get_or_insert_with(String::new).push(ch),
            ' ' | '\t' => words.extend(word.take()),
            '#' if word.is_none() => {
                if chars.any(|ch| ch == '\n') {
                    return None;
                }
                break;
            }
            '&' if word.as_ref().is_some_and(|word| word.ends_with('>'))
                && chars
                    .peek()
                    .is_some_and(|ch| ch.is_ascii_digit() || *ch == '-') =>
            {
                word.as_mut()?.push(ch);
            }
            '&' | '|' => {
                if ch == '&' && chars.next() != Some('&') {
                    return None;
                }
                if ch == '|' && chars.peek() == Some(&'|') {
                    return None;
                }
                words.extend(word.take());
                if words.is_empty() {
                    return None;
                }
                segments.push(std::mem::take(&mut words));
            }
            ';' | '\n' | '\r' | '(' | ')' => return None,
            '<' if chars.peek() == Some(&'<') => return None,
            _ => word.get_or_insert_with(String::new).push(ch),
        }
    }
    words.extend(word);
    if quote.is_some() || words.is_empty() {
        return None;
    }
    segments.push(words);
    // Shell builtins can change the shell's failure semantics for later
    // pipeline segments, including Bash's default pipefail behavior here.
    if segments.iter().any(|words| {
        words
            .iter()
            .map(String::as_str)
            .find(|word| !is_environment_assignment(word))
            .is_some_and(|program| {
                matches!(program, "!" | "set" | "trap" | "eval" | "." | "source")
            })
    }) {
        return None;
    }
    Some(segments)
}
