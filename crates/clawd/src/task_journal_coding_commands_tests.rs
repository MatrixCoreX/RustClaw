use super::task_journal_coding_commands::{is_test_command_token, is_verification_command_token};

#[test]
fn recognizes_python_unittest_with_pipeline_and_versioned_interpreter() {
    assert!(is_test_command_token(
        "python3 -m unittest test_calc_core.py -v 2>&1 | tail -50"
    ));
    assert!(is_test_command_token(
        "cd /workspace && /usr/bin/python3.12 -m unittest test_calc.py"
    ));
}

#[test]
fn recognizes_non_test_verification_commands_without_matching_inspection() {
    assert!(is_verification_command_token(
        "cd /workspace && cargo clippy --all-targets"
    ));
    assert!(!is_verification_command_token("git status --short"));
}

#[test]
fn coding_checks_cover_real_toolchain_commands_with_literal_arguments() {
    for command in [
        "CI=1 cd 'my repository' && /usr/bin/cargo test -p demo",
        "pnpm run test:unit",
        "node --test test/*.test.mjs",
        "uv run pytest tests/test_math.py",
        "./gradlew test",
        "python3 'specs/test_math.py'",
    ] {
        assert!(is_test_command_token(command), "{command}");
    }
    for command in [
        "cargo test --no-run",
        "cargo fmt --check",
        "git diff --check",
        "npm run typecheck",
        "python3 -m py_compile app.py",
    ] {
        assert!(is_verification_command_token(command), "{command}");
        assert!(!is_test_command_token(command), "{command}");
    }
}

#[test]
fn commands_without_a_reliable_check_exit_are_not_verification_evidence() {
    for command in [
        "cargo testing",
        "echo 'run this; cargo test'",
        "echo ok # && cargo test",
        "cargo test || true",
        "cargo test; echo done",
        "cargo test &",
        "set +o pipefail && cargo test | tail",
        "cargo test -- --list",
        "cargo fmt",
        "python3. -m unittest",
        "python3 -c 'pass' test_fake.py",
    ] {
        assert!(!is_verification_command_token(command), "{command}");
    }
}
