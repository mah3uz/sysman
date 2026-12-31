use std::path::Path;
use std::process::Command;

/// By a child: a write fd open in this process leaks into other tests' forks, and starting it fails with ETXTBSY.
pub fn write_program(path: &Path, text: &str) {
    let written = Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$1" > "$2" && chmod 755 "$2""#, "sh", text])
        .arg(path)
        .status()
        .unwrap();
    assert!(written.success(), "writing {}", path.display());
}
