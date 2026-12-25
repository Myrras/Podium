//! For the fake CLIs that tests write and run. Linux refuses to run a file that
//! somebody has open for writing (ETXTBSY), and a test that forks while this
//! process writes one takes that descriptor along until its exec. So a shell of
//! its own writes it.

use std::path::Path;

/// Make `path` a program with `contents`.
pub(crate) fn write_exe(path: &Path, contents: &str) {
    #[cfg(unix)]
    {
        // As an argument, not over a pipe: its end could go along the same way.
        let write = r#"printf %s "$1" > "$0" && chmod 755 "$0""#;
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", write])
            .arg(path)
            .arg(contents)
            .status();
        assert!(status.is_ok_and(|s| s.success()), "cannot write {path:?}");
    }
    #[cfg(not(unix))]
    std::fs::write(path, contents).unwrap();
}
