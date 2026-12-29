use std::process::Command;

#[test]
fn terminal_driver_handshakes_with_sibling_engine() {
    let output = Command::new(env!("CARGO_BIN_EXE_autodj-terminal-driver"))
        .output()
        .expect("run terminal driver");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "terminal driver failed\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("Engine handshake ok"), "stdout: {stdout}");
    assert!(
        stdout.contains("autodj-engine-sidecar"),
        "stdout should name the engine sender: {stdout}"
    );
    assert!(stdout.contains("protocol 1"), "stdout: {stdout}");
    assert!(
        stderr.contains("handshake"),
        "engine handshake log should reach stderr: {stderr}"
    );
}
