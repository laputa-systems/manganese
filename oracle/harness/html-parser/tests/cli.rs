use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_parser-probe")).args(args).output().unwrap()
}

#[test]
fn help_precedes_file_validation() {
    let help = run(&[]);
    assert!(help.status.success());
    assert!(help.stderr.is_empty());
    let text = std::str::from_utf8(&help.stdout).unwrap();
    for mode in ["dat", "dom", "live"] {
        assert!(text.contains(&format!("Example: parser-probe {mode}")));
        for flag in ["-h", "--help"] {
            let child = run(&[mode, "missing", flag]);
            assert!(child.status.success());
            assert!(child.stderr.is_empty());
            assert_eq!(child.stdout, help.stdout);
        }
    }
}

#[test]
fn usage_errors_never_emit_report_rows() {
    for args in [&["dat"][..], &["dom"], &["live", "unexpected"], &["bad"], &["dom", "a\tb"]] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        let error = std::str::from_utf8(&output.stderr).unwrap();
        assert!(error.contains("parser-probe -h"), "{error}");
    }
}

#[test]
fn end_of_options_preserves_literal_help_filenames() {
    for flag in ["-h", "--help"] {
        let output = run(&["dom", "--", flag]);
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("dom cannot read") && message.contains(flag), "{message}");
    }
    for args in [["dom","missing","-bad"], ["dom","missing","tab\tin-name"]] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8(output.stderr).unwrap().contains("dom"));
    }
}
